//! `consteval` functions that a precompiled header lets code call at run time.
//!
//! A template or lambda that calls one with its own parameter becomes `consteval` itself. Clang before version 24
//! forgets that in a precompiled header, so it emits a call to a function that no object file has. Such a call shows as a
//! missing symbol that no normal compile lacks.

use crate::declarations::closing;
use crate::pragmas;
use crate::text::{first_word, is_word};
use std::collections::BTreeSet;
use std::path::Path;
use std::{fs, io};

const FILE: &str = "immediate";
const KEYWORD: &str = "consteval";

/// What the symbols of `consteval` functions contain.
#[derive(Debug, Default, PartialEq)]
pub struct Immediate {
    names: BTreeSet<String>,
    /// There is an operator or a lambda, which has no name to look for.
    pub unnamed: bool,
}

impl Immediate {
    /// Takes too many, such as another function of the same name.
    pub fn may_be(&self, symbol: &[u8]) -> bool {
        let has = |name: &[u8]| symbol.windows(name.len()).any(|w| w == name);
        self.names.iter().any(|n| has(format!("{}{n}", n.len()).as_bytes()) || symbol.ends_with(n.as_bytes()))
    }

    fn add(&mut self, text: &str, keywords: &BTreeSet<String>) {
        let mut at = 0;
        while let Some(c) = text[at..].chars().next() {
            let word = first_word(&text[at..]);
            if keywords.contains(word) {
                match declared(&text[at + word.len()..]).filter(|_| !text[..at].trim_end().ends_with(')')) {
                    Some(name) => drop(self.names.insert(name.to_owned())),
                    None => self.unnamed = true,
                }
            }
            at += word.len().max(c.len_utf8());
        }
    }
}

/// The name before the parameters of a function. `None` for operators other than literals.
fn declared(text: &str) -> Option<&str> {
    let mut at = 0;
    let mut last = "";
    let mut in_operator = false;
    loop {
        let rest = &text[at..];
        let c = rest.chars().next()?;
        let word = first_word(rest);
        at += word.len().max(c.len_utf8());
        match c {
            '(' if matches!(last, "decltype" | "__attribute__" | "alignas" | "explicit" | "noexcept") => {
                at += closing(rest, '(', ')')?;
            }
            '(' => return Some(last).filter(|n| !n.is_empty() && !in_operator),
            '"' if in_operator => in_operator = false,
            '<' if !in_operator => at += closing(rest, '<', '>')?,
            '{' | '}' | ';' => return None,
            _ => {}
        }
        in_operator |= word == "operator";
        if !word.is_empty() {
            last = word;
        }
    }
}

/// Saves what the preprocessed headers declare, and the macros in their `texts` with which a source can declare more.
pub fn save(dir: &Path, preprocessed: &str, texts: &[String]) -> io::Result<()> {
    let mut keywords = BTreeSet::from([KEYWORD.to_owned()]);
    let mut found = Immediate::default();
    found.add(preprocessed, &keywords);
    pragmas::add_users(texts, &mut keywords);
    let list = |names: BTreeSet<String>| names.into_iter().collect::<Vec<_>>().join(" ");
    fs::write(dir.join(FILE), format!("{}\n{}\n{}", list(keywords), list(found.names), found.unnamed))
}

/// Everything declared by the headers and by the `body` that follows them.
pub fn load(dir: &Path, body: &str) -> io::Result<Immediate> {
    let saved = fs::read_to_string(dir.join(FILE))?;
    let mut lines = saved.lines();
    let mut list =
        || lines.next().unwrap_or_default().split(' ').filter(|w| !w.is_empty()).map(str::to_owned).collect();
    let (keywords, names): (BTreeSet<String>, _) = (list(), list());
    let mut found = Immediate { names, unnamed: saved.ends_with("true") };
    found.add(body, &keywords);
    let is_keyword = |w: &str| keywords.contains(w);
    let defines = |l: &str| l.trim_start().starts_with('#') && l.split(|c| !is_word(c)).any(is_keyword);
    found.unnamed |= body.lines().any(defines);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Immediate {
        let mut out = Immediate::default();
        out.add(text, &BTreeSet::from([KEYWORD.to_owned()]));
        out
    }

    #[test]
    fn finds_names() {
        let text = "consteval int a(int x) { return b(x); } static consteval decltype(c(1)) A<(1)>\n d() noexcept;\n\
            struct S { template <class T> consteval S(T t); }; consteval int operator\"\" _e(char);";
        let expected = ["S", "_e", "a", "d"].map(str::to_owned);
        assert_eq!(found(text), Immediate { names: expected.into(), unnamed: false });
        for unnamed in
            ["consteval A operator+(A, A);", "consteval operator int();", "auto x = [](int) consteval { f(); };"]
        {
            assert!(found(unnamed).unnamed, "{unnamed}");
        }
    }

    #[test]
    fn knows_symbols() {
        let names = found("consteval unsigned hash(int);");
        assert!(names.may_be(b"_Z4hashi") && names.may_be(b"__ZN1a4hashIiEEvT_") && names.may_be(b"_hash"));
        assert!(!names.may_be(b"_Z6rehashi") && !names.may_be(b"_Z5hashsi"));
    }
}
