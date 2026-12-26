//! `constexpr` functions that headers use and that get their body later, in another header or in the source.
//!
//! What clang found out about an initializer such as `const int n = limit();` changes then, see `codegen`. Clang warns
//! about each such function, and about others. The preprocessed text shows which ones are `constexpr`.

use crate::check::if_ok;
use crate::declarations::words;
use crate::warm::Job;
use std::path::Path;
use std::{fs, io};

const WARNINGS: [&str; 3] = ["-Wundefined-inline", "-Wundefined-internal", "-Wundefined-func-template"];

impl Job {
    pub fn values_come_later(&self, dir: &Path, preprocessed: &str) -> io::Result<bool> {
        // Headers may turn the warnings off.
        let is_pragma = |line: &str| line.trim_start().starts_with("#pragma") && line.contains("diagnostic");
        let line = |line| if is_pragma(line) { "\n".to_owned() } else { with_plain_name(line) + "\n" };
        let text: String = preprocessed.lines().map(line).collect();
        let input = dir.join("late.ii");
        fs::write(&input, &text)?;
        let is_kept = |flag: &&String| !matches!(flag.as_str(), "-w" | "-pedantic-errors");
        let mut c = self.clang_with(self.compile.shared.iter().filter(is_kept));
        c.args(["-Qunused-arguments", "-Wno-error", "-Wno-everything", "-Wsystem-headers"]).args(WARNINGS);
        c.args(["-fdiagnostics-show-option", "-fno-color-diagnostics", "-fsyntax-only", "-x", "c++-cpp-output"]);
        let out = if_ok(c.arg(&input).output()?)?;
        fs::remove_file(&input)?;
        Ok(out.is_none_or(|out| has_constant(&String::from_utf8_lossy(&out.stderr), &text)))
    }
}

/// `# 1 "ü.h"` for `# 1 "\303\274.h"`, which Clang 23 writes but does not read.
fn with_plain_name(line: &str) -> String {
    if !line.starts_with("# ") || !line.contains('\\') {
        return line.to_owned();
    }
    let (mut out, mut at) = (Vec::new(), 0);
    while at < line.len() {
        let code = line.get(at + 1..at + 4).filter(|_| line.as_bytes()[at] == b'\\');
        let byte = code.and_then(|c| u8::from_str_radix(c, 8).ok()).filter(|b| *b >= 128);
        out.push(byte.unwrap_or(line.as_bytes()[at]));
        at += if byte.is_some() { 4 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| line.to_owned())
}

/// Whether these messages are about a `constexpr` function.
fn has_constant(messages: &str, preprocessed: &str) -> bool {
    let mut lines = messages.lines();
    while let Some(line) = lines.next() {
        let Some(warning) = WARNINGS.iter().find(|w| line.ends_with(&format!("[{w}]"))) else { continue };
        // For a template, a note says where it is declared.
        let place = if *warning == WARNINGS[2] {
            lines.find(|l| l.contains(": note: forward declaration of template entity"))
        } else {
            Some(line)
        };
        let is_other = place.and_then(place_of).and_then(|(file, line)| declaration(preprocessed, file, line));
        if is_other.is_none_or(|text| words(&text).any(|w| matches!(w, "constexpr" | "consteval"))) {
            return true;
        }
    }
    false
}

/// `a.h` and 3 in `a.h:3:14: warning: ...`.
fn place_of(message: &str) -> Option<(&str, usize)> {
    let place = message.split(": warning: ").next()?.split(": note: ").next()?;
    let (rest, _column) = place.rsplit_once(':')?;
    let (file, line) = rest.rsplit_once(':')?;
    Some((file, line.parse().ok()?))
}

/// What is declared on that line, from its start to its end, with macros expanded.
fn declaration(preprocessed: &str, file: &str, wanted: usize) -> Option<String> {
    let (mut is_file, mut number, mut before, mut found) = (false, 0, String::new(), None::<String>);
    for text in preprocessed.lines() {
        if let Some(mark) = text.strip_prefix("# ") {
            let (line, rest) = mark.split_once(' ')?;
            if found.is_some() && number != wanted {
                return found;
            }
            is_file = rest.strip_prefix('"').and_then(|r| r.split('"').next()) == Some(file);
            number = line.parse().ok()?;
            continue;
        }
        if is_file && number == wanted {
            let start = before.rfind([';', '{', '}']).map_or(0, |i| i + 1);
            *found.get_or_insert_with(|| before[start..].to_owned()) += text;
        } else if let Some(found) = &mut found {
            *found += &text[..text.find([';', '{']).unwrap_or(text.len())];
            *found += " ";
            if text.contains([';', '{']) {
                break;
            }
        }
        if found.is_none() {
            if text.contains([';', '{', '}']) {
                before.clear();
            }
            before += text;
            before.push(' ');
        } else if is_file && number == wanted && text.trim_end().ends_with([';', '}']) {
            break;
        }
        number += 1;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# 1 \"a.cc\"\n# 1 \"./a.h\" 1\nint z; template <class T>\nconstexpr\nT lim(T);\nint f();\n\
        # 9 \"./a.h\"\ntemplate <bool B>\nvoid reserve(int\n , int);\nconstexpr int g();\n# 2 \"a.cc\" 2\nint k;\n";

    #[test]
    fn writes_names_plainly() {
        assert_eq!(with_plain_name(r#"# 1 "/a/\303\274\\b\"/n.h" 1"#), r#"# 1 "/a/ü\\b\"/n.h" 1"#);
        assert_eq!(with_plain_name(r#"f("\303");"#), r#"f("\303");"#);
    }

    #[test]
    fn finds_declarations() {
        let of = |line| declaration(TEXT, "./a.h", line).unwrap();
        assert!(of(3).contains("constexpr T lim(T)"), "{}", of(3));
        assert!(!of(4).contains("constexpr") && !of(10).contains("constexpr"), "{} {}", of(4), of(10));
        assert!(of(12).contains("constexpr int g()"));
        assert_eq!(declaration(TEXT, "b.h", 1), None);
    }

    #[test]
    fn tells_constant_functions_from_others() {
        let template = |line: usize| {
            format!(
                "./a.h:20:3: warning: instantiation of function 'f' required here, but no definition is available [-Wundefined-func-template]\n\
                 ./a.h:{line}:3: note: forward declaration of template entity is here\n"
            )
        };
        let inline =
            |line: usize| format!("./a.h:{line}:5: warning: inline function 'g' is not defined [-Wundefined-inline]\n");
        assert!(has_constant(&template(3), TEXT) && !has_constant(&template(10), TEXT));
        assert!(has_constant(&(template(10) + &inline(12)), TEXT) && !has_constant(&inline(4), TEXT));
        assert!(has_constant(&inline(99), TEXT) && !has_constant("", TEXT));
    }
}
