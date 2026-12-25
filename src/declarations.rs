//! Finds declarations in C++ text without parsing it.

use crate::text::{first_word, is_word};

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

/// Where the bracket that the text starts with is closed. A `>` in parentheses or in `->` closes nothing.
pub fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let (mut depth, mut inner, mut last) = (0, 0, ' ');
    let at = text.char_indices().find(|(_, c)| {
        if open == '<' {
            inner += i32::from(matches!(c, '(' | '[' | '{')) - i32::from(matches!(c, ')' | ']' | '}'));
        }
        if inner == 0 && !(*c == '>' && last == '-') {
            depth += i32::from(*c == open) - i32::from(*c == close);
        }
        last = *c;
        depth <= 0 || inner < 0
    });
    at.map(|(i, _)| i).filter(|i| *i > 0 && inner == 0)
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
