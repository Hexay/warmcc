//! Lambdas with a static constant whose value may be known too late, as in
//! `auto get = [] { static const int n = limit(); return n; };`. Clang writes a lambda only where it is called, so
//! `codegen` cannot compare it.

use crate::declarations::closing;
use crate::uses::{last_word, placed_words};

/// Takes preprocessed text, where macros cannot hide anything.
pub fn have_late_constants(preprocessed: &str) -> bool {
    let text: String = preprocessed.lines().filter(|l| !l.starts_with("# ")).flat_map(|l| [l, "\n"]).collect();
    let mut from = 0;
    while let Some(at) = text[from..].find('[').map(|i| from + i) {
        let body = if starts_lambda(&text[..at]) { body(&text[at..]) } else { None };
        if body.is_some_and(has_late_constant) {
            return true;
        }
        from = at + 1;
    }
    false
}

/// Whether a `[` after this text can start a lambda, not an index, an array or an attribute.
fn starts_lambda(before: &str) -> bool {
    let near = before.trim_end();
    match near.chars().next_back() {
        Some(c) if c.is_alphanumeric() || c == '_' => {
            matches!(last_word(near), "return" | "co_return" | "co_yield" | "co_await" | "throw" | "else" | "case")
        }
        Some(c) => !matches!(c, ')' | ']' | '[' | '"'),
        None => false,
    }
}

/// From the first `{` to the last `}`, with a `requires { }` before it.
fn body(lambda: &str) -> Option<&str> {
    let mut rest = lambda[closing(lambda, '[', ']')? + 1..].trim_start();
    if !rest.starts_with(|c: char| "({<-_".contains(c) || c.is_alphabetic()) {
        return None;
    }
    while !rest.starts_with('{') {
        rest = match rest.chars().next()? {
            '(' => &rest[closing(rest, '(', ')')? + 1..],
            '<' => &rest[closing(rest, '<', '>')? + 1..],
            ';' | ',' | '=' | ')' | '}' => return None,
            c => &rest[c.len_utf8()..],
        };
    }
    let mut end = 0;
    while rest[end..].trim_start().starts_with('{') {
        end = rest.len() - rest[end..].trim_start().len();
        end += closing(&rest[end..], '{', '}')? + 1;
    }
    Some(&rest[..end])
}

fn has_late_constant(body: &str) -> bool {
    placed_words(body).any(|(before, word, after)| {
        let head = &after[..after.find(['=', '{', '(', ';']).unwrap_or(after.len())];
        let before = &before[before.rfind([';', '{', '}']).map_or(0, |i| i + 1)..];
        let has = |name: &str| [before, head].iter().any(|t| placed_words(t).any(|(_, w, _)| w == name));
        let is_fixed = has("const") || head.contains('&');
        let value = after[head.len()..].trim_start_matches(['=', '{', '(', ' ', '\n', '-']);
        let is_literal = value.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '"' | '\'' | '}'))
            && value.split([';', ',']).next().is_some_and(|v| !v.contains('(') && !v.contains("::"));
        matches!(word, "static" | "thread_local") && is_fixed && !has("constexpr") && !is_literal
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_static_constants_of_lambdas() {
        for text in [
            "inline auto get = [](const int& a) -> const int& { static const int n = lim(); return n; };",
            "struct A { int (*f)(int) = [](int a) { const static int n{lim()}; return n; }; };",
            "auto f() { return [=]<class T>(T a) mutable noexcept(true) { static int const& n = a; return n; }; }",
            "auto g = [] requires requires { f(); } { static\n# 3 \"a.h\"\nconst A n; return 1; };",
            "int x = h(1, [&] { static const int n = 4 + lim(); });",
        ] {
            assert!(have_late_constants(text), "{text}");
        }
        for text in [
            "inline int f() { static const int n = lim(); return n; }",
            "auto g = [] { static constexpr int n = lim(); static const int m = 4; static int k = lim(); return n; };",
            "int a[3]; auto& [b, c] = d; void f() { static const int n = a[1]; delete[] p; { static const int m = g(); } }",
            "[[nodiscard]] int f() { static const int n = g(); return n; }",
            "auto g = [] { const int n = lim(); return n; };",
        ] {
            assert!(!have_late_constants(text), "{text}");
        }
    }
}
