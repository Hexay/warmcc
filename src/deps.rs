//! Make-style dependency files, and the file stamps that decide whether a cached preamble is still valid.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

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

/// Replaces cache-internal prerequisites with the headers the cached preamble came from.
pub fn rewrite(depfile: &Path, cache_dir: &Path, headers: &[String], phony: bool) -> io::Result<()> {
    let bad = || io::Error::other("unreadable depfile");
    let text = fs::read_to_string(depfile)?;
    let (target, words) = prerequisites(&text).ok_or_else(bad)?;
    // Clang lists the preamble's own inputs too, but made absolute.
    let cwd = std::env::current_dir()?;
    let redundant = |p: &str| {
        let relative = Path::new(p).strip_prefix(&cwd).ok().and_then(Path::to_str);
        Path::new(p).starts_with(cache_dir) || relative.is_some_and(|r| headers.iter().any(|h| h == r))
    };
    let own: Vec<_> = words.into_iter().filter(|w| !redundant(&unescape(w))).collect();
    let mut seen: BTreeSet<_> = own.iter().cloned().collect();
    let added = headers.iter().map(|h| h.replace('$', "$$").replace(' ', "\\ ").replace('#', "\\#"));
    let all: Vec<_> = own.iter().cloned().chain(added.filter(|h| seen.insert(h.clone()))).collect();
    let mut out = format!("{target}: {}\n", all.join(" \\\n  "));
    if phony {
        out.extend(all.iter().skip(1).map(|h| format!("\n{h}:\n")));
    }
    fs::write(depfile, out)
}

/// Identity of a file's contents, cheap enough to check for every header on every compile.
pub fn stamp(path: &Path) -> Option<String> {
    let m = fs::metadata(path).ok()?;
    Some(format!("{} {}.{:09} {}", m.size(), m.mtime(), m.mtime_nsec(), m.ino()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_cache_paths_into_headers() {
        let dir = std::env::temp_dir().join(format!("warmcc-deps-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let d = dir.join("a.d");
        fs::write(&d, "a.o: /s/a.cc \\\n  /cache/x/p.pch /s/my\\ dir/b.h\n").unwrap();
        rewrite(&d, Path::new("/cache"), &["/s/c.h".into(), "/s/my dir/b.h".into()], true).unwrap();
        assert_eq!(read(&d).unwrap(), ["/s/a.cc", "/s/my dir/b.h", "/s/c.h"]);
        assert!(fs::read_to_string(&d).unwrap().ends_with("\n/s/my\\ dir/b.h:\n\n/s/c.h:\n"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
