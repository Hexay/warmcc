//! What headers define but a precompiled header forgets to emit, or emits wrongly.
//!
//! Clang calls some functions by their symbol alone, such as `__cxa_pure_virtual` or `strlen` for `__builtin_strlen`, and
//! so does a source with `weakref` or `asm("name")`. If a precompiled header defines one, clang does not notice, and the
//! linker takes another or none. So symbols that an object lacks are compared with those of a normal compile.

use crate::check::if_ok;
use crate::pragmas;
use crate::text::{first_word, is_word};
use crate::warm::Job;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::{fs, io};

const FILE: &str = "inline";

/// With these a source can name a symbol itself.
const NAMES_SYMBOLS: [&str; 6] = ["asm", "alias", "weakref", "ifunc", "weak", "redefine_extname"];
const NAMING: &str = "naming";

/// The symbols that should not be missing after a warm compile of `body`. `None` for any, if it can name symbols itself.
pub fn expected(dir: &Path, body: &str) -> io::Result<Option<HashSet<Vec<u8>>>> {
    let macros = fs::read_to_string(dir.join(NAMING))?;
    let macros: HashSet<_> = macros.lines().collect();
    let names_symbol = |word: &str| NAMES_SYMBOLS.contains(&word.trim_matches('_')) || macros.contains(word);
    if body.split(|c| !is_word(c)).any(names_symbol) {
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
    fs::write(dir.join(FILE), names.iter().map(|n| format!("{prefix}{n}\n{n}\n")).collect::<String>())
}

/// Saves the macros in header texts with which a source can name a symbol.
pub fn save_naming_macros(dir: &Path, headers: &[String]) -> io::Result<()> {
    let spelled = |w: &&str| [(*w).to_owned(), format!("__{w}"), format!("__{w}__")];
    let mut names: BTreeSet<String> = NAMES_SYMBOLS.iter().flat_map(spelled).collect();
    pragmas::add_users(headers, &mut names);
    fs::write(dir.join(NAMING), names.into_iter().collect::<Vec<_>>().join("\n"))
}

/// Names followed by `( ... )` and a body, wherever that is, and their `asm` labels. It lists too many, such as `if` and
/// the members of classes, which costs one normal compile when such a symbol is first missing.
fn functions(text: &str) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    // Where each open parenthesis is, and the names and labels since the last body or semicolon.
    let (mut open, mut names, mut labels): (Vec<usize>, Vec<&str>, Vec<(&str, &str)>) = Default::default();
    let mut last = "";
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let word = if c.is_ascii_digit() { number(rest) } else { first_word(rest) };
        if !word.is_empty() {
            last = word;
            at += word.len();
            continue;
        }
        let mut len = c.len_utf8();
        let mut next = "";
        match c {
            '#' => len = rest.find('\n').unwrap_or(rest.len()),
            '"' if last.ends_with('R') => len = raw_string(rest),
            '"' => {
                len = quoted(rest, '"');
                if open.len() == 1 && names.last().is_some_and(|n| n.trim_matches('_') == "asm") {
                    labels.extend(names.first().map(|n| (*n, rest[1..len].trim_end_matches('"'))));
                }
            }
            '\'' => len = quoted(rest, '\''),
            '(' => {
                if open.is_empty() && !last.is_empty() {
                    names.push(last);
                }
                open.push(at + 1);
            }
            // `(f)(int)` declares `f` too.
            ')' => next = open.pop().map(|from| text[from..at].trim()).filter(|t| t.chars().all(is_word)).unwrap_or(""),
            '{' | '}' | ';' => {
                if c == '{' {
                    found.extend(names.iter());
                }
                open.clear();
                names.clear();
            }
            _ => {}
        }
        if !c.is_whitespace() {
            last = next;
        }
        at += len;
    }
    let labels: Vec<_> = labels.into_iter().filter(|(name, _)| found.contains(name)).map(|(_, label)| label).collect();
    found.extend(labels);
    found
}

/// `0xFF'FF` or `1.5e3f`.
fn number(text: &str) -> &str {
    let bytes = text.as_bytes();
    let part = |i: usize| bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'));
    let len = (0..bytes.len()).find(|&i| !part(i) && !(bytes[i] == b'\'' && part(i + 1))).unwrap_or(bytes.len());
    &text[..len]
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
            namespace n __attribute__((x(\"y\"))) { int e() { return '{'; } struct S { friend int m() { } S() : x(1) {} }; }\n\
            const char* s = \"f() {\"; const char* r = R\"x(g() {)\" )x\"; int i = 0xFF'FF'FF; int h(int j = 2) try { } catch (...) { }\n\
            __attribute__((packed)) int k() __attribute__((cold)) { return 1; } extern \"C\" int l() { return 1; }\n\
            int o() __asm__(\"p\"); inline int o() { return 1; } int q() asm(\"t\"); unsigned long (u)(int v) { return w(1); }\n";
        let found: Vec<_> = functions(text).into_iter().filter(|n| n.len() == 1).collect();
        assert_eq!(found, ["S", "a", "e", "h", "k", "l", "m", "o", "p", "u", "x"]);
    }
}
