//! Writes a question about a concept so that clang can answer it again.

use crate::instrument::Constraint;
use crate::text::is_word;
use std::collections::BTreeSet;

/// Name of the text with the questions in clang's messages.
pub const PLACE: &str = "warmcc-question";

/// Whether a type is, or contains, one that a project may complete or extend.
pub fn names_other_type(argument: &str) -> bool {
    const KEYWORDS: &str = " const volatile unsigned signed char short int long float double bool void wchar_t char8_t \
        char16_t char32_t __int128 nullptr_t noexcept true false __wcc_t __wcc_v restrict _Float16 __float128 ";
    let mut in_std = false;
    let mut at = 0;
    argument.split(|c| !is_word(c)).any(|word| {
        let after = &argument[(at + word.len()).min(argument.len())..];
        let qualified = argument[..at].ends_with("::");
        at += word.len() + after.chars().next().map_or(0, char::len_utf8);
        if word.is_empty() || word.starts_with(|c: char| c.is_ascii_digit()) {
            return false;
        }
        in_std = if qualified { in_std } else { matches!(word, "std" | "__gnu_cxx") };
        !in_std && !KEYWORDS.contains(&format!(" {word} "))
    })
}

/// Nobody can name a lambda's type where it is not declared, so hardly anybody declares anything for it alone.
pub fn has_lambda(arguments: &[String]) -> bool {
    arguments.iter().any(|a| a.contains("(lambda"))
}

/// Every `a::b` that something in the text is qualified with, the longest first.
fn scopes(text: &str) -> Vec<&str> {
    let paths = text.split(|c| !is_word(c) && c != ':').map(|p| p.trim_matches(':'));
    let all = paths.flat_map(|p| p.match_indices("::").map(|(at, _)| &p[..at]));
    let mut found: Vec<_> = all.collect::<BTreeSet<_>>().into_iter().collect();
    found.sort_by_key(|p| std::cmp::Reverse(p.len()));
    found
}

/// Whether a name stands there without the namespace or class that it may belong to.
fn has_bare_name(values: &str) -> bool {
    let mut at = 0;
    values.split(|c| !is_word(c)).any(|word| {
        let (before, after) = (&values[..at], &values[at + word.len()..]);
        at += word.len() + after.chars().next().map_or(0, char::len_utf8);
        !before.ends_with("::") && !after.starts_with("::") && names_other_type(word)
    })
}

/// Lines of C++ that each fail to compile if the answer has changed, or if clang does not understand them. All that it
/// does understand must hold, as the same name can mean another type. Clang ignores access where it instantiates
/// explicitly.
pub fn ways_to_ask(id: usize, constraint: &Constraint, arguments: &[String], yes: bool) -> Vec<String> {
    let (mut parameters, mut names, mut values) = (Vec::new(), Vec::new(), Vec::new());
    for (i, argument) in arguments.iter().enumerate() {
        let parts = argument.trim_start_matches("::").strip_prefix("__wcc_").and_then(|a| a.split_once('<'));
        let Some((kind, Some(value))) = parts.map(|(kind, value)| (kind, value.strip_suffix('>'))) else {
            return Vec::new();
        };
        parameters.push(format!("{} __wcc_a{i}", if kind == "t" { "class" } else { "auto" }));
        names.push(format!("__wcc_a{i}"));
        values.push(value.trim().replace("(anonymous namespace)::", ""));
    }
    let (parameters, names, values) = (parameters.join(", "), names.join(", "), values.join(", "));
    let name = &constraint.name;
    let line = |way: usize| {
        format!(
            "template <{parameters}> struct __wcc_{id}_{way} {{ static_assert({name}<{names}> == {yes}); }}; template struct __wcc_{id}_{way}<{values}>;"
        )
    };
    let is_std = |s: &&str| ["std", "__gnu_cxx"].iter().any(|own| s.split("::").next() == Some(own));
    // Clang prints the arguments of an explicit specialisation as they were written in its namespace.
    let inside = scopes(&values).into_iter().filter(|s| has_bare_name(&values) && !is_std(s));
    let inside = inside.enumerate().map(|(i, s)| format!("namespace {s} {{ {} }}", line(i + 1)));
    std::iter::once(line(0)).chain(inside).collect()
}

/// What clang says about the questions, by line.
#[derive(Debug, Default)]
pub struct Complaints {
    pub rejected: BTreeSet<usize>,
    /// Of these it does not know a name.
    pub unknown: BTreeSet<usize>,
    pub changed: bool,
}

pub fn complaints(messages: &str) -> Complaints {
    let mut found = Complaints::default();
    for message in messages.lines().filter(|m| m.contains("error: ")) {
        let place = message.strip_prefix(PLACE).and_then(|m| m.strip_prefix(':'));
        found.changed |= message.contains("static assertion failed") && message.starts_with(PLACE);
        if let Some(line) = place.and_then(|p| p.split(':').next()?.parse().ok()) {
            found.rejected.insert(line);
            if message.contains("undeclared identifier") || message.contains("unknown type name") {
                found.unknown.insert(line);
            }
        }
    }
    found
}

/// Whether this only way to ask is about a type inside a function and a concept of the standard library. No other code
/// can name such a type, so none can specialise anything there for it.
pub fn is_about_local_type(ways: &[String]) -> bool {
    matches!(ways, [way] if way.starts_with("template <") && way.contains("static_assert(::std::"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_types_of_the_project() {
        for own in ["__wcc_t<n::P &>", "__wcc_t<std::vector<P>>", "__wcc_t<const P>", "__wcc_v<E::a>"] {
            assert!(names_other_type(own), "{own}");
        }
        for other in
            ["__wcc_t<const std::vector<unsigned int, std::allocator<int>> &>", "__wcc_v<3>", "__wcc_t<char *>"]
        {
            assert!(!names_other_type(other), "{other}");
        }
    }

    #[test]
    fn reads_complaints() {
        let text = "warmcc-question:3:1: error: unknown type name 'frame'\nwarmcc-question:4:1: error: expected '('\n\
            a.cc:9:1: error: static assertion failed\n";
        let found = complaints(text);
        assert_eq!((found.rejected, found.unknown, found.changed), ([3, 4].into(), [3].into(), false));
    }

    #[test]
    fn knows_local_types_of_std_questions() {
        let ask = |name: &str, value: &str| {
            let c = Constraint { name: name.into(), ..Constraint::default() };
            is_about_local_type(&ways_to_ask(1, &c, &[format!("__wcc_t<{value}>")], true))
        };
        assert!(ask("::std::C", "frame *") && ask("::std::C", "__gnu_cxx::__normal_iterator<frame *, void>"));
        assert!(!ask("::C", "frame *") && !ask("::std::C", "geo::Box<Point>"));
    }

    #[test]
    fn asks_in_each_namespace() {
        let c = Constraint { name: "::C".into(), ..Constraint::default() };
        let ways = ways_to_ask(1, &c, &["__wcc_t<a::b::H<W>>".into()], true);
        let starts: Vec<_> = ways.iter().map(|w| w.split(['{', '<']).next().unwrap().trim()).collect();
        assert_eq!(starts, ["template", "namespace a::b", "namespace a"]);
        assert_eq!(ways_to_ask(1, &c, &["__wcc_t<a::b::H<a::W, int>>".into()], true).len(), 1);
        assert!(ways_to_ask(1, &c, &["int".into()], true).is_empty());
    }
}
