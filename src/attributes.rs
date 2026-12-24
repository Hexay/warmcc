//! Attributes in headers whose effect on the source is lost by a precompiled header.

use crate::text::is_word;
use std::collections::BTreeSet;

/// The sections that headers put functions in: clang forgets them, and that a variable must not go there. `None` if a
/// header does what must not be forgotten: it puts a variable in a section, which decides whether that can be written,
/// or tags a constant so that clang checks calls that pass the plain number. Takes preprocessed text.
pub fn function_sections(preprocessed: &str) -> Option<BTreeSet<String>> {
    let is_tag = |(_, rest): (usize, &str)| rest.split(';').next().is_some_and(|declared| declared.contains('='));
    if arguments(preprocessed, "type_tag_for_datatype").any(is_tag) {
        return None;
    }
    let sections = arguments(preprocessed, "section").filter_map(|(at, rest)| Some((at, rest.strip_prefix('"')?)));
    let of_function = |(at, rest): (usize, &str)| {
        let name = rest.split('"').next().filter(|_| follows_function(&preprocessed[..at]))?;
        Some(name.to_owned())
    };
    sections.map(of_function).collect()
}

/// Where `name(` or `__name__(` stands, and what follows it.
fn arguments<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
    text.match_indices(name).filter_map(move |(at, _)| {
        let before = text[..at].trim_end_matches('_');
        let after = text[at + name.len()..].trim_start_matches('_').trim_start();
        let rest = after.strip_prefix('(').filter(|_| !before.ends_with(is_word))?;
        Some((before.len(), rest.trim_start()))
    })
}

/// Whether text that ends in `__attribute__((` has the parameters of a function before it. In doubt, no.
fn follows_function(before: &str) -> bool {
    let Some(mut rest) = before.trim_end().strip_suffix("((").and_then(without_attribute) else { return false };
    loop {
        rest = rest.trim_end();
        if let Some(shorter) = ["const", "noexcept", "override"].iter().find_map(|w| rest.strip_suffix(w)) {
            rest = shorter;
            continue;
        }
        let Some(named) = before_group(rest).map(str::trim_end) else { return false };
        match without_attribute(named) {
            Some(shorter) => rest = shorter,
            None => {
                let word = named.rsplit(|c| !is_word(c)).next().unwrap_or_default();
                let other = ["alignas", "_Alignas", "decltype", "noexcept", "asm", "__asm__", "__declspec"];
                return !word.is_empty() && !word.starts_with("__typeof") && !other.contains(&word);
            }
        }
    }
}

fn without_attribute(text: &str) -> Option<&str> {
    text.trim_end().strip_suffix("__attribute__")
}

/// What stands before `( ... )` at the end of `text`.
fn before_group(text: &str) -> Option<&str> {
    let mut depth = 0;
    for (at, c) in text.char_indices().rev() {
        depth += i32::from(c == ')') - i32::from(c == '(');
        if depth == 0 {
            return (c == '(').then(|| &text[..at]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_attributes_only() {
        let kept = |text: &str| function_sections(text).is_some_and(|s| s.is_empty());
        assert!(kept("int section(int); int cross_section(const char*); asm(\".section x\");"));
        assert!(kept("int i = cross_section(\"a\");"));
        assert!(kept("extern struct T t __attribute__((type_tag_for_datatype(mpi, int))); int i = 1;"));
        assert!(!kept("static const int t __attribute__((type_tag_for_datatype(mpi, int))) = 1;"));
    }

    #[test]
    fn only_functions_may_have_a_section() {
        const S: &str = "__attribute__((__section__ (\"mine\")))";
        for function in ["void f()", "void* A::f(int (*g)(int)) const", "int f(int) __attribute__((noinline))"] {
            let found = function_sections(&format!("int a; {function} {S};"));
            assert_eq!(found.map(|s| s.into_iter().collect::<Vec<_>>()), Some(vec!["mine".to_owned()]), "{function}");
        }
        for variable in
            ["int x", "", "int (*f)(int)", "int x[f(2)]", "int x __attribute__((aligned(8)))", "decltype(1)"]
        {
            assert_eq!(function_sections(&format!("int f(); {variable} {S} = 1;")), None, "{variable}");
        }
        assert_eq!(function_sections("[[gnu::section(\"mine\")]] int x = 1;"), None);
    }
}
