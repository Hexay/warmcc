//! Friends that only a template can define, as in stateful metaprogramming.

use crate::declarations::{closing, own_text, words};
use crate::text::{first_word, is_word};
use std::collections::HashSet;

/// A function as declared: what stands before its name, the name, and the types of its parameters.
struct Function<'a> {
    before: &'a str,
    name: String,
    parameters: Vec<(&'a str, String)>,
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
            return Some(Self {
                before: &text[..start],
                name,
                parameters: split(inside).map(|p| (type_name(p), marks(p))).collect(),
            });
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

/// `*&` in `Flag<N*>* const& f = &x`.
fn marks(parameter: &str) -> String {
    let mut depth = 0;
    let declared = parameter.chars().take_while(|c| *c != '=').filter(|c| {
        depth += i32::from(*c == '<') - i32::from(*c == '>');
        depth == 0 && matches!(c, '*' | '&' | '[' | '(')
    });
    declared.collect()
}

/// Whether a template only takes some types, as in `template <C T>` or with `requires`.
fn is_constrained(whole: &str) -> bool {
    let list = whole.strip_prefix("template").map(str::trim_start).unwrap_or_default();
    let list = closing(list, '<', '>').map_or("", |end| &list[1..end]);
    let any = |p: &str| {
        let kind = first_word(p.trim_start());
        !matches!(
            kind,
            "" | "class"
                | "typename"
                | "template"
                | "auto"
                | "int"
                | "unsigned"
                | "bool"
                | "char"
                | "long"
                | "std"
                | "size_t"
        )
    };
    words(whole).any(|w| w == "requires" || w.starts_with("enable_if")) || split(list).any(any)
}

/// `int a` and `T<b, c> d` in `int a, T<b, c> d`.
fn split(parameters: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0;
    parameters.split(move |c| {
        depth += i32::from(matches!(c, '(' | '<' | '{' | '[')) - i32::from(matches!(c, ')' | '>' | '}' | ']'));
        c == ',' && depth == 0
    })
}

/// Where a function is: its namespaces, whether that is in a class, and whether a template is around it.
#[derive(Clone, Default)]
struct Place<'a> {
    namespaces: Vec<&'a str>,
    is_in_class: bool,
    is_in_template: bool,
}

/// A function that no friend can define again where it is declared in the same way.
type Declared<'a> = (Vec<&'a str>, String, Vec<(&'a str, String)>, bool);

/// Whether a friend is declared whose body can change what a constant expression or a concept says. A template can add
/// that body from anywhere, even from within a function, and the question is not asked again for those.
pub fn are_defined_later(preprocessed: &str) -> bool {
    let text = own_text(preprocessed);
    let (mut friends, mut outside) = (Vec::new(), HashSet::new());
    let (mut start, mut places) = (0, vec![Place::default()]);
    for (at, c) in text.char_indices().filter(|(_, c)| matches!(c, '{' | '}' | ';')) {
        let whole = text[start..at].trim();
        let head = without_template(whole);
        start = at + 1;
        let place = places.last().cloned().unwrap_or_default();
        if c == '}' {
            // The first place is around everything.
            places.truncate((places.len() - 1).max(1));
            continue;
        }
        let is_template = head.len() < whole.len();
        if words(head).any(|w| w == "friend") {
            friends.extend(may_come_later(head, c == '{').map(|f| (f, place.clone())));
        } else if !place.is_in_class
            && let Some(f) = Function::read(head)
            && words(f.before).next().is_some()
            && !f.has_scope()
            && !f.before.contains('=')
            && !is_constrained(whole)
        {
            outside.insert((place.namespaces.clone(), f.name, f.parameters, is_template));
        }
        if c == '{' {
            places.push(inside(head, is_template, place));
        }
    }
    !friends.into_iter().all(|(f, place)| is_known(f, place, &outside))
}

/// The function of a friend declaration without a body that has a constant or deduced result.
fn may_come_later(head: &str, has_body: bool) -> Option<Function<'_>> {
    let has = |text: &str, word: &str| words(text).any(|w| w == word);
    let result = head.split_once("->").map_or(head, |(_, result)| result);
    let matters = has(head, "constexpr") || has(head, "consteval") || has(result, "auto");
    let settled = has_body || words(head).last() == Some("default");
    // One with a scope is declared elsewhere, and one without parameters is only found if it is.
    Function::read(head).filter(|f| matters && !settled && !f.has_scope() && !head.trim_end().ends_with("()"))
}

/// A class template can declare many friends that look the same, and only another template declares them all.
fn is_known<'a>(friend: Function<'a>, place: Place<'a>, outside: &HashSet<Declared<'a>>) -> bool {
    let Function { name, parameters, .. } = friend;
    let as_template = (place.namespaces, name, parameters, true);
    outside.contains(&as_template) || {
        let (namespaces, name, parameters, _) = as_template;
        !place.is_in_template && outside.contains(&(namespaces, name, parameters, false))
    }
}

/// The place in the braces after `head`.
fn inside<'a>(head: &'a str, is_template: bool, mut place: Place<'a>) -> Place<'a> {
    if words(head).any(|w| w == "namespace") {
        place.namespaces.extend(words(head).filter(|w| !matches!(*w, "namespace" | "inline")));
    } else if words(head).next() != Some("extern") || head.contains('(') {
        place.is_in_class = true;
    }
    place.is_in_template |= is_template;
    place
}

/// Leaves out `template <class T>`.
fn without_template(head: &str) -> &str {
    let list = head.strip_prefix("template").map(str::trim_start).filter(|rest| rest.starts_with('<'));
    let after = list.and_then(|list| Some(list[closing(list, '<', '>')? + 1..].trim_start()));
    after.map_or(head, without_template)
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
        for deduced in [
            "template <int N> struct Flag { friend auto get(Flag) -> auto; };",
            "struct F { friend auto get(F) -> decltype(auto); };",
        ] {
            assert!(later(deduced), "{deduced}");
        }
        for other in [
            "inline int get(Flag<7>, int);",
            "template <int N> auto get(Flag<N>*) { return N; }",
            "template <int N> requires (N > 100) auto get(Flag<N>) { return N; }",
            "template <Small N> auto get(Flag<N>) { return N; }",
            "constexpr int get(Flag<7>);",
            "namespace m { template <int N> struct Flag; template <int N> int get(Flag<N>); }",
        ] {
            assert!(later(&format!("{friend} {other}")), "{other}");
        }
        assert!(!later(&format!("{friend} template <int N> constexpr auto get(Flag<N> f) {{ return N; }}")));
        assert!(later("struct F { friend decltype(auto) get(F); }; decltype(x) y(F);"));
        assert!(later(
            "struct F { friend constexpr auto get(F); }; template <int N, class = typename C<get(F{})>::t> int h(F) { }"
        ));
        for same in [
            "namespace n { struct T { friend __attribute__((const)) constexpr int f(const T&); }; } namespace n { __attribute__((x)) constexpr int f(const n::T& t) { } }",
            "struct T { friend constexpr bool operator ==(T, T); }; constexpr bool operator== (T a, T b) { return 1; }",
        ] {
            assert!(!later(same), "{same}");
        }
    }
}
