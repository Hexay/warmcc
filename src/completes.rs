//! Whether a source completes a class from its headers and leaves a private field unused; see `fields`.

use crate::text::is_word;
use std::collections::{BTreeMap, HashSet};

/// Whether text that follows the preamble may complete a class without using one of the fields in `at_risk` lines.
/// Setting a field in a constructor's list is no use of it.
pub fn may_be_unused(at_risk: &str, text: &str) -> bool {
    let mut words: BTreeMap<&str, bool> = BTreeMap::new();
    let mut members = HashSet::new();
    let mut at = 0;
    for word in text.split(|c| !is_word(c)) {
        let (before, after) = (text[..at].trim_end(), text[at + word.len()..].trim_start());
        at += word.len() + text[at + word.len()..].chars().next().map_or(0, char::len_utf8);
        if word.is_empty() {
            continue;
        }
        let scope = before.strip_suffix('~').map_or(before, str::trim_end).strip_suffix("::");
        members.extend(scope.map(|s| format!("{}::{word}", class_before(s))));
        if matches!(class_before(before), "class" | "struct" | "union") {
            members.insert(format!("+{word}"));
        }
        let listed = before.ends_with(',') || (before.ends_with(':') && scope.is_none());
        *words.entry(word).or_default() |= !(listed && after.starts_with(['(', '{']));
    }
    let defined = |name: &str| {
        if name.contains("::") || name.starts_with('+') { members.contains(name) } else { words.contains_key(name) }
    };
    at_risk
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .any(|(field, missing)| words.get(field) != Some(&true) && missing.split(' ').all(defined))
}

/// `A` at the end of `ns::A` or `A<int>`.
fn class_before(text: &str) -> &str {
    let mut depth = 0;
    let mut end = text.trim_end();
    while end.ends_with('>') || depth > 0 {
        let Some(last) = end.chars().next_back() else { return "" };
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
        assert!(!risk("A::A() : x(1) {}"));
        assert!(!risk("int g(A& a) { A b; return a.f(); }"));
        assert!(risk("template <> n::A<B<int>> ::A() {} int A :: f() { return 2; }"));
    }
}
