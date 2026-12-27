//! Where a new file would change which header an `#include` finds.

use crate::directory::Directory;
use crate::questions::{Macro, directive, header_name, macros_that_ask, meanings, questions};
use crate::text::{is_word, without_comments};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What clang looks through before it reads a source file.
pub struct Search {
    /// In order, starting with the source's own.
    pub directories: Vec<Directory>,
    /// A file that gives headers other names, as Xcode writes them.
    pub has_header_map: bool,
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
        let found: Vec<_> = listed.filter_map(|l| l.strip_prefix(' ')).collect();
        if found.is_empty() {
            return Err(io::Error::other("no include search path"));
        }
        let has_header_map = found.iter().any(|l| l.ends_with(" (headermap)"));
        let source_dir = Directory::from(source_dir.to_owned());
        let directories = std::iter::once(source_dir).chain(found.into_iter().map(Directory::read)).collect();
        let config_files =
            text.lines().filter_map(|l| l.strip_prefix("Configuration file: ")).map(str::to_owned).collect();
        let missing =
            text.lines().filter_map(|l| l.strip_prefix("ignoring nonexistent directory \"")?.strip_suffix('"'));
        let missing = missing.map(str::to_owned).collect();
        Ok(Self { directories, has_header_map, config_files, missing })
    }
}

/// Paths that do not exist but would be found before one of `headers`. If a whole directory is missing, it stands
/// for the files in it.
pub fn shadows<'a>(headers: impl Iterator<Item = &'a str>, directories: &[Directory]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for header in headers.map(Path::new) {
        for (i, dir) in directories.iter().enumerate() {
            let Some(name) = dir.name_of(header) else { continue };
            let earlier = directories[..i].iter().flat_map(|d| d.places(&name));
            out.extend(earlier.filter_map(|place| missing_part(&place)));
        }
    }
    out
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
    /// Takes `text::normalised` headers, each with the directory it lies in, the macros that flags define, and the
    /// paths of all headers that were read.
    pub fn new(headers: &[(PathBuf, String)], flags: &str, read: &[String], directories: &[Directory]) -> Self {
        // Once with comments, in case they were misread, and once without, for names that follow one.
        let texts: Vec<_> = headers.iter().flat_map(|(d, t)| [(d, t.clone()), (d, without_comments(t))]).collect();
        let clean = || texts.iter().skip(1).step_by(2);
        let macros: Vec<_> =
            clean().flat_map(|(_, t)| t.lines()).chain(flags.lines()).filter_map(Macro::read).collect();
        let asking = macros_that_ask(&macros);
        let mut out = Self { unclear: flags.contains("__has_"), ..Self::default() };
        for (beside, text) in &texts {
            out.scan(text, beside, directories, &asking);
        }
        // Old spellings of `#` and of the backslash at the end of a line, then a question put together with `##`.
        let is_hidden = |t: &str| ["??=", "??/", "__has_,", "__has_ "].iter().any(|odd| t.contains(odd));
        out.unclear |= clean().any(|(_, t)| is_hidden(t));
        // Clang reads `B\u00d6ARD` as another way to write a name.
        out.unclear |= macros.iter().any(|m| m.parameter.is_none() && m.body.starts_with('\\'));
        for (beside, text) in clean() {
            for question in text.lines().flat_map(|line| questions(line, &asking)) {
                let names = meanings(question, &macros, 0);
                out.unclear |= names.is_none();
                for name in names.into_iter().flatten() {
                    out.scan(&format!("__has_include({name})\n"), beside, directories, &asking);
                }
            }
        }
        out.look_beside_computed_includes(clean().map(|(d, t)| (d.as_path(), t.as_str())), read, directories);
        out
    }

    fn scan(&mut self, text: &str, beside: &Path, directories: &[Directory], asking: &BTreeSet<&str>) {
        // Clang looks beside the including file first, and only then along the search path.
        for rest in ["include", "import"].iter().flat_map(|word| text.split(word).skip(1)) {
            if let Some((name, true)) = header_name(rest.strip_prefix("_next").unwrap_or(rest).trim_start()) {
                self.absent.extend(missing_part(&beside.join(name)));
            }
        }
        for rest in asking.iter().flat_map(|word| text.split(word).skip(1)) {
            let Some((name, quoted)) = header_name(rest.trim_start_matches([' ', '('])) else { continue };
            let along = directories.iter().flat_map(|d| d.places(Path::new(name)));
            for path in quoted.then(|| beside.join(name)).into_iter().chain(along) {
                match missing_part(&path) {
                    Some(missing) => drop(self.absent.insert(missing)),
                    None => self.present.extend(path.to_str().map(str::to_owned)),
                }
            }
        }
    }

    /// In `#include NAME` the name may be that of any header, and clang looks for it beside the including file first.
    fn look_beside_computed_includes<'a>(
        &mut self,
        texts: impl Iterator<Item = (&'a Path, &'a str)>,
        read: &'a [String],
        directories: &[Directory],
    ) {
        let computed = |line: &str| {
            let name = directive(line).strip_prefix("include").map(|r| r.strip_prefix("_next").unwrap_or(r).trim());
            name.is_some_and(|n| n.starts_with(is_word))
        };
        let beside: BTreeSet<_> = texts.filter(|(_, t)| t.lines().any(computed)).map(|(d, _)| d).collect();
        if beside.is_empty() {
            return;
        }
        let names = |h| directories.iter().filter_map(move |d| d.name_of(Path::new(h)));
        for name in read.iter().flat_map(names).collect::<BTreeSet<_>>() {
            self.absent.extend(beside.iter().filter_map(|d| missing_part(&d.join(&name))));
        }
    }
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
            let found = Consulted::new(&[("src".into(), text.to_owned())], "", &[], &[Directory::read("src")]);
            assert!(found.absent.contains("src/no"), "{text}");
        }
    }

    #[test]
    fn works_out_names_made_by_macros() {
        let ask = |text: &str| Consulted::new(&[("src".into(), text.to_owned())], "", &[], &[Directory::read("src")]);
        let known = ask("#define NAME \"no/a.h\"\n#if defined(X) && __has_include(NAME)\n");
        assert!(known.absent.contains("src/no") && !known.unclear);
        assert!(ask("#if __has_include(NAME)\n").unclear);
        assert!(ask("#define NAME MAKE(x)\n#elif __has_include(NAME)\n").unclear);
        let wrapped = ask("#define H_(x) __has_include(x)\n#define H(x) H_(x)\n#define N \"no/a.h\"\n#if H(N)\n");
        assert!(wrapped.absent.contains("src/no") && !wrapped.unclear);
        let part = "#define B b\n#define b uno\n#define C <src/B.h>\n";
        for line in [
            "#if __has_include(C)",
            "#define HAS(x) __has_include(x)\n#if HAS(<src/B.h>)",
            "#define H __has_include(<src/B.h>)",
        ] {
            let found = ask(&format!("{part}{line}\n"));
            assert!(!found.unclear && found.absent.contains("src/src"), "{line}");
            assert!(ask(&format!("{part}#define uno a.b\n{line}\n")).unclear, "{line}");
            assert!(ask(&format!("{part}#define uno __riscv_v\n{line}\n")).unclear, "{line}");
        }
        assert!(!ask(&format!("{part}#if __has_include(<no/B.h>) || __has_include(\"B.h\")\n")).unclear);
        assert!(ask("??=if __has_??/\ninclude(<a.h>)\n").unclear && !ask("// what??/\n").unclear);
        assert!(ask("%: if __has_include(NAME)\n").unclear);
        assert!(ask("#define LIB(x) __has_include(<lib/x>)\n").unclear);
        assert!(!ask("#if !defined(__has_include) || (__has_include(<a.h>))\n").unclear);
        assert!(!ask("#define HAS(x) __has_include(x)\n#ifdef __has_include\n// __has_include(it)\n").unclear);
    }

    #[test]
    fn a_computed_include_looks_beside_its_file_first() {
        let texts = [("src".into(), "#include NAME\n".to_owned())];
        let found = Consulted::new(&texts, "", &["./Cargo.toml".into()], &[Directory::read(".")]);
        assert!(found.absent.contains("src/Cargo.toml"));
    }

    #[test]
    fn sees_through_the_ways_to_write_a_directory() {
        let dirs = ["./gone", "./src", "."].map(Directory::read);
        assert!(shadows(["src/main.rs"].into_iter(), &dirs).contains("./gone"));
        assert!(shadows(["Cargo.toml"].into_iter(), &dirs).contains("./src/Cargo.toml"));
    }

    #[test]
    fn finds_files_that_directives_ask_about() {
        let text =
            "#include \"no.h\"\n#include <angled.h>\n#if __has_include(<Cargo.toml>) || __has_include (\"x/y.h\")\n";
        let headers = [("src".into(), text.to_owned())];
        let found = Consulted::new(&headers, "", &[], &[".", "gone"].map(Directory::read));
        assert_eq!(found.absent.into_iter().collect::<Vec<_>>(), ["./x", "gone", "src/no.h", "src/x"]);
        assert_eq!(found.present.into_iter().collect::<Vec<_>>(), ["./Cargo.toml"]);
    }

    #[test]
    fn lists_only_earlier_missing_places() {
        let root = std::env::temp_dir().join(format!("warmcc-search-{}", std::process::id()));
        for d in ["a", "b/sub", "c/sub"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let dirs = ["a", "b", "c"].map(|d| root.join(d).into());
        let header = root.join("c/sub/h.h");
        let found = shadows([header.to_str().unwrap()].into_iter(), &dirs);
        let expected = ["a/sub", "b/sub/h.h"].map(|p| root.join(p).to_str().unwrap().to_owned());
        assert_eq!(found.into_iter().collect::<Vec<_>>(), expected);
        std::fs::remove_dir_all(root).unwrap();
    }
}
