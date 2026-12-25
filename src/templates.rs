//! Takes template heads and `requires` clauses apart.

use crate::declarations::{classes, closing};
use crate::text::{first_word, is_word};
use std::collections::BTreeSet;

pub struct Parameter<'a> {
    pub name: &'a str,
    /// As in `class... T`, without a constraint: a concept must not have one.
    pub text: String,
    pub is_type: bool,
    pub is_pack: bool,
}

/// `text` split at commas outside brackets.
pub fn split(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut from) = (Vec::new(), 0, 0);
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' if text[..at].ends_with('-') => {}
            '>' | ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[from..]);
    parts
}

/// `None` for parameters without a name, and templates.
pub fn parameter<'a>(text: &'a str, concepts: &BTreeSet<&str>) -> Option<Parameter<'a>> {
    let declared = text.split('=').next()?.trim();
    let name = declared.rsplit(|c| !is_word(c)).next()?;
    let kind = declared[..declared.len() - name.len()].trim_end();
    let is_pack = kind.ends_with("...");
    let kind = kind.trim_end_matches("...").trim_end();
    if name.is_empty() || kind.is_empty() || first_word(kind) == "template" {
        return None;
    }
    let base = kind.split('<').next()?.trim_end().rsplit(|c| !is_word(c)).next()?;
    let is_type = matches!(base, "class" | "typename") || (concepts.contains(base) && !kind.ends_with("auto"));
    let dots = if is_pack { "..." } else { "" };
    let plain = if is_type { "class" } else { kind.rsplit(' ').next().filter(|k| *k == "auto").unwrap_or(kind) };
    Some(Parameter { name, text: format!("{plain}{dots} {name}"), is_type, is_pack })
}

/// The lists of the `template <...>` that a head starts with.
pub fn lists(mut head: &str) -> Vec<&str> {
    let mut out = Vec::new();
    while let Some(at) = head.find("template") {
        let rest = head[at + "template".len()..].trim_start();
        let Some(end) = closing(rest, '<', '>').filter(|_| rest.starts_with('<')) else { break };
        out.push(&rest[1..end]);
        head = &rest[end + 1..];
    }
    out
}

/// The parameters of the function that a head declares, without default arguments.
pub fn arguments(head: &str) -> Option<String> {
    let (mut at, mut found) = (0, None);
    while let Some(open) = head[at..].find(['(', '<', '[']).map(|i| at + i) {
        if head[open..].starts_with('[') {
            at = open + closing(&head[open..], '[', ']')? + 1;
            continue;
        }
        let is_list = head[open..].starts_with('(');
        let end = open
            + if is_list { closing(&head[open..], '(', ')')? } else { closing(&head[open..], '<', '>').unwrap_or(0) };
        let word = head[..open].trim_end().rsplit(|c| !is_word(c)).next()?;
        if is_list
            && !word.is_empty()
            && !matches!(word, "decltype" | "noexcept" | "__attribute__" | "explicit" | "alignas")
        {
            found = found.or(Some(&head[open + 1..end]));
        }
        at = end + 1;
    }
    let list = split(found?).into_iter().filter_map(|p| p.split('=').next()).collect::<Vec<_>>().join(",");
    Some(list).filter(|l| !l.trim().is_empty())
}

/// `a::b` out of `[[x]] a::b __attribute__((y))`.
pub fn namespace(mut rest: &str) -> Option<&str> {
    loop {
        rest = rest.trim_start();
        if rest.starts_with("[[") {
            rest = &rest[rest.find("]]")? + 2..];
        } else if first_word(rest) == "__attribute__" {
            let list = rest["__attribute__".len()..].trim_start();
            rest = &list[closing(list, '(', ')')? + 1..];
        } else {
            let end = rest.find(|c| !is_word(c) && c != ':').unwrap_or(rest.len());
            return Some(&rest[..end]).filter(|n| !n.is_empty());
        }
    }
}

pub fn skip_space(text: &str, at: usize) -> usize {
    at + text[at..].len() - text[at..].trim_start().len()
}

/// Where the expression of a `requires` clause ends.
pub fn clause_end(text: &str, mut at: usize) -> Option<usize> {
    loop {
        at = skip_space(text, at);
        let rest = &text[at..];
        if rest.starts_with('(') {
            at += closing(rest, '(', ')')? + 1;
        } else if first_word(rest) == "requires" {
            at = skip_space(text, at + "requires".len());
            if text[at..].starts_with('(') {
                at = skip_space(text, at + closing(&text[at..], '(', ')')? + 1);
            }
            at += closing(&text[at..], '{', '}')? + 1;
        } else {
            loop {
                at += text[at..].strip_prefix("::").map_or(0, |_| 2);
                let word = first_word(&text[at..]).len();
                at += word;
                let next = skip_space(text, at);
                if text[next..].starts_with('<') {
                    at = next + closing(&text[next..], '<', '>')? + 1;
                }
                if word == 0 || !text[at..].starts_with("::") {
                    break;
                }
            }
        }
        let next = skip_space(text, at);
        if !(text[next..].starts_with("&&") || text[next..].starts_with("||")) {
            return Some(at);
        }
        at = next + 2;
    }
}

pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Inside `template <class T> struct A {`, the name `A` means `A<T>`. Outside it must be written so.
pub fn spell_out(head: &str, text: &str) -> String {
    let Some((name, rest)) = classes(head).last() else { return text.to_owned() };
    let list = if rest.starts_with('<') {
        closing(rest, '<', '>').map(|end| rest[..=end].to_owned())
    } else {
        lists(head).last().map(|list| {
            let one = |p: &str| {
                let declared = p.split('=').next().unwrap_or_default().trim();
                let name = declared.rsplit(|c| !is_word(c)).next().unwrap_or_default();
                format!("{name}{}", if declared.contains("...") { "..." } else { "" })
            };
            format!("<{}>", split(list).into_iter().map(one).collect::<Vec<_>>().join(", "))
        })
    };
    let Some(list) = list else { return text.to_owned() };
    let (mut out, mut from) = (String::new(), 0);
    for (at, _) in text.match_indices(name) {
        let next = &text[at + name.len()..];
        if !text[..at].ends_with(is_word) && !next.starts_with(is_word) && !next.trim_start().starts_with('<') {
            out += &text[from..at + name.len()];
            out += &list;
            from = at + name.len();
        }
    }
    out + &text[from..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spells_out_the_name_of_a_class() {
        let general = "template <class T, int... N> struct A : B<T>";
        assert_eq!(spell_out(general, "is<A, A<int>, BA, AB>"), "is<A<T, N...>, A<int>, BA, AB>");
        assert_eq!(spell_out("template <class R, class... P> struct A<R(P...)>", "is<A>"), "is<A<R(P...)>>");
        assert_eq!(spell_out("struct A", "is<A>"), "is<A>");
    }

    #[test]
    fn finds_function_parameters() {
        assert_eq!(
            arguments("template <class T> [[x(1)]] decltype(a(1)) f(T t, int n = g(1)) noexcept(true)").unwrap(),
            "T t, int n "
        );
        assert!(arguments("template <class T>").is_none() && arguments("template <class T> void f()").is_none());
    }
}
