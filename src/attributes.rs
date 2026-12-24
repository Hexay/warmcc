//! Attributes in headers whose effect on the source is lost by a precompiled header.

use crate::text::is_word;
use std::collections::BTreeSet;

/// The sections that headers put functions in: clang forgets them, and that a variable must not go there. `None` if a
/// header may do what must not be forgotten: put a variable in a section, which decides whether that can be written, or
/// tag a constant so that clang checks calls that pass the plain number. `emitted` finds most variables for certain, but
/// not those of templates. Takes preprocessed text.
pub fn function_sections(preprocessed: &str) -> Option<BTreeSet<String>> {
    // A line marker can stand in the middle of a declaration.
    let text: String = preprocessed.lines().filter(|l| !l.starts_with("# ")).flat_map(|l| [l, "\n"]).collect();
    // `type_tag_for_datatype(a, int)))` and no value after it.
    let is_constant = |(_, rest): (usize, &str)| !rest.split(';').next().is_some_and(|d| d.trim_end().ends_with(")))"));
    if arguments(&text, "type_tag_for_datatype").any(is_constant)
        || arguments(&text, "allocate").any(|a| is_attribute(&text, a))
    {
        return None;
    }
    let sections = arguments(&text, "section").filter(|a| a.1.starts_with('"') || is_attribute(&text, *a));
    let of_function = |(at, rest): (usize, &str)| {
        let (name, after) = rest.strip_prefix('"')?.split_once('"')?;
        (after.trim_start().starts_with(')') && follows_function(&text[..at])).then(|| name.to_owned())
    };
    sections.map(of_function).collect()
}

/// Whether arguments are those of an attribute and not of a function that has the name.
fn is_attribute(text: &str, (at, _): (usize, &str)) -> bool {
    let declared = text[..at].rfind([';', '{', '}']).map_or(&text[..at], |i| &text[i..at]);
    let within = |open: &str, count: fn(&str) -> bool| declared.rfind(open).is_some_and(|i| count(&declared[i..]));
    // Its own parentheses, not those of what follows it.
    let unclosed = |list: &str| {
        let mut depth = 0;
        !list.chars().any(|c| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            c == ')' && depth == 0
        })
    };
    within("[[", |list| !list.contains("]]")) || within("__attribute", unclosed) || within("__declspec", unclosed)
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

/// Words that can stand before `( ... )` without being the name of a function.
const NOT_NAMES: &str = "alignas asm auto bool char char16_t char32_t char8_t class const consteval constexpr constinit \
    decltype double enum explicit extern float inline int long mutable noexcept register requires short signed static \
    struct thread_local throw typename typeof typeof_unqual union unsigned void volatile wchar_t";
/// Words that can stand before a type, so that a type and not a name follows them.
const BEFORE_TYPES: &str = "class const consteval constexpr constinit enum explicit extern friend inline mutable register \
    static struct thread_local typename union virtual volatile";

/// Whether text that ends in `__attribute__((` has a function's type, name and parameters before it. In doubt, no:
/// `T (x)` and `_Atomic(int)` look much like them.
fn follows_function(before: &str) -> bool {
    let is_one_of = |words: &str, word: &str| words.split(' ').any(|w| w == word);
    let last_word = |text: &str| text.rsplit(|c| !is_word(c)).next().unwrap_or_default().len();
    let Some(mut rest) = before.trim_end().strip_suffix("((").and_then(without_attribute) else { return false };
    loop {
        rest = rest.trim_end();
        if let Some(shorter) = ["const", "noexcept", "override"].iter().find_map(|w| rest.strip_suffix(w)) {
            rest = shorter;
            continue;
        }
        let Some(named) = before_group(rest).map(str::trim_end) else { return false };
        if let Some(shorter) = without_attribute(named) {
            rest = shorter;
            continue;
        }
        let (mut of_type, name) = named.split_at(named.len() - last_word(named));
        if name.is_empty() || is_one_of(NOT_NAMES, name) || is_reserved(name) {
            return false;
        }
        while let Some(scope) = of_type.trim_end().strip_suffix("::").map(str::trim_end) {
            of_type = &scope[..scope.len() - last_word(scope)];
        }
        let of_type = of_type.trim_end();
        let word = &of_type[of_type.len() - last_word(of_type)..];
        return of_type.ends_with(['*', '&']) || (!word.is_empty() && !is_one_of(BEFORE_TYPES, word));
    }
}

/// `_Atomic` and `__typeof`: names that only the compiler gives a meaning.
fn is_reserved(name: &str) -> bool {
    name.strip_prefix('_').is_some_and(|rest| rest.starts_with(|c: char| c == '_' || c.is_ascii_uppercase()))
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
        assert!(kept("[[nodiscard]] int* allocate(int); struct A { [[nodiscard]] int section(int); };"));
        assert!(kept("struct A { __attribute__((x(\"y\"))) explicit A(B& b) : p(b.allocate(1)) {} int* p; };"));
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
        for variable in [
            "int x",
            "",
            "int (*f)(int)",
            "int x[f(2)]",
            "int x __attribute__((aligned(8)))",
            "decltype(1)",
            "int (x)",
            "const T (x)",
            "ns::T (x)",
            "static unsigned _BitInt(32)",
            "_Atomic(int)",
            "__typeof(1)",
            "template <class T> requires (true)",
            "int x __asm(\"y\")",
            "unsigned int (x)",
        ] {
            assert_eq!(function_sections(&format!("int f(); {variable} {S} = 1;")), None, "{variable}");
        }
        for hidden in [
            "int x __attribute__((section(R\"(mine)\")))",
            "int x __attribute__((aligned(8), section((\"mine\"))))",
            "[[gnu::__section__(R\"(mine)\")]] int x",
            "__declspec(allocate(\"mine\")) int x",
            "int x __attribute__((section(\n# 12 \"h.h\"\n\"mine\")))",
        ] {
            assert_eq!(function_sections(&format!("{hidden} = 1;")), None, "{hidden}");
        }
        assert_eq!(function_sections("[[gnu::section(\"mine\")]] int x = 1;"), None);
    }
}
