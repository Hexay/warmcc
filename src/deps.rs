//! Make-style dependency files, and the file stamps that decide whether a cached preamble is still valid.

use crate::paths::stored_name;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The file, existing only for clang, that a preamble is precompiled from. It appears to lie beside the source.
pub const PREAMBLE_NAME: &str = ".warmcc-preamble.hpp";

/// Prerequisites of the first rule, in their escaped form.
fn prerequisites(text: &str) -> Option<(&str, Vec<String>)> {
    let colon = text.find(": ").or_else(|| text.find(":\\\n")).or_else(|| text.find(":\n"))?;
    let (target, rest) = (&text[..colon], &text[colon + 1..]);
    let mut words = vec![String::new()];
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'\n') => {
                chars.next();
                words.push(String::new());
            }
            '\\' => {
                let word = words.last_mut()?;
                word.push('\\');
                word.extend(chars.next());
            }
            '\n' => break,
            c if c.is_whitespace() => words.push(String::new()),
            c => words.last_mut()?.push(c),
        }
    }
    words.retain(|w| !w.is_empty());
    Some((target, words))
}

fn unescape(word: &str) -> String {
    word.replace("\\ ", " ").replace("\\#", "#").replace("$$", "$")
}

/// Paths a depfile lists, unescaped.
pub fn read(depfile: &Path) -> Option<Vec<String>> {
    let text = fs::read_to_string(depfile).ok()?;
    Some(prerequisites(&text)?.1.iter().map(|w| unescape(w)).collect())
}

/// How clang lists a file it was given by this path.
pub fn name_of(path: &Path) -> Option<&str> {
    let mut name = path.to_str()?;
    while let Some(rest) = name.strip_prefix("./") {
        name = rest.trim_start_matches('/');
    }
    Some(name)
}

/// Lists what clang would have without a cached preamble: the source, the preamble's `headers`, then the rest.
pub fn rewrite(depfile: &Path, pch_root: &Path, source: &Path, headers: &[String], phony: bool) -> io::Result<()> {
    let text = fs::read_to_string(depfile)?;
    let (target, words) = prerequisites(&text).ok_or_else(|| io::Error::other("unreadable depfile"))?;
    let source = name_of(source).ok_or_else(|| io::Error::other("non-UTF-8 path"))?;
    let words: Vec<_> = words.iter().map(|w| unescape(w)).collect();
    let ours = |p: &String| {
        let p = Path::new(p);
        p.starts_with(pch_root) || p.file_name().is_some_and(|n| n == PREAMBLE_NAME)
    };
    // Clang puts files named by flags, such as sanitizer lists, before everything else.
    let first = words.iter().position(ours).unwrap_or(0);
    let mut all: Vec<_> = words[..first].iter().filter(|p| *p != source).cloned().collect();
    let main_input = all.len();
    all.push(source.to_owned());
    let flagged: HashSet<_> = all.iter().cloned().collect();
    all.extend(headers.iter().filter(|h| !flagged.contains(*h)).cloned());
    // Clang lists the preamble's own inputs too, but made absolute.
    let here = working_directories();
    let mut known: HashSet<_> = all.iter().map(|p| here[0].join(p)).collect();
    for path in words.into_iter().filter(|p| !ours(p)) {
        let relative = here.iter().find_map(|d| Path::new(&path).strip_prefix(d).ok()).unwrap_or(Path::new(&path));
        // A precompiled header drops `.` parts, so this is a second name that the source itself led to.
        let second_name = path.contains("/./") && !all.contains(&path);
        if known.insert(here[0].join(relative)) || second_name {
            all.push(path);
        }
    }
    fs::write(depfile, layout(target, &all, phony.then_some(main_input)))
}

/// The files in a depfile that are not among `headers`, although clang may have made those absolute.
pub fn others<'a>(depfile: &Path, headers: impl Iterator<Item = &'a str>) -> Option<Vec<String>> {
    let here = working_directories();
    let names = |path: &str| here.iter().map(|d| stored_name(&d.join(path))).collect::<Vec<_>>();
    let known: HashSet<_> = headers.flat_map(names).collect();
    Some(read(depfile)?.into_iter().filter(|p| !names(p).iter().any(|n| known.contains(n))).collect())
}

/// True if one of the `others` is the same file as a header with one of these stamps.
pub fn reopens(others: &[String], stamps: &HashSet<Option<&str>>) -> bool {
    others.iter().any(|p| stamp(Path::new(p)).is_some_and(|s| stamps.contains(&Some(s.as_str()))))
}

/// As the shell sees it, which is what clang uses, and with symlinks resolved.
pub fn working_directories() -> Vec<PathBuf> {
    let real = std::env::current_dir().unwrap_or_default();
    let shell = std::env::var_os("PWD").map(PathBuf::from).filter(|p| p.canonicalize().is_ok_and(|p| p == real));
    shell.into_iter().chain([real]).collect()
}

/// Wraps lines exactly where clang does.
fn layout(target: &str, paths: &[String], phony_except: Option<usize>) -> String {
    let escape = |p: &str| p.replace('$', "$$").replace(' ', "\\ ").replace('#', "\\#");
    let mut out = format!("{target}:");
    let mut column = out.lines().last().map_or(0, str::len);
    for path in paths {
        if column + path.len() + 3 > 75 {
            out += " \\\n ";
            column = 2;
        }
        out += &format!(" {}", escape(path));
        column += path.len() + 1;
    }
    out.push('\n');
    if let Some(main_input) = phony_except {
        let others = paths.iter().enumerate().filter(|(i, _)| *i != main_input);
        out.extend(others.map(|(_, p)| format!("{}:\n", escape(p))));
    }
    out
}

/// Identity of a file's contents, cheap enough to check for every header on every compile.
pub fn stamp(path: &Path) -> Option<String> {
    let m = fs::metadata(path).ok()?;
    let (written, changed) = ((m.mtime(), m.mtime_nsec()), (m.ctime(), m.ctime_nsec()));
    Some(format!("{} {written:?} {changed:?} {}", m.size(), m.ino()))
}

/// Whether a file was last written, and last put in its place, before then.
pub fn is_older(path: &Path, then: SystemTime) -> bool {
    let Ok(m) = fs::metadata(path) else { return false };
    let placed = u64::try_from(m.ctime()).map(|s| UNIX_EPOCH + Duration::new(s, m.ctime_nsec() as u32));
    // A date in the future says nothing, and may come from an archive.
    m.modified().is_ok_and(|t| t < then || t > SystemTime::now()) && placed.is_ok_and(|t| t < then)
}

/// Containers that share a cache can have processes with the same number.
pub fn unique() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{}-{:x}", std::process::id(), now.as_nanos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_files_as_clang_does() {
        assert_eq!(
            [".//s/a.cc", "././a.cc", "../a.cc"].map(|p| name_of(Path::new(p)).unwrap()),
            ["s/a.cc", "a.cc", "../a.cc"]
        );
    }

    #[test]
    fn rewrites_cache_paths_into_headers() {
        let dir = std::env::temp_dir().join(format!("warmcc-deps-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let d = dir.join("a.d");
        fs::write(&d, "a.o: /s/a.cc \\\n  /cache/pch/x/p.pch /s/my\\ dir/b.h /cache/gen.h\n").unwrap();
        let headers = ["/s/c.h".into(), "/s/my dir/b.h".into()];
        rewrite(&d, Path::new("/cache/pch"), Path::new("/s/a.cc"), &headers, true).unwrap();
        assert_eq!(read(&d).unwrap(), ["/s/a.cc", "/s/c.h", "/s/my dir/b.h", "/cache/gen.h"]);
        assert!(fs::read_to_string(&d).unwrap().ends_with("\n/s/c.h:\n/s/my\\ dir/b.h:\n/cache/gen.h:\n"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
