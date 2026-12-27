//! A source without the bodies of its plain functions, which cannot change what a concept says about a type.

use crate::declarations::words;
use crate::text::{is_word, token};
use std::collections::HashSet;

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

/// `TEST(a, b)`
fn is_macro(head: &str) -> bool {
    let head = head.trim();
    head.ends_with(')')
        && head.split_once('(').is_some_and(|(name, _)| !name.is_empty() && name.trim().chars().all(is_word))
}

/// Takes text without comments.
pub fn skeleton(text: &str) -> String {
    without_bodies(text, |head, _| is_function(head))
}

/// Also leaves out bodies that follow a macro, but none that defines a type: what a template does can depend on it.
pub fn outline(text: &str) -> String {
    let has_type = |body: &str| words(body).any(|w| ["class", "struct", "union", "enum", "template"].contains(&w));
    without_hidden(&without_bodies(text, |head, body| (is_function(head) || is_macro(head)) && !has_type(body)))
}

/// `int f(const char* a, unsigned)`. A template of a header only finds later functions by the classes they take.
fn takes_no_class(head: &str) -> bool {
    const TYPES: [&str; 10] = ["void", "bool", "char", "short", "int", "long", "float", "double", "signed", "unsigned"];
    let Some((_, parameters)) = head.split_once('(').filter(|_| head.trim_end().ends_with(')')) else { return false };
    let is_simple = |parameter: &str| {
        let mut words = words(parameter).filter(|w| *w != "const");
        let has_type = words.next().is_some_and(|w| TYPES.contains(&w));
        has_type && words.filter(|w| !TYPES.contains(w)).count() <= 1
    };
    let parameters = parameters.trim_end().trim_end_matches(')');
    !parameters.contains(['(', '=', '<', ':']) && (parameters.trim().is_empty() || parameters.split(',').all(is_simple))
}

/// Leaves out functions that nothing else names and no template can find.
fn without_hidden(outline: &str) -> String {
    let (mut kept, mut left_out) = (Vec::new(), Vec::new());
    let (mut at, mut start, mut parentheses) = (0, 0, 0);
    while at < outline.len() {
        let rest = &outline[at..];
        let mut len = token(rest, &outline[..at]);
        match rest.as_bytes()[0] {
            b'(' => parentheses += 1,
            b')' => parentheses -= 1,
            b'#' => len = rest.find('\n').unwrap_or(rest.len()),
            _ => {}
        }
        let ends = parentheses == 0 && matches!(rest.as_bytes()[0], b'{' | b'}' | b';' | b'#');
        let head = &outline[start..at];
        if ends {
            len = if rest.starts_with("{}") { 2 } else { len };
            let is_whole = rest.starts_with("{}") || rest.starts_with(';');
            let name = head.split('(').next().and_then(|before| words(before).last());
            let hidden = name.filter(|_| is_whole && is_function(head) && takes_no_class(head));
            match hidden {
                Some(name) => left_out.push((name, &outline[start..at + len])),
                None => kept.push(&outline[start..at + len]),
            }
            start = at + len;
        }
        at += len;
    }
    kept.push(&outline[start..]);
    let named: HashSet<_> = kept.iter().flat_map(|part| words(part)).collect();
    kept.extend(left_out.iter().filter(|(name, _)| named.contains(name)).map(|(_, part)| *part));
    kept.iter().flat_map(|part| part.split_whitespace()).collect::<Vec<_>>().join(" ")
}

fn without_bodies(text: &str, is_left_out: impl Fn(&str, &str) -> bool) -> String {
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
            b'{' if parentheses == 0 && (is_function(&text[start..at]) || is_macro(&text[start..at])) => {
                let is_plain = |body: &str| !body.contains('#') && is_left_out(&text[start..at], body);
                if let Some(end) = body_end(rest).filter(|end| is_plain(&rest[..*end])) {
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
    use super::{outline, skeleton};

    #[test]
    fn leaves_out_tests() {
        let text = "TEST(a, b) { int x; } TEST(c, d) { struct S {}; } int f() { g(); } int h() { enum E {}; }";
        assert_eq!(outline(text), "TEST(a, b) {} TEST(c, d) { struct S {} ; } int h() { enum E {} ; }");
    }

    #[test]
    fn leaves_out_functions_that_nothing_else_finds() {
        assert_eq!(
            outline("int a;\nint f(int);\nstatic int f(const char* x) { return 1; }\nvoid g() { f(2); }"),
            "int a;"
        );
        for text in [
            "int f(A a) {}",
            "int f(int) {} int b = f(1);",
            "int f(int a = g()) {}",
            "int x(y);",
            "int f(size_t) {}",
            "constexpr int f(int) {}",
            "template <class T> int v = f(T()); int f(int);",
        ] {
            assert_eq!(outline(text).split(' ').count(), text.split(' ').count(), "{text}");
        }
    }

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
