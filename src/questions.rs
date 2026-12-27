//! Reads what `__has_include` is asked about, also through macros.

use crate::defined::may_be_function_body;
use crate::text::{first_word, is_word};
use crate::uses::{last_word, placed_words};
use std::collections::BTreeSet;

const QUESTIONS: [&str; 3] = ["__has_include", "__has_include_next", "__has_embed"];

/// A `#define`.
pub struct Macro<'a> {
    pub name: &'a str,
    pub parameter: Option<&'a str>,
    pub body: &'a str,
}

impl<'a> Macro<'a> {
    pub fn read(line: &'a str) -> Option<Self> {
        let rest = directive(line).strip_prefix("define ")?.trim_start();
        let name = first_word(rest);
        let rest = &rest[name.len()..];
        let (parameter, body) =
            rest.strip_prefix('(').and_then(|r| r.split_once(')')).map_or((None, rest), |(p, b)| (Some(p), b));
        Some(Self { name, parameter: parameter.map(str::trim), body: body.trim() })
    }

    /// Whether it may define a function of a class that it is given, as in `#define GET(C) int C::get() {`.
    pub fn defines_members(&self) -> bool {
        let is_given = |class: &str| self.parameter.is_some_and(|p| p.split(',').any(|p| p.trim() == class));
        // The name can be put together, as in `C::get##N() {`, or follow the macro.
        let body = self.body.replace("##", "");
        let ends_in_scope = body.trim_end().strip_suffix("::").is_some_and(|s| is_given(last_word(s.trim_end())));
        ends_in_scope
            || placed_words(&body).any(|(before, _, after)| {
                let scope = before.trim_end_matches('~').trim_end().strip_suffix("::");
                scope.is_some_and(|s| is_given(last_word(s.trim_end()))) && may_be_function_body(after)
            })
    }
}

pub fn directive(line: &str) -> &str {
    let line = line.trim_start();
    ["#", "%:"].iter().find_map(|mark| line.strip_prefix(mark)).unwrap_or_default().trim_start()
}

/// Whether a line of the `text`, which has no comments, includes a file.
pub fn includes(text: &str) -> bool {
    text.lines().map(directive).any(|d| ["include", "import", "__include"].iter().any(|word| d.starts_with(word)))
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

/// Macros that clang defines as 1 for some target, though their names are not reserved.
const BUILT_IN: &str = "linux unix i386 mips sparc sun mc68000 AVR MIPSEB MIPSEL MSP430 WIN32 WIN64 WINNT";

/// Stands for a name that depends on what a macro is given.
const ANYTHING: &str = "";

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
        let asked = asked[..asked.find(')').unwrap_or(asked.len())].trim();
        let made_from_parameter = |p: &str| !p.is_empty() && asked.split(|c| !is_word(c)).any(|w| w == p);
        match header_name(asked) {
            Some(_) if parameter.is_some_and(made_from_parameter) => out.push(ANYTHING),
            Some((_, quoted)) => {
                let is_direct = known.is_none() && QUESTIONS.contains(&word);
                out.extend((!is_direct && !quoted).then_some(asked));
            }
            None if parameter == Some(asked) => {}
            None => out.push(asked),
        }
    }
    out
}

/// The file names that a macro, or a name given to one, can stand for. `None` if they cannot be worked out.
pub fn meanings(name: &str, macros: &[Macro], depth: u32) -> Option<Vec<String>> {
    match header_name(name) {
        Some((_, true)) => return Some(vec![name.to_owned()]),
        Some((name, false)) => return spellings(name, macros),
        None => {}
    }
    let defined: Vec<_> = macros.iter().filter(|m| m.name == name && m.parameter.is_none()).collect();
    if defined.is_empty() || depth > 8 {
        return None;
    }
    let each = defined.into_iter().map(|m| meanings(m.body, macros, depth + 1));
    each.collect::<Option<Vec<_>>>().map(|all| all.concat())
}

/// Clang replaces words in `<conf/BOARD.h>` that are macros, unless `__has_include` is given the name directly.
fn spellings(name: &str, macros: &[Macro]) -> Option<Vec<String>> {
    let mut all = vec!["<".to_owned()];
    for piece in name.split_inclusive(|c| !is_word(c)) {
        let word = piece.trim_end_matches(|c| !is_word(c));
        let words = replacements(word, macros)?;
        let longer =
            |start: &String| words.iter().map(|w| [start, *w, &piece[word.len()..]].concat()).collect::<Vec<_>>();
        all = all.iter().flat_map(longer).collect();
        if all.len() > 64 {
            return None;
        }
    }
    Some(all.into_iter().map(|name| name + ">").collect())
}

/// A word and all that it can become. `None` if that may be more than a word.
fn replacements<'a>(word: &'a str, macros: &[Macro<'a>]) -> Option<Vec<&'a str>> {
    let mut found = vec![word];
    let mut next = 0;
    while let Some(&word) = found.get(next) {
        next += 1;
        let mut bodies: Vec<_> = macros.iter().filter(|m| m.name == word).map(|m| (m.parameter, m.body)).collect();
        if BUILT_IN.split_whitespace().any(|name| name == word) {
            bodies.push((None, "1"));
        }
        // Clang may define it, except for glibc's names such as `__fcntl_time64`.
        if word.starts_with("TARGET_") || word.starts_with('_') && !word.ends_with("_time64") {
            return None;
        }
        for (parameter, body) in bodies {
            if parameter.is_some() || body.is_empty() || !body.chars().all(is_word) {
                return None;
            }
            if !found.contains(&body) {
                found.push(body);
            }
        }
    }
    Some(found)
}

/// The name in `"name"` or `<name>`, and whether it was quoted.
pub fn header_name(text: &str) -> Option<(&str, bool)> {
    let (rest, close) = text.strip_prefix('"').map(|r| (r, '"')).or(text.strip_prefix('<').map(|r| (r, '>')))?;
    let name = &rest[..rest.find([close, '\n'])?];
    (!name.is_empty() && rest[name.len()..].starts_with(close)).then_some((name, close == '"'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_directive_includes_a_file() {
        for yes in
            ["#include <a>", "int x;\n # include_next \"a\"", "%:include NAME", "#import <a>", "#__include_macros <a>"]
        {
            assert!(super::includes(yes), "{yes}");
        }
        for no in ["f(\"#include\");", "int includePaths;", "#define include 1", "#if __has_include(<a>)\n#endif"] {
            assert!(!super::includes(no), "{no}");
        }
    }

    #[test]
    fn knows_macros_that_define_functions_of_a_class() {
        let defines = |line: &str| Macro::read(line).unwrap().defines_members();
        assert!(defines("#define GET(C) int C::get() { return 1; }") && defines("#define D(x, C) C::~C() = default;"));
        assert!(!defines("#define REGISTER(C) if (on) { C::init(); add(C::make()); }"));
        assert!(!defines("#define TEST(C) int B::get() { return C; }") && !defines("#define X int C::get() { }"));
    }
}
