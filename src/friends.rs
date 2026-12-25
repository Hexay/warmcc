//! Templates of which a class befriends one instance, as in `friend class Handle<int>`.
//!
//! Clang then checks what other instances may use only when they are instantiated, and a precompiled header forgets
//! that. If the class is a template itself, this only matters where the befriended one uses it with fixed arguments:
//! `Box<int>` and not `Box<T>`.

use crate::declarations::{classes, closing, own_text, words};
use crate::text::is_word;
use std::collections::BTreeSet;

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

/// Names of the templates around each `friend`, or none if its class is not in a template.
fn with_owners(text: &str) -> Vec<(&str, Vec<&str>)> {
    let mut out = Vec::new();
    let mut friends = places(text, "friend").peekable();
    let (mut heads, mut start) = (Vec::new(), 0);
    for (at, c) in text.char_indices() {
        if friends.next_if_eq(&at).is_some() {
            let end = text[at..].find([';', '{']).map_or(text.len(), |i| at + i);
            if let Some(name) = instance(&text[at + "friend".len()..end]) {
                let templates = heads.iter().filter(|h: &&&str| places(h, "template").next().is_some());
                out.push((name, templates.filter_map(|h| classes(h).last()).map(|(n, _)| n).collect()));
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
    let uses_fixed = |friend: &str, owner: &str| {
        let aliases = aliases(owner);
        places(&text, friend).any(|at| {
            let rest = &text[at..];
            // `class A {`, `A<T>::f() {` or `f<T>() {`, but not `void f(A<int>) {`.
            let list = rest[friend.len()..].trim_start();
            let after = if list.starts_with('<') { &list[closing(list, '<', '>').unwrap_or(0)..] } else { list };
            let after = after.trim_start_matches('>').trim_start();
            let is_class = classes(&text[text[..at].rfind([';', '{', '}']).unwrap_or(0)..at + friend.len()]).last();
            if !after.starts_with("::") && !after.starts_with('(') && is_class.is_none_or(|(n, _)| n != friend) {
                return false;
            }
            let Some(open) = rest.find(['{', ';']).filter(|i| rest[*i..].starts_with('{')) else { return false };
            let end = closing(&rest[open..], '{', '}').map_or(rest.len(), |i| open + i);
            fixed(&rest[..end], owner) || words(&rest[..end]).any(|w| aliases.contains(&w))
        })
    };
    let pairs: BTreeSet<_> = with_owners(&text).into_iter().collect();
    let matters =
        |(friend, owners): &(&str, Vec<&str>)| owners.is_empty() || owners.iter().any(|o| uses_fixed(friend, o));
    pairs.into_iter().filter(matters).map(|(friend, _)| friend.to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::befriended;

    fn found(text: &str) -> Vec<String> {
        befriended(text).into_iter().collect()
    }

    #[test]
    fn finds_befriended_instances() {
        let text = "class A { friend class Handle<int>; friend Base<A, B<int>>; friend int open<int>(const A&, int);\n\
            template <class T> friend class Any; friend class std::vector<int>; friend std::vector<int> all(); };";
        assert_eq!(found(text), ["Base", "Handle", "open"]);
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
