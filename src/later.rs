//! Friends that only a template can define, as in stateful metaprogramming.

use crate::declarations::{closing, own_text, words};
use crate::friends::places;
use crate::text::{first_word, is_word};
use std::collections::HashSet;

/// A function as declared: what stands before its name, the name, and the type of its first parameter.
struct Function<'a> {
    before: &'a str,
    name: String,
    first: &'a str,
}

impl<'a> Function<'a> {
    /// Skips what else has parentheses, such as `decltype(auto)`.
    fn read(text: &'a str) -> Option<Self> {
        const NO_NAMES: [&str; 7] =
            ["decltype", "__attribute__", "__declspec", "alignas", "noexcept", "requires", "explicit"];
        let mut from = 0;
        loop {
            let at = from + text[from..].find('(')?;
            let head = text[..at].trim_end();
            let word = head.rsplit(|c| !is_word(c)).next().unwrap_or_default();
            if NO_NAMES.contains(&word) {
                from = at + closing(&text[at..], '(', ')')? + 1;
                continue;
            }
            let start = head.rfind("operator").unwrap_or(head.len() - word.len());
            let name = head[start..].split_whitespace().collect();
            let inside = &text[at + 1..at + closing(&text[at..], '(', ')')?];
            return Some(Self { before: &text[..start], name, first: type_name(inside) });
        }
    }

    fn has_scope(&self) -> bool {
        self.before.trim_end().ends_with("::")
    }
}

/// `Flag` in `const n::Flag<N>& f, int x`.
fn type_name(parameters: &str) -> &str {
    const QUALIFIERS: [&str; 6] = ["const", "volatile", "typename", "struct", "class", "enum"];
    let mut rest = parameters.trim_start();
    loop {
        let word = first_word(rest);
        rest = rest[word.len()..].trim_start();
        if !QUALIFIERS.contains(&word) {
            let Some(inner) = rest.strip_prefix("::") else { return word };
            rest = inner.trim_start();
        }
    }
}

/// Whether a friend is declared whose body can change what a constant expression or a concept says. A template can add
/// that body from anywhere, even from within a function, and the question is not asked again for those.
pub fn are_defined_later(preprocessed: &str) -> bool {
    let text = own_text(preprocessed);
    let friends = places(&text, "friend").filter_map(|at| {
        let start = at + "friend".len();
        let friend = &text[start..start + text[start..].find([';', '{']).unwrap_or(0)];
        // `constexpr friend` is fine too.
        let before = &text[text[..at].rfind([';', '{', '}']).map_or(0, |i| i + 1)..at];
        let has = |word: &str| words(before).chain(words(friend)).any(|w| w == word);
        let is_constant = has("constexpr") || has("consteval");
        let is_deduced = has("auto") && !friend.contains("->");
        let has_body = text[start + friend.len()..].starts_with('{') || words(friend).last() == Some("default");
        let function = Function::read(friend).filter(|_| (is_constant || is_deduced) && !has_body)?;
        // One with a scope is declared elsewhere, and one without parameters is only found if it is.
        (!function.has_scope() && !friend.trim_end().ends_with("()")).then_some(function)
    });
    let friends: Vec<_> = friends.collect();
    !friends.is_empty() && {
        let outside = declared_outside(&text);
        friends.iter().any(|f| !outside.contains(&(f.name.clone(), f.first)))
    }
}

/// Leaves out `template <class T>`.
fn without_template(head: &str) -> &str {
    let list = head.strip_prefix("template").map(str::trim_start).filter(|rest| rest.starts_with('<'));
    let after = list.and_then(|list| Some(list[closing(list, '<', '>')? + 1..].trim_start()));
    after.map_or(head, without_template)
}

/// Functions declared in no class, by name and first parameter. No friend can define those again.
fn declared_outside(text: &str) -> HashSet<(String, &str)> {
    let (mut found, mut start, mut classes_open, mut heads) = (HashSet::new(), 0, 0, Vec::new());
    for (at, c) in text.char_indices().filter(|(_, c)| matches!(c, '{' | '}' | ';')) {
        let head = without_template(text[start..at].trim());
        if classes_open == 0
            && c != '}'
            && let Some(function) = Function::read(head)
            && words(function.before).next().is_some()
            && !function.has_scope()
            && !function.before.contains('=')
        {
            found.insert((function.name, function.first));
        }
        start = at + 1;
        // Anything but a namespace can hide what is in it.
        let hides =
            !(words(head).any(|w| w == "namespace") || (words(head).next() == Some("extern") && !head.contains('(')));
        if c == '{' {
            heads.push(hides);
            classes_open += usize::from(hides);
        } else if c == '}' && heads.pop() == Some(true) {
            classes_open -= 1;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_friends_that_only_a_template_can_define() {
        let later = |text: &str| are_defined_later(&format!("# 1 \"a.h\"\n{text}\n"));
        let friend = "template <int N> struct Flag { friend constexpr auto get(Flag); };";
        assert!(later(friend) && later("struct F { friend auto get(F); };"));
        assert!(
            later("struct F { int a; constexpr friend int get(F); };") && later("struct F { auto friend get(F); };")
        );
        assert!(later(&format!(
            "{friend} template <class T> concept C = requires(T t) {{ get(t); }}; int x = get(1);"
        )));
        assert!(!later(
            "struct T { friend constexpr bool operator==(T, T); }; constexpr bool operator==(T a, T b) { return 1; }"
        ));
        assert!(!later(
            "struct T { friend constexpr int n::rep(T); friend constexpr T zero(); friend void swap(T, T); };"
        ));
        assert!(!later("struct T { friend constexpr auto operator<=>(T, T) = default; friend auto f(T) -> int; };"));
        assert!(!later("struct T { friend constexpr int f(T) { return 1; } };"));
        for other in [
            "struct C { int get() const { return 1; } };",
            "namespace m { constexpr int get(C); }",
            "bool g() { int get(Flag); }",
        ] {
            assert!(later(&format!("{friend} {other}")), "{other}");
        }
        assert!(later("struct F { friend decltype(auto) get(F); }; decltype(x) y(F);"));
        assert!(later(
            "struct F { friend constexpr auto get(F); }; template <int N, class = typename C<get(F{})>::t> int h(F) { }"
        ));
        for same in [
            "struct T { friend __attribute__((const)) constexpr int f(const T&); }; namespace n { __attribute__((x)) constexpr int f(const n::T& t) { } }",
            "struct T { friend constexpr bool operator ==(T, T); }; constexpr bool operator== (T a, T b) { return 1; }",
            "struct T { friend constexpr int f(T); }; template <class U = int> requires (C<U>) constexpr int f(T) { return 1; }",
        ] {
            assert!(!later(same), "{same}");
        }
    }
}
