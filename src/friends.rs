//! Templates of which a class befriends one instance, as in `friend class Handle<int>`.
//!
//! Clang then checks what other instances may use only when they are instantiated, and a precompiled header forgets
//! that. If the class is a template itself, this only matters where the befriended one uses it with fixed arguments:
//! `Box<int>` and not `Box<T>`. Uses that do not name the class, as through `auto`, are not noticed.

use crate::declarations::{classes, closing, own_text, words};
use crate::text::is_word;
use std::collections::BTreeSet;

const SYSTEM: [&str; 3] = ["/usr/include/", "/c++/", "/lib/clang/"];
const NAMES_FRIEND: &str = "names a template that a class befriends";

/// Whether a friend is declared whose body can change what a constant expression or a concept says. A template can add
/// that body from anywhere, even from within a function, and the question is not asked again for those.
pub fn are_defined_later(preprocessed: &str) -> bool {
    let text = own_text(preprocessed);
    let mut names = BTreeSet::new();
    for at in places(&text, "friend") {
        let friend = &text[at..at + text[at..].find([';', '{']).unwrap_or(0)];
        let is_constant = words(friend).any(|w| matches!(w, "constexpr" | "consteval"));
        let is_deduced = words(friend).any(|w| w == "auto") && !friend.contains("->");
        let has_body = text[at + friend.len()..].starts_with('{') || words(friend).last() == Some("default");
        let Some((head, parameters)) = friend.split_once('(').filter(|_| !has_body) else { continue };
        let head = head.trim_end();
        let start = head.rfind("operator").unwrap_or_else(|| head.trim_end_matches(is_word).len());
        // One with a scope is declared elsewhere, and one without parameters is only found if it is.
        let is_hidden = !head[..start].trim_end().ends_with("::") && !parameters.trim_start().starts_with(')');
        if (is_constant || is_deduced) && is_hidden {
            names.insert(&head[start..]);
        }
    }
    names.into_iter().any(|name| !is_declared_outside(&text, name))
}

/// Whether a function is declared other than as a friend, so that no friend can define it.
fn is_declared_outside(text: &str, name: &str) -> bool {
    const NOT_TYPES: [&str; 7] = ["friend", "return", "co_return", "co_yield", "throw", "else", "case"];
    text.match_indices(name).any(|(at, _)| {
        let head = &text[text[..at].rfind([';', '{', '}']).map_or(0, |i| i + 1)..at];
        let has_type = words(head).next().is_some() && !words(head).any(|w| NOT_TYPES.contains(&w));
        let is_whole = !head.ends_with(is_word) && text[at + name.len()..].trim_start().starts_with('(');
        is_whole && has_type && !head.contains(['(', '=', '.']) && !head.trim_end().ends_with("::")
    })
}

/// Where a word stands by itself.
fn places<'a>(text: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    let alone = move |at: &usize| !text[..*at].ends_with(is_word) && !text[at + word.len()..].starts_with(is_word);
    text.match_indices(word).map(|(at, _)| at).filter(alone)
}

/// The template that `friend class A<int>` or `friend int f<int>(A)` names.
fn instance(friend: &str) -> Option<&str> {
    friend.match_indices('<').find_map(|(at, _)| {
        let before = friend[..at].trim_end();
        let name = before.rsplit(|c| !is_word(c)).next()?;
        let after = friend[at + closing(&friend[at..], '<', '>')? + 1..].trim_start();
        let whole = after.is_empty() || after.starts_with('(');
        let ours = !before.contains("std::") && !matches!(name, "" | "template" | "operator");
        (whole && ours).then_some(name)
    })
}

/// The template that each `friend` names, the class it stands in, and the templates around it.
fn with_owners(text: &str) -> Vec<(&str, &str, Vec<&str>)> {
    let mut out = Vec::new();
    let mut friends = places(text, "friend").peekable();
    let (mut heads, mut start) = (Vec::new(), 0);
    for (at, c) in text.char_indices() {
        if friends.next_if_eq(&at).is_some() {
            let end = text[at..].find([';', '{']).map_or(text.len(), |i| at + i);
            if let Some(name) = instance(&text[at + "friend".len()..end]) {
                let templates = heads.iter().filter(|h: &&&str| places(h, "template").next().is_some());
                let templates = templates.filter_map(|h| classes(h).last()).map(|(n, _)| n).collect();
                let owner = heads.last().and_then(|h| classes(h).last()).map_or("", |(n, _)| n);
                out.push((name, owner, templates));
            }
        }
        match c {
            '{' => heads.push(&text[start..at]),
            '}' => drop(heads.pop()),
            _ => {}
        }
        if matches!(c, '{' | '}' | ';') {
            start = at + 1;
        }
    }
    out
}

/// Names of all template parameters.
fn parameters(text: &str) -> BTreeSet<&str> {
    let lists = places(text, "template").filter_map(|at| {
        let list = text[at + "template".len()..].trim_start();
        Some(&list[1..closing(list, '<', '>')?])
    });
    lists.flat_map(|l| l.split(',')).filter_map(|p| words(p.split('=').next()?).last()).collect()
}

pub fn befriended(preprocessed: &str) -> BTreeSet<String> {
    let text = own_text(preprocessed);
    let parameters = parameters(&text);
    // `Box<int>`, and not `Box<T>` or just `Box`.
    let fixed = |part: &str, name: &str| {
        places(part, name).any(|at| {
            let list = part[at + name.len()..].trim_start();
            let end = list.starts_with('<').then(|| closing(list, '<', '>')).flatten();
            end.is_some_and(|end| !words(&list[..end]).any(|w| parameters.contains(w)))
        })
    };
    let aliases = |owner: &str| -> Vec<&str> {
        let using = text.split("using").skip(1).filter_map(|t| t.split(';').next()?.split_once('='));
        let using = using.filter(|(_, to)| fixed(to, owner)).filter_map(|(name, _)| words(name).next());
        let typedefs = text.split("typedef").skip(1).filter_map(|t| t.split(';').next());
        using.chain(typedefs.filter(|t| fixed(t, owner)).filter_map(|t| words(t).last())).collect()
    };
    // Whether the template, other than its full specialisations, contains something.
    let contains = |friend: &str, wanted: &dyn Fn(&str) -> bool| {
        places(&text, friend).any(|at| {
            let rest = &text[at..];
            // `class A {`, `A<T>::f() {` or `f<T>() {`, but not `void f(A<int>) {`.
            let list = rest[friend.len()..].trim_start();
            let after = if list.starts_with('<') { &list[closing(list, '<', '>').unwrap_or(0)..] } else { list };
            let after = after.trim_start_matches('>').trim_start();
            let head = &text[text[..at].rfind([';', '{', '}']).map_or(0, |i| i + 1)..at + friend.len()];
            let bare: String = head.split_whitespace().collect();
            let is_class = classes(head).last();
            if !after.starts_with("::") && !after.starts_with('(') && is_class.is_none_or(|(n, _)| n != friend)
                || bare.starts_with("template<>")
            {
                return false;
            }
            let Some(open) = rest.find(['{', ';']).filter(|i| rest[*i..].starts_with('{')) else { return false };
            let end = closing(&rest[open..], '{', '}').map_or(rest.len(), |i| open + i);
            wanted(&rest[..end])
        })
    };
    let matters = |(friend, owner, templates): &(&str, &str, Vec<&str>)| {
        if templates.is_empty() {
            return contains(friend, &|body| words(body).any(|w| w == *owner));
        }
        templates.iter().any(|t| {
            let aliases = aliases(t);
            contains(friend, &|body| fixed(body, t) || words(body).any(|w| aliases.contains(&w)))
        })
    };
    let pairs: BTreeSet<_> = with_owners(&text).into_iter().collect();
    pairs.into_iter().filter(matters).map(|(friend, ..)| friend.to_owned()).collect()
}

/// Whether a header belongs to the compiler or the system.
pub fn is_system(path: &str) -> bool {
    SYSTEM.iter().any(|dir| path.contains(dir))
}

/// Fails if a text names one of the `befriended` templates.
pub fn check_text(text: &str, befriended: &str) -> Result<(), &'static str> {
    let uses = |name: &str| words(text).any(|w| w == name);
    if befriended.lines().any(uses) { Err(NAMES_FRIEND) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<String> {
        befriended(text).into_iter().collect()
    }

    #[test]
    fn finds_friends_that_only_a_template_can_define() {
        let later = |text: &str| are_defined_later(&format!("# 1 \"a.h\"\n{text}\n"));
        let friend = "template <int N> struct Flag { friend constexpr auto get(Flag); };";
        assert!(later(friend) && later("struct F { friend auto get(F); };"));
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
    }

    #[test]
    fn finds_befriended_instances() {
        let text = "class A { friend class Handle<int>; friend Base<A, B<int>>; friend int open<int>(const A&, int);\n\
            template <class T> friend class Any; friend class std::vector<int>; friend std::vector<int> all(); };\n\
            template <class T> class Handle { int f(A& a); }; template <class T, class U> struct Base { A* a; };\n\
            template <class T> int open(const A& a, T) { return a.x; }";
        assert_eq!(found(text), ["Base", "Handle", "open"]);
    }

    #[test]
    fn a_full_specialisation_may_use_its_friend() {
        let text = "class big { friend struct formatter<big>; }; template <class T> struct formatter { T t; };\n\
            template <> struct formatter<big> { int f(big& b) { return b.x; } };";
        assert!(found(text).is_empty());
    }

    #[test]
    fn a_template_only_matters_with_fixed_arguments() {
        let owner = "namespace n { template <class T> class Box { int secret_; friend class Proxy<T>; }; }\n";
        let proxy = |body: &str| found(&format!("{owner}template <class T> class Proxy {{ {body} }};"));
        assert!(proxy("int get(Box<T>& b) { return b.secret_; }").is_empty());
        assert_eq!(proxy("int get(Box<int>& b) { return b.secret_; }"), ["Proxy"]);
        assert_eq!(
            found(&format!("{owner}using I = n::Box<int>; template <class T> int Proxy<T>::f(I& i) {{ }}")),
            ["Proxy"]
        );
        assert!(found(&format!("{owner}Box<int> b; template <class T> class Proxy;")).is_empty());
    }
}
