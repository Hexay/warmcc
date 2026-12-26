//! Reads what `__has_include` is asked about, also through macros.

use crate::text::{first_word, is_word};
use std::collections::BTreeSet;

const QUESTIONS: [&str; 3] = ["__has_include", "__has_include_next", "__has_embed"];

/// A `#define`.
pub struct Macro<'a> {
    pub name: &'a str,
    parameter: Option<&'a str>,
    pub body: &'a str,
}

impl<'a> Macro<'a> {
    pub fn read(line: &'a str) -> Option<Self> {
        let rest = directive(line).strip_prefix("define ")?;
        let name = first_word(rest);
        let rest = &rest[name.len()..];
        let (parameter, body) =
            rest.strip_prefix('(').and_then(|r| r.split_once(')')).map_or((None, rest), |(p, b)| (Some(p), b));
        Some(Self { name, parameter: parameter.map(str::trim), body: body.trim() })
    }

    /// Whether it may define a function of a class that it is given, as in `#define GET(C) int C::get() {`.
    pub fn defines_members(&self) -> bool {
        let given = |scope: &str| {
            let class = scope.trim_end().rsplit(|c| !is_word(c)).next().unwrap_or_default();
            !class.is_empty() && self.parameter.is_some_and(|p| p.split(',').any(|p| p.trim() == class))
        };
        let mut scopes: Vec<_> = self.body.split("::").collect();
        scopes.pop();
        self.body.contains(['{', '=']) && scopes.into_iter().any(given)
    }
}

pub fn directive(line: &str) -> &str {
    line.trim_start().strip_prefix('#').unwrap_or_default().trim_start()
}

/// The macros that ask whether a file exists, directly or through each other.
pub fn macros_that_ask<'a>(macros: &[Macro<'a>]) -> BTreeSet<&'a str> {
    let mut asking: BTreeSet<&str> = QUESTIONS.into();
    loop {
        let before = asking.len();
        for m in macros.iter().filter(|m| m.body.split(|c| !is_word(c)).any(|w| asking.contains(w))).collect::<Vec<_>>()
        {
            asking.insert(m.name);
        }
        if asking.len() == before {
            return asking;
        }
    }
}

/// What a line asks about other than a plain file name: `NAME` in `#if __has_include(NAME)`, or in a macro for it.
pub fn questions<'a>(line: &'a str, asking: &BTreeSet<&str>) -> Vec<&'a str> {
    let known = Macro::read(line);
    let text = match &known {
        Some(m) => m.body,
        None if directive(line).starts_with("if") || directive(line).starts_with("elif") => directive(line),
        None => return Vec::new(),
    };
    let parameter = known.as_ref().and_then(|m| m.parameter);
    let mut out = Vec::new();
    let mut at = 0;
    for word in text.split(|c| !is_word(c)) {
        let after = text[at + word.len()..].trim_start();
        at += word.len() + text[at + word.len()..].chars().next().map_or(0, char::len_utf8);
        let Some(asked) = after.strip_prefix('(').filter(|_| asking.contains(word)).map(str::trim_start) else {
            continue;
        };
        let asked = &asked[..asked.find(')').unwrap_or(asked.len())];
        let made_from_parameter = |p: &str| !p.is_empty() && asked.split(|c| !is_word(c)).any(|w| w == p);
        match header_name(asked) {
            Some(_) if !parameter.is_some_and(made_from_parameter) => {}
            _ if parameter == Some(asked.trim()) => {}
            _ => out.push(asked.trim()),
        }
    }
    out
}

/// The file names that a macro can stand for. `None` if they cannot be worked out.
pub fn meanings<'a>(name: &str, macros: &[Macro<'a>], depth: u32) -> Option<Vec<&'a str>> {
    let defined: Vec<_> = macros.iter().filter(|m| m.name == name && m.parameter.is_none()).collect();
    if defined.is_empty() || depth > 8 {
        return None;
    }
    let each = defined.into_iter().map(|m| match header_name(m.body) {
        Some(_) => Some(vec![m.body]),
        None => meanings(m.body, macros, depth + 1),
    });
    each.collect::<Option<Vec<_>>>().map(|all| all.concat())
}

/// The name in `"name"` or `<name>`, and whether it was quoted.
pub fn header_name(text: &str) -> Option<(&str, bool)> {
    let (rest, close) = text.strip_prefix('"').map(|r| (r, '"')).or(text.strip_prefix('<').map(|r| (r, '>')))?;
    let name = &rest[..rest.find([close, '\n'])?];
    (!name.is_empty() && rest[name.len()..].starts_with(close)).then_some((name, close == '"'))
}
