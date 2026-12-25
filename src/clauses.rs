//! Tells `requires` clauses that must be asked again from others, and from `requires` expressions.

use crate::declarations::closing;
use crate::templates::{Parameter, skip_space};
use crate::text::{first_word, is_word};
use std::collections::BTreeSet;

/// Whether a clause asks anything itself. Concepts are asked about on their own.
pub fn asks_itself(expression: &str, concepts: &BTreeSet<&str>, parameters: &[Parameter]) -> bool {
    const PLAIN: &str =
        " true false and or not const volatile unsigned signed char short int long float double bool void ";
    let mut at = 0;
    expression.split(|c| !is_word(c)).any(|word| {
        let after = &expression[at + word.len()..];
        at += word.len() + after.chars().next().map_or(0, char::len_utf8);
        let is_parameter = parameters.iter().any(|p| p.name == word);
        let is_scope = after.trim_start().starts_with("::") && !is_parameter;
        let is_plain = word.is_empty() || word.starts_with(|c: char| c.is_ascii_digit());
        !(is_plain || is_scope || is_parameter || concepts.contains(word) || PLAIN.contains(&format!(" {word} ")))
    })
}

/// Whether `requires` after this head and an `&` starts a clause: `f() &&` or `f() -> T&`, but not `x = a &&`.
pub fn is_function_head(head: &str) -> bool {
    let (mut top, mut depth, mut lists) = (String::new(), 0, 0);
    let mut at = 0;
    while let Some(c) = head[at..].chars().next() {
        let word = first_word(&head[at..]);
        at += word.len().max(c.len_utf8());
        match c {
            '(' => (depth, lists) = (depth + 1, lists + 1),
            ')' => depth -= 1,
            _ if word == "operator" => {
                let symbol = head[at..].find(|c: char| is_word(c) || c.is_whitespace() || c == '(').unwrap_or(0);
                at += symbol;
            }
            _ if word == "template" => {
                let open = skip_space(head, at);
                at = closing(&head[open..], '<', '>')
                    .filter(|_| head[open..].starts_with('<'))
                    .map_or(at, |end| open + end + 1);
            }
            _ if depth == 0 => top += if word.is_empty() { &head[at - c.len_utf8()..at] } else { word },
            _ => {}
        }
    }
    let is_value = matches!(first_word(head.trim_start()), "return" | "co_return" | "co_yield" | "throw" | "case");
    depth == 0 && lists > 0 && !is_value && !top.contains('=')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::parameter;

    #[test]
    fn knows_function_heads() {
        for head in [
            "template <class T, int N = 1> int f(T t = {}) &&",
            "auto f(T& t) -> T&",
            "S& operator=(const T& t) &",
            "bool operator==(const T* t) const&",
            "int operator()(int) &",
        ] {
            assert!(is_function_head(head), "{head}");
        }
        for head in [
            "bool x = f(1) &&",
            "template <class T, bool B = f(1) &&",
            "static_assert(f(1) &&",
            "return f(1) &&",
            "a &&",
        ] {
            assert!(!is_function_head(head), "{head}");
        }
    }

    #[test]
    fn knows_clauses_that_ask() {
        let known = [parameter("class T", &BTreeSet::new()).unwrap()];
        let asks = |e: &str| asks_itself(e, &["C", "integral"].into(), &known);
        assert!(!asks(" C<T, 1> && (std::integral<T> || !n::C<const T*>)"));
        for e in ["T::value", "D<T>::on", "f(T{})", "sizeof(T) > 2", "requires { C<T>; }", "std::is_same_v<T, int>"] {
            assert!(asks(e), "{e}");
        }
    }
}
