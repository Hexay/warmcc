//! What the text of a source may define, without parsing it. Too much is fine.

use crate::declarations::closing;
use crate::missing::UNKNOWN;
use crate::text::{first_word, is_word};
use crate::uses::{last_word, passed_to_macros, placed_words};
use std::collections::HashSet;

/// `operator<<` from what follows `operator`. Without the rest if that is a word, as in `operator bool`.
pub fn operator_name(after: &str) -> String {
    let after = after.trim_start();
    let symbols = after.len() - after.trim_start_matches(|c| "+-*/%^&|~!=<>,[]".contains(c)).len();
    let symbols = if after.starts_with('(') { "()" } else { &after[..symbols] };
    format!("operator{symbols}")
}

/// What a text may define, of the names that are wanted.
pub struct Defined<'a> {
    words: HashSet<&'a str>,
    /// Functions and classes, by their last name. Those of the first have a scope, as in `A::f`.
    scoped: HashSet<String>,
    functions: HashSet<String>,
    classes: HashSet<&'a str>,
    /// Whether a macro stands for a class, as in `SELF::f() {`, and for its constructor, as in `SELF::SELF() {`.
    names_by_macro: bool,
    constructs_by_macro: bool,
    /// Given to a macro that may define any function of a class.
    made: HashSet<&'a str>,
}

impl<'a> Defined<'a> {
    /// Takes parts of a class as `missing` writes them.
    pub fn read(text: &'a str, wanted: &[&str], macros: &HashSet<&str>, defining: &HashSet<&str>) -> Self {
        let made = passed_to_macros(text, defining);
        let passed = passed_to_macros(text, macros);
        let names: HashSet<_> = wanted.iter().map(|part| last_name(part)).collect();
        let [mut scoped, mut functions] = [HashSet::new(), HashSet::new()];
        let [mut all, mut classes] = [HashSet::new(), HashSet::new()];
        let (mut names_by_macro, mut constructs_by_macro) = (false, false);
        for (before, word, after) in placed_words(text) {
            all.insert(word);
            if macros.contains(word) && before.trim_end_matches('~').trim_end().ends_with("::") {
                constructs_by_macro |= may_be_function_body(after);
            }
            let name = if word == "operator" { operator_name(after) } else { word.to_owned() };
            if !names.contains(&*name) {
                continue;
            }
            let is_passed = passed.contains(word) && before.ends_with(['(', ',']) && after.starts_with([')', ',']);
            if is_passed || macros.contains(last_word(before)) || macros.contains(first_word(after)) {
                classes.insert(word);
                scoped.insert(name.clone());
                functions.insert(name);
                continue;
            }
            if may_be_class_body(after) {
                classes.insert(word);
            }
            if may_be_function_body(if word == "operator" { after_operator(after) } else { after }) {
                let before = before.strip_suffix('~').map_or(before, str::trim_end);
                if let Some(scope) = before.strip_suffix("::") {
                    names_by_macro |= macros.contains(last_word(scope.trim_end()));
                    scoped.insert(name.clone());
                }
                functions.insert(name);
            }
        }
        Self { words: all, scoped, functions, classes, names_by_macro, constructs_by_macro, made }
    }

    pub fn has(&self, part: &str) -> bool {
        let name = last_name(part);
        match part.rsplit_once("::") {
            _ if part.starts_with(UNKNOWN) => true,
            _ if part.starts_with('+') => self.classes.contains(name),
            Some((class, _)) => {
                let is_named = self.names_by_macro || self.words.contains(class);
                let is_constructed = self.constructs_by_macro && class == name;
                self.made.contains(class) || is_constructed || (is_named && self.scoped.contains(name))
            }
            None => self.functions.contains(name),
        }
    }
}

fn last_name(part: &str) -> &str {
    part.rsplit("::").next().unwrap_or(part).trim_start_matches('+')
}

/// Without a bracket at the start. `None` if its end is far away or cannot be found.
fn after_bracket(text: &str, open: char, close: char) -> Option<&str> {
    const FAR: usize = 4000;
    let near = &text[..text.char_indices().map(|(i, _)| i).take_while(|i| *i <= FAR).last().unwrap_or(0)];
    let near = if text.len() <= FAR { text } else { near };
    closing(near, open, close).map(|at| text[at + 1..].trim_start())
}

/// The parameters of `operator<<(` or `operator std::vector<int>(`.
fn after_operator(after: &str) -> &str {
    let after = after.trim_start();
    let after = after.strip_prefix('(').and_then(|rest| rest.trim_start().strip_prefix(')')).unwrap_or(after);
    &after[after.find('(').unwrap_or(after.len())..]
}

/// Whether a class may be defined whose name is before `after`, as in `A final : B {`.
fn may_be_class_body(after: &str) -> bool {
    let after = if after.starts_with('<') { after_bracket(after, '<', '>') } else { Some(after) };
    let Some(after) = after else { return true };
    // `final`, or a macro for it.
    let after = after.trim_start_matches(|c: char| is_word(c) || c.is_whitespace());
    after.starts_with(['{', '#']) || (after.starts_with(':') && !after.starts_with("::"))
}

/// Whether a function may be defined whose name is before `after`. After a call comes `;` or an operator instead.
pub fn may_be_function_body(after: &str) -> bool {
    let after = if after.starts_with('<') { after_bracket(after, '<', '>') } else { Some(after) };
    let Some(mut after) = after else { return true };
    while let Some(rest) = after.strip_prefix("[[") {
        let Some(end) = rest.find("]]") else { return true };
        after = rest[end + 2..].trim_start();
    }
    // As in `int (f)(A&) {`.
    after = after.trim_start_matches(|c: char| c == ')' || c.is_whitespace());
    if !after.starts_with('(') {
        return false;
    }
    let Some(mut rest) = after_bracket(after, '(', ')') else { return true };
    // As in `int (*f(A&))(int) {`.
    if rest.starts_with(')') {
        rest = rest.trim_start_matches(|c: char| c == ')' || c.is_whitespace());
        return rest.starts_with('(');
    }
    let after_reference = rest.trim_start_matches('&').trim_start();
    let is_qualified = after_reference.starts_with('{')
        || ["noexcept", "->", "requires", "try"].iter().any(|w| after_reference.starts_with(w));
    rest.starts_with(['{', ':', '=', '[', '#']) || rest.starts_with("->") || rest.starts_with(is_word) || is_qualified
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_completes_a_class() {
        let has = |text: &str, part: &str| {
            Defined::read(text, &[part], &HashSet::from(["SELF", "NONE", "DECL"]), &HashSet::from(["GET"])).has(part)
        };
        for (text, part) in [
            ("A::A() : x(1) {} int A :: f() { return 2; }", "A::f"),
            ("A::~A() {}", "A::A"),
            ("template <> n::A<B<int>> ::A() {}", "A::A"),
            ("A::A(const A&) = default;", "A::A"),
            ("A::operator std::vector<int>() const {}", "A::operator"),
            ("int A::operator()(int) {}", "A::operator()"),
            ("auto A::f() & -> int {}", "A::f"),
            ("struct alignas(8) A::Impl final { int y; };", "+Impl"),
            ("struct Codec<int>::Impl : Base { int y; };", "+Impl"),
            ("class [[x]] Out {};", "+Out"),
            ("struct A::Impl Q_DECL_FINAL : B {};", "+Impl"),
            ("int A::f [[gnu::cold]] () {}", "A::f"),
            ("int A::f NONE { return 1; }", "A::f"),
            ("SELF A(int) {}", "A::A"),
            ("DECL(A) { int x; };", "+A"),
            ("GET(A)", "A::f"),
            ("SELF::SELF() {}", "A::A"),
            ("int SELF::f() {}", "A::f"),
            ("S& operator<<(S& s, A) {}", "operator<<"),
            ("S& ::n::operator << (S& s, A) {}", "operator<<"),
            ("void swap(A& a, A& b) {}", "swap"),
            ("template <> int peek<A>(A) {}", "peek"),
            ("API(int) peek(A) {} decltype(base) peek(A) {}", "peek"),
            ("int (peek)(A) {}", "peek"),
            ("int (*peek(A))(int) {}", "peek"),
            ("A::A(int v)\n#if B\n : x(1)\n#endif\n {}", "A::A"),
            ("", UNKNOWN),
        ] {
            assert!(has(text, part), "{text}");
        }
        for (text, part) in [
            ("int g(A& a) { A b; return a.f(); }", "A::f"),
            ("int B::f() { return 1; }", "A::f"),
            ("int B::f() { return SPACE::g(1); }", "A::f"),
            ("int (A::*p)() = &A::f;", "A::f"),
            ("Out* o;", "+Out"),
            ("{ std::swap(a, b); return std::swap(a, b) + swap(a, b); }", "swap"),
            ("{ if (peek(a) && peek(b)) return g(peek(a)); }", "peek"),
            ("S operator+(S a, S b) {}", "operator<<"),
        ] {
            assert!(!has(text, part), "{text}");
        }
    }
}
