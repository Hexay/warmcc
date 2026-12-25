//! A source without the bodies of its plain functions, which cannot change what a concept says about a type.

use crate::declarations::words;
use crate::text::{first_word, is_word, number, quoted, raw_string};

/// With any of these, a body may matter to the rest of the file, or is not the body of a function.
const OTHER: [&str; 20] = [
    "class",
    "struct",
    "union",
    "enum",
    "namespace",
    "extern",
    "concept",
    "requires",
    "template",
    "auto",
    "decltype",
    "constexpr",
    "consteval",
    "operator",
    "friend",
    "using",
    "typedef",
    "export",
    "module",
    "import",
];
const STATEMENTS: [&str; 6] = ["if", "for", "while", "switch", "catch", "return"];

/// `int f(int a) const` or `A::A(int b)`, but not a macro as in `TEST(a, b)`.
fn is_function(head: &str) -> bool {
    let Some((before, _)) = head.split_once('(') else { return false };
    let before = before.trim();
    let name = before.rsplit(|c| !is_word(c) && c != ':').next().unwrap_or_default();
    let has_type = !before[..before.len() - name.len()].trim().is_empty() || name.contains("::");
    let known = !words(head).any(|w| OTHER.contains(&w)) && !STATEMENTS.contains(&name);
    known && has_type && !name.is_empty() && !before.contains('=')
}

/// Length of a string, character, number or word.
fn token(text: &str, before: &str) -> usize {
    match text.chars().next() {
        Some('"') if before.ends_with('R') => raw_string(text),
        Some(c @ ('"' | '\'')) => quoted(text, c),
        Some(c) if c.is_ascii_digit() => number(text).len(),
        Some(c) if is_word(c) => first_word(text).len(),
        Some(c) => c.len_utf8(),
        None => 0,
    }
}

/// Where the `{` that a text starts with is closed.
fn body_end(text: &str) -> Option<usize> {
    let (mut at, mut depth) = (0, 0);
    while at < text.len() {
        depth += i32::from(text[at..].starts_with('{')) - i32::from(text[at..].starts_with('}'));
        at += token(&text[at..], &text[..at]);
        if depth == 0 {
            return Some(at);
        }
    }
    None
}

/// Takes text without comments.
pub fn skeleton(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut at, mut start, mut parentheses) = (0, 0, 0);
    while at < text.len() {
        let rest = &text[at..];
        let mut len = token(rest, &text[..at]);
        match rest.as_bytes()[0] {
            b'(' => parentheses += 1,
            b')' => parentheses -= 1,
            b'#' => {
                len = rest.find('\n').unwrap_or(rest.len());
                start = at + len;
            }
            b'{' if parentheses == 0 && is_function(&text[start..at]) => {
                if let Some(end) = body_end(rest).filter(|end| !rest[..*end].contains('#')) {
                    out += "{}";
                    at += end;
                    start = at;
                    continue;
                }
                start = at + 1;
            }
            b'{' | b'}' | b';' if parentheses == 0 => start = at + 1,
            _ => {}
        }
        out += &rest[..len];
        at += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::skeleton;

    #[test]
    fn leaves_out_plain_bodies() {
        let text = "static int f(int a) { return g(\"}\") + '}' + 1'000; } A::A(B b) : c(b) { d(); } namespace n { void h() const { if (a) { } } }";
        assert_eq!(skeleton(text), "static int f(int a) {} A::A(B b) : c(b) {} namespace n { void h() const {} }");
    }

    #[test]
    fn keeps_what_may_matter() {
        for text in [
            "struct A { int x; };",
            "TEST(a, b) { int x; }",
            "constexpr int f() { return 1; }",
            "auto f() { return 1; }",
            "template <class T> void f(T t) { t(); }",
            "void f() {\n#if A\n}\n#else\n}\n#endif\n",
            "int x = f(1) { }",
            "#define A void f() { x }\n",
            "void f() { unbalanced",
            "int y(int a = [] { return 1; }());",
        ] {
            assert_eq!(skeleton(text), text);
        }
    }
}
