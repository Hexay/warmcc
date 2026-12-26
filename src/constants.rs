//! Constants that headers read before they are defined, as in `extern const int kMax;`.
//!
//! Clang remembers for each constant in a function whether its value was known when it read it. A precompiled header
//! forgets that. If the source then defines `kMax`, unoptimized code comes out differently. See also `codegen`.

use crate::codegen::{symbol, unescaped};
use crate::declarations::{own_text, words};
use crate::defined::may_be_function_body;
use crate::uses::{follows_type, placed_words};
use crate::{bitcode, symbols};
use std::collections::HashSet;
use std::path::Path;
use std::{fs, io};

const FILE: &str = "constants";
const DEFINES_CONSTANT: &str = "defines a constant that headers use";

/// Saves the symbols of these constants, and the names of `constexpr` functions without a body. Takes the `code` that
/// clang writes for all functions of the headers.
pub fn save(dir: &Path, preprocessed: &str, code: &str) -> io::Result<()> {
    let text = own_text(preprocessed);
    // Clang does not say so of a constant with a class.
    let objects: HashSet<_> = text.split([';', '{', '}']).filter_map(constant_object).collect();
    let is_constant = |line: &str| {
        line.contains(" constant ") || symbol(line).and_then(last_name).is_some_and(|name| objects.contains(name))
    };
    // Not the tables that clang makes for a class.
    let is_table = |name: &str| ["_ZTV", "_ZTI", "_ZTS", "_ZTT"].iter().any(|t| name.starts_with(t));
    let constants = code.lines().filter(|l| l.starts_with('@') && l.contains(" external ") && is_constant(l));
    let missing: Vec<_> = code.lines().filter(|l| l.starts_with("declare ")).filter_map(symbol).collect();
    let is_missing = |name: &&str| missing.iter().any(|m| function_name(m) == Some(name));
    let functions: HashSet<_> = text.split([';', '{', '}']).filter_map(constant_function).filter(is_missing).collect();
    let lines = constants.filter_map(symbol).filter(|s| !is_table(s)).map(|s| format!("variable {}\n", unescaped(s)));
    let lines: String = lines.chain(functions.iter().map(|f| format!("function {f}\n"))).collect();
    fs::write(dir.join(FILE), lines)
}

/// Takes the rest of the source and the object that came out.
pub fn check(dir: &Path, text: &str, object: &Path) -> Result<(), &'static str> {
    let saved = fs::read_to_string(dir.join(FILE)).map_err(|_| "cache cleared")?;
    let of = |kind: &str| saved.lines().filter_map(|l| l.strip_prefix(kind)).collect::<HashSet<_>>();
    let (variables, functions) = (of("variable "), of("function "));
    let inline: HashSet<_> = variables.iter().filter_map(|v| last_name(v)).collect();
    let is_defined = (!functions.is_empty() || !inline.is_empty())
        && placed_words(text).any(|(before, word, after)| {
            (functions.contains(word) && may_be_function_body(after) && is_constant(before))
                || (inline.contains(word) && is_inline(before))
        });
    if is_defined || (!variables.is_empty() && defines_one(object, &variables)) {
        return Err(DEFINES_CONSTANT);
    }
    Ok(())
}

fn defines_one(object: &Path, variables: &HashSet<&str>) -> bool {
    let Ok(object) = fs::read(object) else { return true };
    // A name on macOS starts with one more `_`.
    let is_one = |name: &[u8]| {
        let name = std::str::from_utf8(name).unwrap_or_default();
        variables.contains(name) || name.strip_prefix('_').is_some_and(|n| variables.contains(n))
    };
    if let Some(all) = bitcode::symbols(&object) {
        return all.iter().any(|s| !s.is_undefined && is_one(s.name));
    }
    match symbols::defined(&object) {
        Some(names) => names.into_iter().any(is_one),
        None => variables.iter().any(|v| crate::check::contains(&object, v)),
    }
}

/// Whether a function is declared `constexpr` before its name, perhaps by a macro.
fn is_constant(before: &str) -> bool {
    let is_macro =
        |w: &str| w.len() > 1 && !w.contains(|c: char| c.is_ascii_lowercase()) && !w.starts_with(char::is_numeric);
    words(before.rsplit([';', '{', '}']).next().unwrap_or_default())
        .any(|w| matches!(w, "constexpr" | "consteval") || is_macro(w))
}

/// Clang may leave out the symbol of an inline variable.
fn is_inline(before: &str) -> bool {
    words(before.rsplit([';', '{', '}']).next().unwrap_or_default()).any(|w| w == "inline")
}

/// `f` in `_ZN1A1fE3Foo`, and `A` in `_ZN1AC1Ei`.
fn function_name(symbol: &str) -> Option<&str> {
    let Some(rest) = symbol.strip_prefix("_Z") else { return Some(symbol) };
    let rest = rest.strip_prefix('N').map_or(rest, |inner| inner.trim_start_matches(['K', 'V', 'R', 'O']));
    let mut rest = rest.strip_prefix("St").unwrap_or(rest);
    let mut last = None;
    while let digits @ 1.. = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len() {
        let end = digits.checked_add(rest[..digits].parse().ok()?)?;
        last = rest.get(digits..end);
        rest = rest.get(end..)?;
    }
    last
}

/// `kMax` in `_ZN4Pool4kMaxE`.
fn last_name(symbol: &str) -> Option<&str> {
    let Some(mut rest) = symbol.strip_prefix("_Z") else { return Some(symbol) };
    let mut last = None;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let digits = rest[at..].len() - rest[at..].trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let name = at + digits;
        let len: usize = rest[at..name].parse().ok()?;
        last = rest.get(name..name.checked_add(len)?);
        rest = rest.get(name + len..)?;
    }
    last
}

/// `kSize` in `extern const Size kSize`. Not if clang never reads its value.
fn constant_object(head: &str) -> Option<&str> {
    let has = |word: &str| words(head).any(|w| w == word);
    if !has("const") || !(has("extern") || has("static")) || head.contains(['(', '=']) {
        return None;
    }
    let (before, name, _) = placed_words(head).last()?;
    (!before.ends_with('>') && !before.ends_with("string")).then_some(name)
}

/// `f` in `constexpr int f(int)`.
fn constant_function(head: &str) -> Option<&str> {
    let has = |word: &str| words(head).any(|w| w == word);
    if !head.contains("const") || !(has("constexpr") || has("consteval")) || head.contains('=') || has("if") {
        return None;
    }
    let is_name = |before: &str, word: &str, after: &str| {
        after.starts_with('(') && follows_type(before) && !NO_NAMES.contains(&word) && !word.starts_with("__")
    };
    placed_words(head).find(|(before, word, after)| is_name(before, word, after)).map(|(_, word, _)| word)
}

const NO_NAMES: [&str; 6] = ["decltype", "alignas", "noexcept", "requires", "explicit", "operator"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_names() {
        assert_eq!(last_name("_ZN4Pool4kMaxE"), Some("kMax"));
        assert_eq!(last_name("kMax"), Some("kMax"));
        for (symbol, name) in
            [("_Z5twicei", "twice"), ("_ZNK1A1fE3Foo", "f"), ("_ZN1n1PC2Ei", "P"), ("_ZNSt1xIiE1yEv", "x")]
        {
            assert_eq!(function_name(symbol), Some(name));
        }
        assert_eq!(constant_object("extern const Size kSize"), Some("kSize"));
        for other in ["extern Log log", "extern const std::string name", "extern const map<int, int> all"] {
            assert_eq!(constant_object(other), None, "{other}");
        }
        assert_eq!(constant_function("constexpr int f(int)"), Some("f"));
        assert_eq!(constant_function("class P { public: constexpr explicit P(int)"), Some("P"));
        for other in ["if constexpr (a) g(b)", "constexpr int a = f(1)", "int f(int)", "return f(1)"] {
            assert_eq!(constant_function(other), None, "{other}");
        }
    }
}
