//! Constants that headers use before they are defined, as in `extern const int kMax;`.
//!
//! Clang remembers for each local constant in a function whether its value was known when it read it. A precompiled header
//! forgets that. If the source then defines `kMax`, unoptimized code comes out differently.

use crate::declarations::{own_text, words};
use crate::defined::may_be_function_body;
use crate::uses::{follows_type, placed_words};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::{fs, io};

const FILE: &str = "constants";
const DEFINES_CONSTANT: &str = "defines a constant that headers use";

/// Saves the names of these constants, and of `constexpr` functions without a body.
pub fn save(dir: &Path, preprocessed: &str) -> io::Result<()> {
    let mut names: Vec<_> = undefined(&own_text(preprocessed)).into_iter().collect();
    names.sort_unstable();
    fs::write(dir.join(FILE), names.join("\n"))
}

pub fn check(dir: &Path, text: &str) -> Result<(), &'static str> {
    let names = fs::read_to_string(dir.join(FILE)).map_err(|_| "cache cleared")?;
    let names: HashSet<_> = names.lines().collect();
    let defines = !names.is_empty()
        && placed_words(text).any(|(before, word, after)| names.contains(word) && may_be_defined(before, after));
    if defines { Err(DEFINES_CONSTANT) } else { Ok(()) }
}

fn undefined(text: &str) -> HashSet<String> {
    let mut declared: HashMap<&str, i32> = HashMap::new();
    let mut read = HashSet::new();
    let (mut start, mut constant) = (0, vec![false]);
    for (at, c) in text.char_indices().filter(|(_, c)| matches!(c, '{' | '}' | ';')) {
        let head = &text[start..at];
        start = at + 1;
        let names = if c == ';' { names_without_value(head) } else { Vec::new() };
        if names.is_empty() {
            let is_inside = constant.last() == Some(&true);
            let matters = |before: &str| is_inside || (declares_constant(before) && before.contains(['=', '(']));
            // Not the name of a parameter.
            let reads = |before: &str| matters(before) && !follows_type(before);
            read.extend(placed_words(head).filter(|(before, ..)| reads(before)).map(|(_, w, _)| w));
        }
        for name in names {
            *declared.entry(name).or_default() += 1;
        }
        match c {
            '{' => constant.push(constant.last() == Some(&true) || opens_constant(head)),
            '}' if constant.len() > 1 => drop(constant.pop()),
            _ => {}
        }
    }
    for (before, word, after) in placed_words(text) {
        if let Some(count) = declared.get_mut(word) {
            *count -= i32::from(may_be_function_body(after) || (after.starts_with(['=', '{']) && follows_type(before)));
        }
    }
    let is_left = |(name, left): &(&str, i32)| *left > 0 && read.contains(name);
    declared.into_iter().filter(is_left).map(|(name, _)| name.to_owned()).collect()
}

/// Whether clang may ask for the value of what is declared here: a constant or a reference.
fn declares_constant(text: &str) -> bool {
    words(text).any(|w| matches!(w, "const" | "constexpr" | "constinit" | "thread_local"))
        || text.split_once('=').is_some_and(|(declared, _)| declared.contains('&'))
}

/// Whether the braces after `head` are the body of a `constexpr` function or the value of a constant.
fn opens_constant(head: &str) -> bool {
    let is_type = words(head).any(|w| matches!(w, "class" | "struct" | "union" | "enum" | "namespace"));
    words(head).any(|w| w == "constexpr" || w == "consteval")
        || (!head.contains('(') && !is_type && declares_constant(head))
}

/// `a` and `b` in `extern const int a, b[2]`, or `f` in `constexpr int f(int)`.
fn names_without_value(head: &str) -> Vec<&str> {
    let has = |word: &str| words(head).any(|w| w == word);
    if (has("constexpr") || has("consteval")) && !head.contains('=') && !has("if") {
        let is_function =
            |before: &str, word: &str, after: &str| after.starts_with('(') && follows_type(before) && !is_no_name(word);
        let mut functions = placed_words(head).filter(|(before, word, after)| is_function(before, word, after));
        return functions.next().map(|(_, word, _)| word).into_iter().collect();
    }
    let is_constant = (has("extern") && (has("const") || head.contains('&'))) || (has("static") && has("const"));
    let head = after_attributes(head);
    if !is_constant || head.contains(['=', '(']) {
        return Vec::new();
    }
    // Clang never reads the value of a constant whose class is one of these.
    let is_object = |before: &str| before.ends_with('>') || before.ends_with("string");
    let is_outside = |before: &str| before.matches('<').count() == before.matches('>').count();
    let is_name = |before: &str, word: &str, after: &str| {
        (after.is_empty() || after.starts_with([',', '[']))
            && is_outside(before)
            && !is_object(before)
            && !is_no_name(word)
    };
    let names = placed_words(head).filter(|(before, word, after)| is_name(before, word, after));
    names.map(|(_, word, _)| word).collect()
}

/// What follows the last `__attribute__((...))`, or stands before one at the end.
fn after_attributes(head: &str) -> &str {
    let Some((before, rest)) = head.rsplit_once("__attribute__") else { return head };
    let after = rest.rsplit_once("))").map_or("", |(_, after)| after).trim();
    if after.is_empty() { after_attributes(before.trim_end()) } else { after }
}

fn is_no_name(word: &str) -> bool {
    matches!(word, "const" | "extern" | "decltype" | "alignas" | "noexcept" | "requires" | "explicit" | "operator")
        || word.starts_with("__")
}

/// Whether a name may be defined here. Too often is fine.
fn may_be_defined(before: &str, after: &str) -> bool {
    let has_value = after.starts_with(['=', '{']) && !after.starts_with("==");
    // The second one in `const int a = 1, b = 2;`.
    (has_value && before.ends_with(',')) || ((has_value || after.starts_with(['(', '[', ';'])) && follows_type(before))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_constants_without_a_value() {
        let list = |text: &str| {
            let mut names: Vec<_> = undefined(text).into_iter().collect();
            names.sort_unstable();
            names.join(" ")
        };
        let used = "inline int f() { const int n = a + b + c(1); return n; }";
        assert_eq!(list(&format!("extern const int a, b[2]; constexpr int c(int); {used}")), "a b c");
        assert_eq!(list(&format!("class A {{ public: static const int a; }}; extern int& b; {used}")), "a b");
        assert_eq!(
            list(&format!("extern int a; static const int b = 2; constexpr int c(int) {{ return 1; }} {used}")),
            ""
        );
        assert_eq!(list("struct A { constexpr int c(int) const; }; constexpr int A::c(int) const { return 1; }"), "");
        assert_eq!(list("extern const int a;"), "");
        let read = "int f() { const int n = a + b; return n; }";
        assert_eq!(list(&format!("extern const int a __attribute__((x)); extern const map<char, b> c; {read}")), "a");
        assert_eq!(
            list(&format!("__attribute__((x)) static int g(int a, const T& c); extern const string b; {read}")),
            ""
        );
        for harmless in
            ["int f() { return a; }", "void f(const int& a) { g(a); }", "const int& f() const { return a; }"]
        {
            assert_eq!(list(&format!("extern const int a; {harmless}")), "", "{harmless}");
        }
        assert_eq!(list("constexpr int f() { if constexpr (a) g(b); return a + b; }"), "");
        for read in
            ["int f() { const int n{a}; }", "constexpr int f() { if (1) { return a; } }", "int f() { int& r = a; }"]
        {
            assert_eq!(list(&format!("extern const int a; {read}")), "a", "{read}");
        }
    }

    #[test]
    fn finds_their_definitions() {
        let defines = |text: &str| placed_words(text).any(|(b, w, a)| w == "a" && may_be_defined(b, a));
        for text in [
            "const int a = 4;",
            "const int N::A<B>::a{4};",
            "int& a(b);",
            "const int b = 1, a = 2;",
            "constexpr int a(int x) { return x; }",
        ] {
            assert!(defines(text), "{text}");
        }
        for text in [
            "int k() { return a; }",
            "x = a;",
            "f(a, 1); g(b, a);",
            "void f(Type a, int b, Type a) {}",
            "if (a == 1) x = a(2);",
            "p->a = 1; N::a;",
        ] {
            assert!(!defines(text), "{text}");
        }
    }
}
