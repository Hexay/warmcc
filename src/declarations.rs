//! Finds declarations in C++ text without parsing it.

use crate::text::{first_word, is_word};
use std::collections::BTreeSet;

pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c| !is_word(c)).filter(|w| !w.is_empty())
}

/// The names that follow one of these words.
pub fn after<'a>(text: &'a str, keywords: &'a [&str]) -> impl Iterator<Item = &'a str> {
    keywords.iter().flat_map(move |k| {
        text.match_indices(k).filter_map(move |(at, _)| {
            let next = &text[at + k.len()..];
            let alone = !text[..at].ends_with(is_word) && next.starts_with(char::is_whitespace);
            Some(first_word(next.trim_start())).filter(|w| alone && !w.is_empty())
        })
    })
}

/// Name of each class in the text, and what follows it.
pub fn classes(text: &str) -> impl Iterator<Item = (&str, &str)> {
    ["class", "struct", "union"].into_iter().flat_map(move |k| {
        text.match_indices(k).filter_map(move |(at, _)| {
            let mut rest = &text[at + k.len()..];
            if text[..at].ends_with(is_word) || rest.starts_with(is_word) {
                return None;
            }
            loop {
                rest = rest.trim_start();
                let word = first_word(rest);
                let next = rest[word.len()..].trim_start();
                if rest.starts_with("[[") {
                    rest = &rest[rest.find("]]")? + 2..];
                } else if matches!(word, "__attribute__" | "alignas" | "__declspec") {
                    rest = &next[closing(next, '(', ')')? + 1..];
                } else if let Some(inner) = next.strip_prefix("::") {
                    rest = inner;
                } else {
                    return (!word.is_empty()).then_some((word, next));
                }
            }
        })
    })
}

/// Where the bracket that the text starts with is closed.
pub fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let at = text.char_indices().find(|(_, c)| {
        depth += i32::from(*c == open) - i32::from(*c == close);
        depth <= 0
    });
    at.map(|(i, _)| i).filter(|i| *i > 0)
}

pub fn typedefs(text: &str) -> impl Iterator<Item = &str> {
    let ends = text.split("typedef").skip(1).filter_map(|t| t.split(';').next());
    ends.filter_map(|t| words(t).last())
}

/// Types that a text names, and classes that it declares but does not define.
pub fn types(text: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut all, mut defined) = (BTreeSet::new(), BTreeSet::new());
    for (name, rest) in classes(text) {
        all.insert(name.to_owned());
        let rest = rest.strip_prefix("final").unwrap_or(rest).trim_start();
        if rest.starts_with(['{', ':']) {
            defined.insert(name);
        }
    }
    let open = all.iter().filter(|n| !defined.contains(n.as_str())).cloned().collect();
    all.extend(after(text, &["enum", "using"]).chain(typedefs(text)).map(str::to_owned));
    (all, open)
}

/// Preprocessed text that does not come from system headers.
pub fn own_text(preprocessed: &str) -> String {
    let mut system = false;
    let mut out = String::new();
    for line in preprocessed.lines() {
        if line.starts_with("# ") {
            system = line.rsplit('"').next().is_some_and(|flags| flags.split(' ').any(|f| f == "3"));
        } else if !system {
            out += line;
            out.push('\n');
        }
    }
    out
}

/// What stands before each `{` or `;` outside functions and classes, and whether it was a `{`.
pub fn declarations(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let (mut start, mut hidden, mut parentheses) = (0, 0, 0_i32);
    for (at, c) in text.char_indices() {
        match c {
            '(' => parentheses += 1,
            ')' => parentheses = (parentheses - 1).max(0),
            '{' | ';' if parentheses == 0 => {
                let head = &text[start..at];
                start = at + 1;
                if hidden == 0 {
                    out.push((head, c == '{'));
                }
                let opens_scope = hidden == 0 && words(head).any(|w| matches!(w, "namespace" | "extern"));
                hidden += i32::from(c == '{' && !opens_scope);
            }
            '}' if parentheses == 0 => {
                hidden = (hidden - 1).max(0);
                start = at + 1;
            }
            _ => {}
        }
    }
    out
}

/// Name of the function that a head declares, and its parameters with their parentheses.
pub fn function(head: &str) -> Option<(&str, &str)> {
    let mut from = 0;
    loop {
        let open = from + head[from..].find('(')?;
        let before = head[..open].trim_end();
        let name = before.rsplit(|c| !is_word(c)).next()?;
        let end = open + closing(&head[open..], '(', ')')?;
        if !matches!(
            name,
            "decltype" | "__attribute__" | "alignas" | "noexcept" | "requires" | "explicit" | "__declspec"
        ) {
            let at = before.rfind("operator").filter(|at| !before[*at + 8..].contains(is_word));
            let at = at.unwrap_or(before.len() - name.len());
            return Some((&head[at..open], &head[open..=end])).filter(|(n, _)| !n.is_empty());
        }
        from = end + 1;
    }
}

/// Names of functions called by concepts and `requires`, except members and qualified ones.
pub fn called_by_concepts(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for keyword in ["concept", "requires"] {
        for (at, _) in text.match_indices(keyword) {
            let rest = &text[at + keyword.len()..];
            if text[..at].ends_with(is_word) || rest.starts_with(is_word) {
                continue;
            }
            let part = if keyword == "concept" { concept(rest) } else { requirement(rest) };
            for (open, _) in part.match_indices('(') {
                let before = part[..open].trim_end();
                let name = before.rsplit(|c| !is_word(c)).next().unwrap_or_default();
                let owner = before[..before.len() - name.len()].trim_end();
                if !name.is_empty() && ![".", "->", "::"].iter().any(|o| owner.ends_with(o)) {
                    out.insert(name.to_owned());
                }
            }
        }
    }
    out
}

/// Up to the `;` that ends a concept.
fn concept(text: &str) -> &str {
    let mut depth = 0;
    let end = text.char_indices().find(|(_, c)| {
        depth += i32::from(*c == '{') - i32::from(*c == '}');
        *c == ';' && depth <= 0
    });
    &text[..end.map_or(text.len(), |(i, _)| i)]
}

/// `(T t) { f(t); }` or `(f(1) > 0)`. The names in a clause without parentheses are concepts.
fn requirement(text: &str) -> &str {
    let start = text.trim_start();
    let list = if start.starts_with('(') { closing(start, '(', ')').map_or(0, |i| i + 1) } else { 0 };
    let next = start[list..].trim_start();
    let body = if next.starts_with('{') { closing(next, '{', '}').unwrap_or(0) } else { 0 };
    &start[..start.len() - next.len() + body]
}
