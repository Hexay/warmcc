//! Whether a source completes a class from its headers and leaves a private field unused; see `fields`.

use crate::text::{first_word, is_word};
use std::collections::{BTreeMap, HashSet};

/// Whether text that follows the preamble may complete a class without using one of the fields in `at_risk` lines.
/// Setting a field in a constructor's list is no use of it.
pub fn may_be_unused(at_risk: &str, text: &str) -> bool {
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
        *words.entry(word).or_default() |= !(set || from_itself || is_parameter(before, after));
        last_set = if set { word } else { "" };
    }
    let defined = |name: &str| {
        if name.contains("::") || name.starts_with('+') { members.contains(name) } else { words.contains_key(name) }
    };
    at_risk
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .any(|(field, missing)| words.get(field) != Some(&true) && missing.split(' ').all(defined))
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

/// Whether a name stands where one is declared, as in `int x,` or `const T& x)`.
fn is_parameter(before: &str, after: &str) -> bool {
    const NOT_TYPES: [&str; 12] = [
        "return",
        "co_return",
        "co_yield",
        "co_await",
        "throw",
        "delete",
        "case",
        "else",
        "sizeof",
        "not",
        "and",
        "or",
    ];
    let of_type = before.trim_end_matches(['&', '*', ' ']);
    let last = of_type.rsplit(|c| !is_word(c)).next().unwrap_or_default();
    let is_type = of_type.ends_with(is_word) && !NOT_TYPES.contains(&last);
    after.starts_with([',', ')']) && (is_type || (of_type.ends_with('>') && !of_type.ends_with("->")))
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
        let risk = |text| may_be_unused("x\tA::A A::f\n", text);
        assert!(risk("A::A() : x(1) {} int A::f() { return 2; }"));
        assert!(!risk("A::A() : x(1) {} int A::f() { return x; }"));
        assert!(may_be_unused("x\t+Out\n", "class Out {};") && !may_be_unused("x\t+Out\n", "Out* o;"));
        assert!(risk("A::A(int x) : x(x) {} int A::f() { return 2; }"));
        assert!(!risk("A::A(int x) : x(x) {} int A::f() { return g(1, x); }"));
        assert!(may_be_unused("x\t+Impl\n", "struct A::Impl final { int y; };"));
        assert!(!risk("A::A() : x(1) {}"));
        assert!(!risk("int g(A& a) { A b; return a.f(); }"));
        assert!(risk("template <> n::A<B<int>> ::A() {} int A :: f() { return 2; }"));
    }
}
