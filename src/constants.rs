//! Variables that headers read before they are defined, as in `extern const int kMax;`.
//!
//! Clang remembers for each constant in a function whether its value was known when it read it. A precompiled header
//! forgets that. If the source then defines `kMax`, the code comes out differently. See also `codegen`.

use crate::codegen::{symbol, unescaped};
use crate::declarations::words;
use crate::uses::placed_words;
use crate::{bitcode, symbols};
use std::collections::HashSet;
use std::path::Path;
use std::{fs, io};

const FILE: &str = "constants";
const DEFINES_CONSTANT: &str = "defines a constant that headers use";

/// Saves the symbols of these constants. Takes the `code` that clang writes for all functions of the headers. It does not
/// say of a constant with a class that it is one.
pub fn save(dir: &Path, preprocessed: &str, code: &str) -> io::Result<()> {
    // Not the tables that clang makes for a class.
    let is_table = |name: &str| ["_ZTV", "_ZTI", "_ZTS", "_ZTT"].iter().any(|t| name.starts_with(t));
    let (known, unsure): (Vec<_>, Vec<_>) =
        code.lines().filter(|l| l.starts_with('@') && l.contains(" external ")).partition(|l| l.contains(" constant "));
    let unsure: Vec<_> = unsure.into_iter().filter_map(symbol).filter(|s| !is_table(s)).map(unescaped).collect();
    let others = not_constant(preprocessed, &unsure.iter().filter_map(|s| last_name(s)).collect());
    let unsure = unsure.iter().filter(|s| last_name(s).is_none_or(|name| !others.contains(name))).cloned();
    let known = known.into_iter().filter_map(symbol).filter(|s| !is_table(s)).map(unescaped);
    let lines: String = known.chain(unsure).map(|s| s + "\n").collect();
    fs::write(dir.join(FILE), lines)
}

/// Those of these names that are only declared without `const`.
fn not_constant<'a>(preprocessed: &'a str, names: &HashSet<&str>) -> HashSet<&'a str> {
    let (mut constant, mut other) = (HashSet::new(), HashSet::new());
    if names.is_empty() {
        return other;
    }
    for (before, name, _) in placed_words(preprocessed).filter(|(_, word, _)| names.contains(word)) {
        let head = before.rsplit([';', '{', '}']).next().unwrap_or_default();
        if words(head).any(|w| matches!(w, "const" | "constexpr")) {
            constant.insert(name);
        } else if words(head).any(|w| matches!(w, "extern" | "static")) {
            other.insert(name);
        }
    }
    other.retain(|name| !constant.contains(name));
    other
}

/// Takes the rest of the source and the object that came out.
pub fn check(dir: &Path, text: &str, object: &Path) -> Result<(), &'static str> {
    let saved = fs::read_to_string(dir.join(FILE)).map_err(|_| "cache cleared")?;
    let variables: HashSet<_> = saved.lines().collect();
    let names: HashSet<_> = variables.iter().filter_map(|v| last_name(v)).collect();
    let is_defined = !names.is_empty()
        && placed_words(text).any(|(before, word, after)| names.contains(word) && may_have_no_symbol(before, after));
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

/// Clang may leave out the symbol of an inline variable, and of a member of a template, if only its value is used.
fn may_have_no_symbol(before: &str, after: &str) -> bool {
    let head = before.rsplit([';', '{', '}']).next().unwrap_or_default();
    let is_macro = |w: &str| w.len() > 1 && !w.contains(|c: char| c.is_ascii_lowercase());
    let has_value = (after.starts_with('=') && !after.starts_with("==")) || after.starts_with(['{', '(', '[']);
    words(head).any(|w| w == "inline") || (has_value && words(head).any(|w| w == "template" || is_macro(w)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_names() {
        assert_eq!(last_name("_ZN4Pool4kMaxE"), Some("kMax"));
        assert_eq!(last_name("kMax"), Some("kMax"));
    }

    #[test]
    fn leaves_out_variables() {
        let text =
            "extern const Size kSize; extern int count; struct A { static Log log; static const Log kLog; }; f(kMin);";
        let names = ["kSize", "count", "log", "kLog", "kMin"].into();
        assert_eq!(not_constant(text, &names), ["count", "log"].into());
    }

    #[test]
    fn finds_definitions_without_a_symbol() {
        for (before, after) in [
            ("int a; inline const int", "= 4;"),
            ("template <class T> const int M<T>::", "= 4;"),
            ("INLINE const int", "{4};"),
        ] {
            assert!(may_have_no_symbol(before, after), "{before}");
        }
        for (before, after) in [("int f() { return", "== 4; }"), ("const int", "= 4;"), ("f(a, ", "[1])")] {
            assert!(!may_have_no_symbol(before, after), "{before}");
        }
    }
}
