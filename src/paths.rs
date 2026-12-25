//! Header names that a precompiled header changes.
//!
//! Clang stores `inc/./a.h` as `/project/inc/a.h`. That shows in messages, and in what `__builtin_FILE()` gives inside
//! a template, which `assert` and `std::source_location` use. Both are put back to the name clang first used.

use crate::deps;
use crate::text::is_word;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

const FILE: &str = "paths";

/// From the stored name to the original.
pub struct Paths(BTreeMap<String, String>);

impl Paths {
    /// Reads the names from the line markers in preprocessed text. `None` if one cannot be put back.
    pub fn changed(preprocessed: &str, directories: &[PathBuf]) -> Option<Self> {
        let mut out: BTreeMap<String, Opened> = BTreeMap::new();
        for file in opened_files(preprocessed).into_iter().filter(|f| !f.name.starts_with('<')) {
            for stored in directories.iter().map(|d| stored_name(&d.join(&file.name))) {
                if stored.contains(['=', '\t', '\u{fffd}']) || file.name.contains('\t') {
                    return None;
                }
                // Under two names clang keeps only one. That is fine if the include guard skipped all of the other.
                match out.get(&stored) {
                    Some(o) if o.name != file.name && o.has_text == file.has_text => return None,
                    Some(o) if o.has_text => {}
                    _ => drop(out.insert(stored, file.clone())),
                }
            }
        }
        // Clang maps every name that starts like this one, unless a longer one matches.
        let changed: Vec<_> = out.iter().filter(|(s, f)| **s != f.name).map(|(s, _)| s.clone()).collect();
        out.retain(|stored, file| *stored != file.name || changed.iter().any(|c| stored.starts_with(c.as_str())));
        Some(Self(out.into_iter().map(|(stored, file)| (stored, file.name)).collect()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let lines = self.0.iter().map(|(stored, name)| format!("{stored}\t{name}\n"));
        fs::write(dir.join(FILE), lines.collect::<String>())
    }

    pub fn load(dir: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(dir.join(FILE))?;
        Ok(Self(text.lines().filter_map(|l| l.split_once('\t')).map(|(s, n)| (s.into(), n.into())).collect()))
    }

    /// Whether clang takes one of these headers, which it read later, for one whose name it starts with.
    pub fn mistake_any(&self, headers: &[String]) -> bool {
        let directories = if self.is_empty() { Vec::new() } else { deps::working_directories() };
        let stored = |h: &String| directories.iter().map(|d| stored_name(&d.join(h))).collect::<Vec<_>>();
        headers.iter().flat_map(stored).any(|h| self.0.keys().any(|k| h != *k && h.starts_with(k.as_str())))
    }

    /// Makes clang use the original names in the program.
    pub fn flags(&self) -> Vec<OsString> {
        if self.is_empty() {
            return Vec::new();
        }
        let map = |(stored, name): (&String, &String)| format!("-fmacro-prefix-map={stored}={name}").into();
        // A mapping also turns this on, which would remove every `./` again.
        std::iter::once("-fno-file-reproducible".into()).chain(self.0.iter().map(map)).collect()
    }

    /// Whether an object holds a stored name after all, as UndefinedBehaviorSanitizer makes it.
    pub fn remain_in(&self, object: &[u8]) -> bool {
        let lengths: BTreeSet<_> = self.0.iter().filter(|(s, n)| s != n).map(|(s, _)| s.len()).collect();
        let Some((first, last)) = self.0.keys().next().zip(self.0.keys().next_back()) else { return false };
        // Names are sorted, so what the first and last share, all share.
        let shared = first.bytes().zip(last.bytes()).take_while(|(a, b)| a == b).count();
        let stored = |name: &[u8]| std::str::from_utf8(name).is_ok_and(|n| self.0.get(n).is_some_and(|name| name != n));
        let slashes = object.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(i, _)| &object[i..]);
        let mut near = slashes.filter(|rest| rest.starts_with(&first.as_bytes()[..shared]));
        near.any(|rest| lengths.iter().any(|&n| rest.get(..n).is_some_and(stored)))
    }

    /// Puts the original names back into clang's messages, where a line number follows each.
    pub fn restore(&self, messages: Vec<u8>) -> Vec<u8> {
        let longest = self.0.keys().map(String::len).max().unwrap_or(0);
        let Some(text) = std::str::from_utf8(&messages).ok().filter(|_| longest > 0) else { return messages };
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('/') {
            out += &rest[..at];
            rest = &rest[at..];
            // Within a longer path.
            if without_colour(&out).ends_with(|c: char| is_word(c) || matches!(c, '/' | '.' | '-' | ':' | '+' | '~')) {
                out.push('/');
                rest = &rest[1..];
                continue;
            }
            let ends = rest.bytes().take(longest + 1).enumerate().filter(|(_, b)| *b == b':').map(|(i, _)| i);
            let found = ends.filter_map(|end| Some((end, self.0.get(&rest[..end])?))).next();
            let (len, name) = found.map_or((1, "/"), |(end, name)| (end, name));
            out += name;
            rest = &rest[len..];
        }
        (out + rest).into_bytes()
    }
}

/// Without a colour code at the end, such as `\x1b[1m`, of which the last letter is no part of the text.
fn without_colour(text: &str) -> &str {
    let code = text
        .rsplit_once("\x1b[")
        .filter(|(_, code)| code.strip_suffix('m').is_some_and(|c| c.bytes().all(|b| b.is_ascii_digit() || b == b';')));
    code.map_or(text, |(before, _)| without_colour(before))
}

#[derive(Clone)]
struct Opened {
    name: String,
    /// Whether anything came from it, or from a file it includes.
    has_text: bool,
}

/// Every opening of a file, from line markers: `1` at the end enters a file and `2` returns to one.
fn opened_files(preprocessed: &str) -> Vec<Opened> {
    let (mut files, mut stack): (Vec<Opened>, Vec<usize>) = (Vec::new(), Vec::new());
    for line in preprocessed.lines() {
        if let Some(name) = marked_name(line) {
            let flags: Vec<_> = line.rsplit('"').next().unwrap_or_default().split(' ').collect();
            if flags.contains(&"2") {
                stack.pop();
            }
            if flags.contains(&"1") || stack.last().is_none_or(|&i| files[i].name != name) {
                stack.push(files.len());
                files.push(Opened { name, has_text: false });
            }
        } else if !line.trim().is_empty() {
            for &i in stack.iter().rev() {
                if files[i].has_text {
                    break;
                }
                files[i].has_text = true;
            }
        }
    }
    files
}

/// Every file that line markers flag (`3`) as a system header.
pub fn system_files(preprocessed: &str) -> HashSet<String> {
    let system = |l: &&str| l.starts_with("# ") && l.rsplit('"').next().is_some_and(|f| f.split(' ').any(|n| n == "3"));
    preprocessed.lines().filter(system).filter_map(marked_name).collect()
}

/// The file in `# 12 "a.h" 1`.
fn marked_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("# ")?.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(" \"")?;
    let (mut name, mut bytes) = (Vec::new(), rest.bytes());
    loop {
        match bytes.next()? {
            b'"' => return String::from_utf8(name).ok(),
            b'\\' => match bytes.next()? {
                // Every byte of a character outside ASCII comes as three octal digits.
                first @ b'0'..=b'3' => {
                    let digits = [first, bytes.next()?, bytes.next()?].map(|d| d.wrapping_sub(b'0'));
                    name.push(digits.iter().fold(0, |n: u8, d| n.wrapping_mul(8).wrapping_add(*d)));
                }
                c => name.push(c),
            },
            c => name.push(c),
        }
    }
}

/// Without `.` parts, as clang does it: `..` stays. `Path::components` drops them everywhere but at the start.
pub fn stored_name(absolute: &Path) -> String {
    absolute.components().collect::<PathBuf>().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(text: &str) -> Option<Vec<(String, String)>> {
        Paths::changed(text, &["/p".into()]).map(|p| p.0.into_iter().collect())
    }

    #[test]
    fn lists_only_the_names_that_change() {
        let text =
            "# 1 \"<built-in>\" 1\n# 1 \"/usr/a.h\" 1 3\n# 1 \"inc/../b.h\" 1\n# 7 \"/q/./c \\\"d.h\" 2\nint x;\n";
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(changed(text).unwrap(), [pair("/p/inc/../b.h", "inc/../b.h"), pair("/q/c \"d.h", "/q/./c \"d.h")]);
        assert_eq!(changed("# 1 \"d\\303\\255r/a.h\" 1\n").unwrap(), [pair("/p/d\u{ed}r/a.h", "d\u{ed}r/a.h")]);
        assert!(changed("# 1 \"./a.h\" 1\n# 1 \"a.h\" 1\n").is_none());
    }

    #[test]
    fn a_second_name_matters_only_if_it_adds_something() {
        let open = |name: &str, text: &str| format!("# 1 \"{name}\" 1\n{text}\n# 2 \"m.cc\" 2\n");
        let kept = Some(vec![("/p/a.h".to_owned(), "./a.h".to_owned()), ("/p/m.cc".to_owned(), "m.cc".to_owned())]);
        let start = "# 1 \"m.cc\"\n";
        assert_eq!(changed(&format!("{start}{}{}", open("./a.h", "int x;"), open("a.h", ""))), kept);
        assert_eq!(changed(&format!("{start}{}{}", open("a.h", ""), open("./a.h", "int x;"))), kept);
        assert_eq!(changed(&format!("{start}{}{}", open("./a.h", "int x;"), open("a.h", "int y;"))), None);
        let nested = open("a.h", "# 1 \"b.h\" 1\nint y;\n# 2 \"a.h\" 2");
        assert_eq!(changed(&format!("{start}{}{nested}", open("./a.h", "int x;"))), None);
    }

    #[test]
    fn restores_names_in_messages() {
        let paths = Paths::changed("# 1 \"inc/a.h\" 1\n", &["/p".into()]).unwrap();
        let text = b"In file included from b.cc:1:\n/p/inc/a.h:3:1: note: x\n/p/inc/a.hpp:3:1: y\n".to_vec();
        let want = "In file included from b.cc:1:\ninc/a.h:3:1: note: x\n/p/inc/a.hpp:3:1: y\n";
        assert_eq!(String::from_utf8(paths.restore(text)).unwrap(), want);
        let coloured = b"\x1b[0m\x1b[1m/p/inc/a.h:2:3: \x1b[0m/p/inc/a.h: x".to_vec();
        assert_eq!(paths.restore(coloured), b"\x1b[0m\x1b[1minc/a.h:2:3: \x1b[0minc/a.h: x");
    }
}
