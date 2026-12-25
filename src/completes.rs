//! Whether a source completes a class from its headers and leaves a private field unused; see `fields`.

use crate::cache::Cache;
use crate::check::if_ok;
use crate::hidden::{is_declared, without_hidden};
use crate::questions::{Macro, directive};
use crate::text::{first_word, is_word, normalised, token};
use crate::warm::Job;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::{fs, io};

const MACROS: &str = "macros";

impl Job {
    /// Takes the text that follows the first `len` bytes. If the macros in it matter, clang is asked to expand them.
    pub fn leaves_field_unused(&self, cache: &Cache, dir: &Path, len: usize, at_risk: &str, text: &str) -> bool {
        if at_risk.is_empty() {
            return false;
        }
        let Ok(known) = fs::read_to_string(dir.join(MACROS)) else { return true };
        let before = normalised(&self.source[..len]);
        let macros = known.lines().chain(names_of_macros(&before)).chain(names_of_macros(text)).collect();
        may_be_unused(at_risk, text, &macros)
            && self.expanded(cache, len).is_none_or(|text| may_be_unused(at_risk, &text, &HashSet::new()))
    }

    /// What follows the first `len` bytes after preprocessing. A precompiled header would not help here.
    fn expanded(&self, cache: &Cache, len: usize) -> Option<String> {
        const MARK: &str = "#pragma warmcc_after_headers";
        let text = cache.temporary();
        fs::write(&text, [&self.source[..len], format!("\n{MARK}\n").as_bytes(), &self.source[len..]].concat()).ok()?;
        let mut c = self.clang();
        c.args(self.forced_includes()).args(["-E", "-P", "-w", "-o", "-", "-x", "c++"]);
        let out = c.args(self.in_place_of_source(&text)).output().and_then(if_ok);
        let _ = fs::remove_file(text);
        let out = out.ok()??;
        String::from_utf8_lossy(&out.stdout).split_once(MARK).map(|(_, after)| after.to_owned())
    }
}

fn names_of_macros(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(Macro::read).map(|m| m.name)
}

pub fn save_macros(dir: &Path, headers: &[String]) -> io::Result<()> {
    let names: BTreeSet<_> = headers.iter().flat_map(|h| names_of_macros(h)).collect();
    fs::write(dir.join(MACROS), names.into_iter().collect::<Vec<_>>().join("\n"))
}

/// The text that clang certainly compiles as it stands: not in a string, under an `#if`, or given to a macro.
fn certain(text: &str, macros: &HashSet<&str>) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut at, mut conditions, mut arguments, mut calls) = (0, 0, 0, false);
    while at < text.len() {
        let rest = &text[at..];
        let starts_line = text[..at].trim_end_matches(' ').ends_with(['\n']) || at == 0;
        if starts_line && rest.starts_with('#') {
            let line = rest.lines().next().unwrap_or_default();
            let kind = first_word(directive(line));
            conditions += i32::from(kind.starts_with("if")) - i32::from(kind == "endif");
            at += line.len();
            continue;
        }
        let len = token(rest, &text[..at]);
        let part = &rest[..len];
        at += len;
        if arguments > 0 || (calls && part == "(") {
            arguments += i32::from(part == "(") - i32::from(part == ")");
        }
        calls = macros.contains(part) || (calls && part.trim().is_empty());
        let is_text = part.len() > 1 && part.starts_with(['"', '\'']);
        let kept = conditions == 0 && (arguments == 0 || (arguments == 1 && part == "(")) && !is_text;
        out += if kept { part } else { " " };
    }
    out
}

/// Whether text that follows the preamble may complete a class without using one of the fields in `at_risk` lines.
/// Setting a field in a constructor's list is no use of it.
fn may_be_unused(at_risk: &str, text: &str, macros: &HashSet<&str>) -> bool {
    let certain = certain(text, macros);
    let (used, _) = uses_and_members(&certain);
    let (named, members) = uses_and_members(text);
    let defined = |name: &str| {
        if name.contains("::") || name.starts_with('+') { members.contains(name) } else { named.contains_key(name) }
    };
    at_risk.lines().filter_map(|line| line.split_once('\t')).filter(|(_, missing)| missing.split(' ').all(defined)).any(
        |(field, _)| {
            let is_used = |uses: &BTreeMap<&str, bool>| uses.get(field) == Some(&true);
            !is_used(&used) || !is_used(&uses_and_members(&without_hidden(&certain, field)).0)
        },
    )
}

/// Every word with whether it is used, and the members that are defined, such as `A::f`, with `+A` for a class `A`.
fn uses_and_members(text: &str) -> (BTreeMap<&str, bool>, HashSet<String>) {
    let mut words: BTreeMap<&str, bool> = BTreeMap::new();
    let mut members = HashSet::new();
    let (mut at, mut last_set) = (0, "");
    for word in text.split(|c| !is_word(c)) {
        let (before, after) = (text[..at].trim_end(), text[at + word.len()..].trim_start());
        at += word.len() + text[at + word.len()..].chars().next().map_or(0, char::len_utf8);
        if word.is_empty() {
            continue;
        }
        let scope = before.strip_suffix('~').map_or(before, str::trim_end).strip_suffix("::");
        members.extend(scope.map(|s| format!("{}::{word}", class_before(s))));
        if matches!(word, "class" | "struct" | "union") {
            members.extend(class_named(after).map(|name| format!("+{name}")));
        }
        let listed = before.ends_with(',') || (before.ends_with(':') && scope.is_none());
        let set = listed && after.starts_with(['(', '{']);
        // In `A(int x) : x(x)` none of the three is a use of the field.
        let from_itself = last_set == word && before.ends_with(['(', '{']) && after.starts_with([')', '}']);
        *words.entry(word).or_default() |= !(set || from_itself || is_declared(before, after));
        last_set = if set { word } else { "" };
    }
    (words, members)
}

/// `B` in `A::B final : C {`, which follows `class`.
fn class_named(text: &str) -> Option<&str> {
    let mut last = None;
    let mut rest = text;
    loop {
        let word = first_word(rest);
        if !word.is_empty() && word != "final" {
            last = Some(word);
        }
        rest = rest[word.len()..].trim_start();
        rest = rest.strip_prefix("::").map_or(rest, str::trim_start);
        if !rest.starts_with(is_word) {
            return last;
        }
    }
}

/// `A` at the end of `ns::A` or `A<int>`.
fn class_before(text: &str) -> &str {
    // Template arguments are short, and a `>` that closes none would lead back to the start of the file.
    const FAR: usize = 1000;
    let mut depth = 0;
    let shortest = text.len().saturating_sub(FAR);
    let mut end = text.trim_end();
    while end.ends_with('>') || depth > 0 {
        let Some(last) = end.chars().next_back().filter(|_| end.len() > shortest) else { return "" };
        depth += i32::from(last == '>') - i32::from(last == '<');
        end = &end[..end.len() - last.len_utf8()];
        if depth == 0 {
            end = end.trim_end();
        }
    }
    end.rsplit(|c| !is_word(c)).next().unwrap_or(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_at_risk_once_its_class_is_complete() {
        let none = HashSet::new();
        let risk = |text| may_be_unused("x\tA::A A::f\n", text, &none);
        assert!(risk("A::A() : x(1) {} int A::f() { return 2; }"));
        assert!(!risk("A::A() : x(1) {} int A::f() { return x; }"));
        assert!(may_be_unused("x\t+Out\n", "class Out {};", &none) && !may_be_unused("x\t+Out\n", "Out* o;", &none));
        assert!(risk("A::A(int x) : x(x) {} int A::f() { return 2; }"));
        assert!(!risk("A::A(int x) : x(x) {} int A::f() { return g(1, x); }"));
        assert!(may_be_unused("x\t+Impl\n", "struct A::Impl final { int y; };", &none));
        assert!(!risk("A::A() : x(1) {}"));
        assert!(!risk("int g(A& a) { A b; return a.f(); }"));
        assert!(risk("A::A(int x) : x(x), y(x + 1) {} int A::f() { return y; }"));
        assert!(!risk("A::A(int x) : x(x) {} int A::f() { return y * x; }"));
        assert!(risk("template <> n::A<B<int>> ::A() {} int A :: f() { return 2; }"));
    }
    #[test]
    fn only_certain_uses_count() {
        let macros = ["assert"].into();
        let risk = |body: &str| {
            may_be_unused(
                "x\tA::A A::f\n",
                &format!("A::A() : x(1) {{}}\nint A::f() {{\n{body}\nreturn 2; }}"),
                &macros,
            )
        };
        for body in
            ["assert(x < (2));", "assert (g(x));", "#if 0\ng(x);\n#endif", "g(\"x\");", "#define USE x", "g('x');"]
        {
            assert!(risk(body), "{body}");
        }
        for body in ["g(x);", "assert(1); x = 2;", "#ifdef A\n#if B\n#endif\n#endif\ng(x);", "g(\"(\", x);"] {
            assert!(!risk(body), "{body}");
        }
    }
}
