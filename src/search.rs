//! Where a new file would change which header an `#include` finds.

use crate::deps;
use crate::text::without_comments;
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What clang looks through before it reads a source file.
pub struct Search {
    /// In order, starting with the source's own.
    pub directories: Vec<PathBuf>,
    pub config_files: Vec<String>,
    /// Named by a flag but left out by clang because they do not exist.
    pub missing: Vec<String>,
}

impl Search {
    /// Asks a compiler command that has its flags but no input yet.
    pub fn ask(mut clang: Command, source_dir: &Path) -> io::Result<Self> {
        let out = clang.args(["-v", "-E", "-x", "c++", "/dev/null"]).env("LC_ALL", "C").output()?;
        let text = String::from_utf8_lossy(&out.stderr);
        let listed =
            text.lines().skip_while(|l| !l.starts_with("#include \"...\"")).take_while(|l| *l != "End of search list.");
        let found: Vec<_> = listed
            .filter_map(|l| l.strip_prefix(' '))
            .filter(|l| !l.ends_with("(framework directory)"))
            .map(PathBuf::from)
            .collect();
        if found.is_empty() {
            return Err(io::Error::other("no include search path"));
        }
        let config_files =
            text.lines().filter_map(|l| l.strip_prefix("Configuration file: ")).map(str::to_owned).collect();
        let missing =
            text.lines().filter_map(|l| l.strip_prefix("ignoring nonexistent directory \"")?.strip_suffix('"'));
        let missing = missing.map(str::to_owned).collect();
        Ok(Self { directories: [vec![source_dir.to_owned()], found].concat(), config_files, missing })
    }
}

/// Paths that do not exist but would be found before one of `headers`. If a whole directory is missing, it stands
/// for the files in it.
pub fn shadows<'a>(headers: impl Iterator<Item = &'a str>, directories: &[PathBuf]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for header in headers.map(Path::new) {
        for (i, dir) in directories.iter().enumerate() {
            // Clang lists `./inc/x.h` as `inc/x.h`.
            let Ok(name) = plain(header).strip_prefix(plain(dir)) else { continue };
            for earlier in &directories[..i] {
                out.extend(missing_part(&earlier.join(name)));
            }
        }
    }
    out
}

fn plain(path: &Path) -> &Path {
    if path == Path::new(".") { Path::new("") } else { deps::name_of(path).map_or(path, Path::new) }
}

/// The outermost part of a path that does not exist, or all of it if a folder has the name, which clang skips.
fn missing_part(path: &Path) -> Option<String> {
    if path.is_dir() {
        return path.to_str().map(str::to_owned);
    }
    let missing = path.ancestors().take_while(|p| !p.as_os_str().is_empty() && !p.exists()).last();
    missing.and_then(Path::to_str).map(str::to_owned)
}

/// Files that decide what the directives in one header mean, although the header may not include them: `absent` ones
/// must stay so, and `present` ones only answer `__has_include`.
#[derive(Default)]
pub struct Consulted {
    pub absent: BTreeSet<String>,
    pub present: BTreeSet<String>,
    /// A question about a name that could not be worked out.
    pub unclear: bool,
}

impl Consulted {
    /// Takes `text::normalised` headers, each with the directory it lies in.
    pub fn new(headers: &[(PathBuf, String)], directories: &[PathBuf]) -> Self {
        // Once with comments, in case they were misread, and once without, for names that follow one.
        let texts: Vec<_> = headers.iter().flat_map(|(d, t)| [(d, t.clone()), (d, without_comments(t))]).collect();
        let mut asking: BTreeSet<_> = ["__has_include", "__has_include_next", "__has_embed"].map(str::to_owned).into();
        asking.extend(texts.iter().flat_map(|(_, text)| text.lines().filter_map(macro_that_asks)));
        let mut out = Self::default();
        for (beside, text) in &texts {
            out.scan(text, beside, directories, &asking);
        }
        for (beside, text) in texts.iter().skip(1).step_by(2) {
            for name in text.lines().flat_map(macros_asked_about) {
                let meanings: Vec<_> = texts.iter().flat_map(|(_, t)| definitions(t, name)).collect();
                out.unclear |= meanings.is_empty() || meanings.iter().any(|m| header_name(m).is_none());
                for meaning in meanings {
                    out.scan(&format!("__has_include({meaning})\n"), beside, directories, &asking);
                }
            }
        }
        out
    }

    fn scan(&mut self, text: &str, beside: &Path, directories: &[PathBuf], asking: &BTreeSet<String>) {
        // Clang looks beside the including file first, and only then along the search path.
        for rest in ["include", "import"].iter().flat_map(|word| text.split(word).skip(1)) {
            if let Some((name, true)) = header_name(rest.strip_prefix("_next").unwrap_or(rest).trim_start()) {
                self.absent.extend(missing_part(&beside.join(name)));
            }
        }
        for rest in asking.iter().flat_map(|word| text.split(word.as_str()).skip(1)) {
            let Some((name, quoted)) = header_name(rest.trim_start_matches([' ', '('])) else { continue };
            for dir in quoted.then_some(beside).into_iter().chain(directories.iter().map(PathBuf::as_path)) {
                let path = dir.join(name);
                match missing_part(&path) {
                    Some(missing) => drop(self.absent.insert(missing)),
                    None => self.present.extend(path.to_str().map(str::to_owned)),
                }
            }
        }
    }
}

/// `NAME` in `#if __has_include(NAME)`. In a `#define` it would be a parameter.
fn macros_asked_about(line: &str) -> Vec<&str> {
    let directive = line.trim_start().strip_prefix('#').unwrap_or_default().trim_start();
    if !directive.starts_with("if") && !directive.starts_with("elif") {
        return Vec::new();
    }
    let asked = directive.split("__has_include").skip(1).filter_map(|r| {
        let r = r.strip_prefix("_next").unwrap_or(r).trim_start().strip_prefix('(')?.trim_start();
        let len = r.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        (len > 0).then(|| &r[..len])
    });
    asked.collect()
}

/// What a macro without parameters is defined as, everywhere it is.
fn definitions<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let define =
        |l: &'a str| l.trim_start().strip_prefix('#')?.trim_start().strip_prefix("define ")?.strip_prefix(name);
    text.lines().filter_map(define).filter(|rest| rest.starts_with(' ')).map(str::trim).collect()
}

/// The macro that a line defines in terms of `__has_include`.
fn macro_that_asks(line: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix('#')?.trim_start().strip_prefix("define ")?;
    let len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
    (len > 0 && rest[len..].contains("__has_")).then(|| rest[..len].to_owned())
}

/// The name in `"name"` or `<name>`, and whether it was quoted.
fn header_name(text: &str) -> Option<(&str, bool)> {
    let (rest, close) = text.strip_prefix('"').map(|r| (r, '"')).or(text.strip_prefix('<').map(|r| (r, '>')))?;
    let name = &rest[..rest.find([close, '\n'])?];
    (!name.is_empty() && rest[name.len()..].starts_with(close)).then_some((name, close == '"'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names_however_they_are_written() {
        for text in [
            "#include /* why */ \"no/a.h\"",
            "#import \"no/a.h\"",
            "#if __has_include(/* c */ <no/a.h>)",
            "#if __has_include /**/ (\"no/a.h\")",
            "#if __has_embed(\"no/a.h\")",
            "#define HAS(x) __has_include(x)\n#if HAS(\"no/a.h\")",
        ] {
            let found = Consulted::new(&[("src".into(), text.to_owned())], &["src".into()]);
            assert!(found.absent.contains("src/no"), "{text}");
        }
    }

    #[test]
    fn works_out_names_made_by_macros() {
        let ask = |text: &str| Consulted::new(&[("src".into(), text.to_owned())], &["src".into()]);
        let known = ask("#define NAME \"no/a.h\"\n#if defined(X) && __has_include(NAME)\n");
        assert!(known.absent.contains("src/no") && !known.unclear);
        assert!(ask("#if __has_include(NAME)\n").unclear);
        assert!(ask("#define NAME MAKE(x)\n#elif __has_include(NAME)\n").unclear);
        assert!(!ask("#define HAS(x) __has_include(x)\n#ifdef __has_include\n// __has_include(it)\n").unclear);
    }

    #[test]
    fn sees_through_the_ways_to_write_a_directory() {
        let dirs = ["./gone", "./src", "."].map(PathBuf::from);
        assert!(shadows(["src/main.rs"].into_iter(), &dirs).contains("./gone"));
        assert!(shadows(["Cargo.toml"].into_iter(), &dirs).contains("./src/Cargo.toml"));
    }

    #[test]
    fn finds_files_that_directives_ask_about() {
        let text =
            "#include \"no.h\"\n#include <angled.h>\n#if __has_include(<Cargo.toml>) || __has_include (\"x/y.h\")\n";
        let headers = [("src".into(), text.to_owned())];
        let found = Consulted::new(&headers, &[PathBuf::from("."), PathBuf::from("gone")]);
        assert_eq!(found.absent.into_iter().collect::<Vec<_>>(), ["./x", "gone", "src/no.h", "src/x"]);
        assert_eq!(found.present.into_iter().collect::<Vec<_>>(), ["./Cargo.toml"]);
    }

    #[test]
    fn lists_only_earlier_missing_places() {
        let root = std::env::temp_dir().join(format!("warmcc-search-{}", std::process::id()));
        for d in ["a", "b/sub", "c/sub"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let dirs = ["a", "b", "c"].map(|d| root.join(d));
        let header = root.join("c/sub/h.h");
        let found = shadows([header.to_str().unwrap()].into_iter(), &dirs);
        let expected = ["a/sub", "b/sub/h.h"].map(|p| root.join(p).to_str().unwrap().to_owned());
        assert_eq!(found.into_iter().collect::<Vec<_>>(), expected);
        std::fs::remove_dir_all(root).unwrap();
    }
}
