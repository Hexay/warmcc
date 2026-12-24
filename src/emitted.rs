//! What headers define but a precompiled header forgets to emit, or emits wrongly.
//!
//! Clang calls some functions by their symbol alone, such as `__cxa_pure_virtual` or `strlen` for `__builtin_strlen`, and
//! so does a source with `weakref` or `asm("name")`. If a precompiled header defines one, clang does not notice, and the
//! linker takes another or none. So symbols that an object lacks are compared with those of a normal compile.

use crate::check::if_ok;
use crate::text::{first_word, is_word};
use crate::warm::Job;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::{fs, io};

const FILE: &str = "inline";

/// The symbols that should not be missing after a warm compile of `body`. `None` for any, if it can name symbols itself.
pub fn expected(dir: &Path, body: &str) -> io::Result<Option<HashSet<Vec<u8>>>> {
    const NAMES_SYMBOLS: [&str; 6] = ["asm", "alias", "weakref", "ifunc", "weak", "redefine_extname"];
    if body.split(|c| !is_word(c)).any(|word| NAMES_SYMBOLS.contains(&word.trim_matches('_'))) {
        return Ok(None);
    }
    Ok(Some(fs::read(dir.join(FILE))?.split(|b| *b == b'\n').map(<[u8]>::to_vec).collect()))
}

/// Saves the symbols of functions that preprocessed text defines and that clang may call by itself.
pub fn save(dir: &Path, preprocessed: &str) -> io::Result<()> {
    let mut names = functions(preprocessed);
    if names.contains("terminate") {
        names.insert("_ZSt9terminatev");
    }
    // Variables that clang uses by itself.
    names.extend(["__dso_handle", "__stack_chk_guard"].iter().filter(|v| preprocessed.contains(**v)));
    let prefix = if cfg!(target_os = "macos") { "_" } else { "" };
    fs::write(dir.join(FILE), names.iter().map(|n| format!("{prefix}{n}\n")).collect::<String>())
}

/// Names followed by `( ... )` and a body, outside classes and functions. It may list too many, which costs one normal
/// compile when such a symbol is first missing.
fn functions(text: &str) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    let (mut parentheses, mut hidden) = (0, 0);
    let mut before_body: Vec<&str> = Vec::new();
    // Whether what stands before the next `{` opens a namespace or `extern "C"`.
    let (mut opens_scope, mut last) = (false, "");
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let word = first_word(rest);
        if !word.is_empty() {
            rest = &rest[word.len()..];
            opens_scope |= matches!(word, "namespace" | "extern");
            last = word;
            continue;
        }
        let mut len = c.len_utf8();
        match c {
            '#' => len = rest.find('\n').unwrap_or(rest.len()),
            '"' if last.ends_with('R') => len = raw_string(rest),
            '"' => len = quoted(rest, '"'),
            // `1'000` has no character in it.
            '\'' if !last.starts_with(|c: char| c.is_ascii_digit()) => len = quoted(rest, '\''),
            '(' => {
                if parentheses == 0 && hidden == 0 && !last.is_empty() {
                    before_body.push(last);
                }
                parentheses += 1;
            }
            ')' => parentheses -= 1,
            '{' if parentheses == 0 => {
                if hidden > 0 || !opens_scope || !before_body.is_empty() {
                    hidden += 1;
                }
                if hidden == 1 {
                    found.extend(before_body.drain(..));
                }
            }
            '}' if parentheses == 0 && hidden > 0 => hidden -= 1,
            _ => {}
        }
        if parentheses == 0 && matches!(c, '{' | '}' | ';') {
            before_body.clear();
            opens_scope = false;
        }
        if !c.is_whitespace() {
            last = "";
        }
        rest = &rest[len..];
    }
    found
}

/// Length of a literal, with its quotes.
fn quoted(text: &str, quote: char) -> usize {
    let mut escaped = false;
    let end = text.char_indices().skip(1).find(|(_, c)| {
        let ends = !escaped && (*c == quote || *c == '\n');
        escaped = !escaped && *c == '\\';
        ends
    });
    end.map_or(text.len(), |(at, c)| at + c.len_utf8())
}

/// Length of `"x( ... )x"`.
fn raw_string(text: &str) -> usize {
    let Some((mark, _)) = text[1..].split_once('(') else { return 1 };
    let end = format!("){mark}\"");
    text.find(&end).map_or(text.len(), |at| at + end.len())
}

impl Job {
    /// False if `probe.cc` has a variable in a named section, which a precompiled header forgets can be written. Clang
    /// lists them all, but not those of templates; see `attributes`.
    pub fn sections_are_kept(&self, dir: &Path, preprocessed: &str) -> io::Result<bool> {
        if !preprocessed.split(|c| !is_word(c)).any(|w| w.trim_matches('_') == "section") {
            return Ok(true);
        }
        let mut c = self.clang();
        c.args(self.forced_includes()).args(["-femit-all-decls", "-w", "-g0", "-Xclang", "-disable-llvm-passes"]);
        c.args(["-S", "-emit-llvm", "-o", "-", "-x", "c++"]).args(self.in_place_of_source(&dir.join("probe.cc")));
        let Some(out) = if_ok(c.output()?)? else { return Ok(false) };
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(!text.lines().any(|l| l.starts_with('@') && l.contains(", section \"") && !l.contains(", section \"llvm.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_functions_with_a_body() {
        let text = "# 1 \"a(.h\" 1\nextern \"C\" {\ninline void a(int (*f)(int)) noexcept(true) { if (b()) { c(); } }\nvoid d(int);\n}\n\
            namespace n { int e() { return '{'; } struct S { void m() { } S() : x(1) {} }; }\n\
            const char* s = \"f() {\"; const char* r = R\"x(g() {)\" )x\"; int i = 1'000; int h(int j = 2) try { } catch (...) { }\n\
            __attribute__((packed)) int k() __attribute__((cold)) { return 1; } extern \"C\" int l() { return 1; }\n";
        let found: Vec<_> = functions(text).into_iter().filter(|n| n.len() == 1).collect();
        assert_eq!(found, ["a", "e", "h", "k", "l"]);
    }
}
