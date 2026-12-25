//! What the text of a source surely uses and defines, without parsing it.

use crate::declarations::{classes, words};
use crate::questions::directive;
use crate::text::{first_word, is_word, token};
use std::collections::HashSet;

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

/// Each word with the text before and after it.
fn placed_words(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut at = 0;
    text.split(|c| !is_word(c)).filter_map(move |word| {
        let (before, after) = (&text[..at], &text[at + word.len()..]);
        at += word.len() + after.chars().next().map_or(0, char::len_utf8);
        (!word.is_empty()).then(|| (before.trim_end(), word, after.trim_start()))
    })
}

/// Other names, such as `size`, can be too much else.
pub fn looks_like_field(name: &str) -> bool {
    name.ends_with('_') || name.starts_with('_') || name.starts_with("m_")
}

/// Names of fields that are used beyond doubt.
pub fn surely_used<'a>(text: &'a str, macros: &HashSet<&str>) -> HashSet<&'a str> {
    let certain = certain(text, macros);
    let mut used = HashSet::new();
    for (before, word, after) in placed_words(&certain).filter(|(_, w, _)| looks_like_field(w)) {
        // Setting a field in a constructor's list is no use of it.
        let is_set = before.ends_with([',', ':']) && after.starts_with(['(', '{']);
        let of_other = before.ends_with(['.', ':']) || (before.ends_with("->") && !before.ends_with("this->"));
        if !is_set && !of_other && !macros.contains(word) {
            used.insert(word);
        }
    }
    let mut declared = HashSet::new();
    for (before, word, after) in placed_words(text).filter(|(_, w, _)| used.contains(w)) {
        if !declared.contains(word) && may_be_declared(before, after, macros) {
            declared.insert(word);
        }
    }
    placed_words(text).map(|(_, w, _)| w).filter(|w| used.contains(w) && !declared.contains(w)).collect()
}

/// Whether a name stands where one could be declared, as in `int x,` or `const T& x)`. Too often is fine.
fn may_be_declared(before: &str, after: &str, macros: &HashSet<&str>) -> bool {
    if !after.starts_with([',', ')', ';', '{', '}', '[', '(', '=', ':', ']']) || after.starts_with("==") {
        return false;
    }
    let last = last_word(before);
    let outer = || before[..before.len() - 1].trim_end();
    match before.chars().next_back() {
        Some('&' | '*') => true,
        Some('>') => !before.ends_with("->"),
        Some(':') => before.ends_with("::"),
        Some(',') => !is_in_constructor_list(before) && !is_argument(before, macros),
        Some('{') => words(outer().rsplit([';', '{', '}']).next().unwrap_or_default()).any(|w| w == "enum"),
        // A capture or a structured binding, but not an index.
        Some('[') => !after.starts_with(']') || outer().ends_with('&') || last_word(outer()) == "auto",
        _ => !last.is_empty() && !is_no_type(last),
    }
}

fn last_word(text: &str) -> &str {
    text.rsplit(|c| !is_word(c)).next().unwrap_or_default()
}

/// The text before the bracket that is still open at the end, and that bracket. `None` if a string is in the way.
fn open_bracket(text: &str) -> Option<(&str, char)> {
    let mut depth = 0;
    for (at, c) in text.char_indices().rev() {
        match c {
            '"' | '\'' => return None,
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' if depth == 0 => return Some((text[..at].trim_end(), c)),
            '(' | '[' | '{' => depth -= 1,
            ';' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// Whether what follows `f(a,` is passed to a function.
fn is_argument(before: &str, macros: &HashSet<&str>) -> bool {
    let Some((outer, '(')) = open_bracket(before) else { return false };
    let callee = last_word(outer);
    let is_statement = matches!(callee, "" | "for" | "if" | "while" | "switch");
    !is_statement && !callee.contains("offsetof") && !macros.contains(callee)
}

/// Whether what follows `: a(1), b{2},` is the next field that a constructor sets.
fn is_in_constructor_list(before: &str) -> bool {
    let mut rest = before;
    while let Some(set) = rest.strip_suffix(',').map(str::trim_end).filter(|set| set.ends_with([')', '}'])) {
        let Some((name, _)) = open_bracket(&set[..set.len() - 1]) else { return false };
        rest = name.trim_end_matches(is_word).trim_end();
        if rest.ends_with(':') {
            return !rest.ends_with("::");
        }
    }
    false
}

/// `operator<<` from what follows `operator`. Without the rest if that is a word, as in `operator bool`.
pub fn operator_name(after: &str) -> String {
    let after = after.trim_start();
    let symbols = after.len() - after.trim_start_matches(|c| "+-*/%^&|~!=<>,[]".contains(c)).len();
    let symbols = if after.starts_with('(') { "()" } else { &after[..symbols] };
    format!("operator{symbols}")
}

/// What the text defines: members such as `A::f`, `+A` for a class `A`, and other functions by their name.
pub fn defined(text: &str) -> HashSet<String> {
    let mut found: HashSet<_> = classes(text).map(|(name, _)| format!("+{name}")).collect();
    for (before, word, after) in placed_words(text) {
        let name = if word == "operator" { operator_name(after) } else { word.to_owned() };
        let mut start = before.strip_suffix('~').map_or(before, str::trim_end);
        if let Some(scope) = start.strip_suffix("::") {
            found.insert(format!("{}::{name}", class_before(scope)));
        }
        // A namespace looks the same as a class.
        while let Some(scope) = start.strip_suffix("::") {
            // As in `void ::n::f()`.
            let is_global = scope.ends_with(char::is_whitespace);
            let class = if is_global { "" } else { class_before(scope) };
            let end = if class.is_empty() { scope.len() } else { class.as_ptr() as usize - scope.as_ptr() as usize };
            start = scope[..end].trim_end();
            if class.is_empty() {
                break;
            }
        }
        let has_type = start.ends_with(['&', '*', '>']) || (start.ends_with(is_word) && !is_no_type(last_word(start)));
        if has_type && (after.starts_with(['(', '<']) || word == "operator") {
            found.insert(name);
        }
    }
    found
}

fn is_no_type(word: &str) -> bool {
    const WORDS: &str = " return co_return co_yield co_await throw delete case else do sizeof not and or xor goto ";
    WORDS.contains(&format!(" {word} "))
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
    fn finds_what_completes_a_class() {
        let has = |text: &str, name: &str| defined(text).contains(name);
        assert!(has("A::A() : x(1) {} int A :: f() { return 2; }", "A::f") && has("A::~A() {}", "A::A"));
        assert!(has("template <> n::A<B<int>> ::A() {}", "A::A"));
        assert!(has("struct alignas(8) A::Impl final { int y; };", "+Impl") && has("class [[x]] Out {};", "+Out"));
        assert!(has("S& operator<<(S& s, A) {}", "operator<<") && has("S& n::operator << (S& s, A) {}", "operator<<"));
        assert!(!has("S operator+(S a, S b) {}", "operator<<") && has("int A::operator()(int) {}", "A::operator()"));
        assert!(has("A::operator bool() {}", "A::operator") && has("A<B> ::n::m::get(A) {}", "get"));
        assert!(has("void n::reset(A& a) {}", "reset") && has("template <> int peek<A>(A) {}", "peek"));
        assert!(
            has("void swap(A& a, A& b) {}", "swap") && !has("{ std::swap(a, b); return std::swap(a, b); }", "swap")
        );
        assert!(!has("int g(A& a) { A b; return a.f(); }", "A::f") && !has("Out* o;", "+Out"));
    }

    #[test]
    fn only_certain_uses_count() {
        let macros = ["assert"].into();
        let used = |body: &str| surely_used(body, &macros).contains("x_");
        for body in [
            "assert(x_ < (2));",
            "assert (g(x_));",
            "#if 0\ng(x_);\n#endif",
            "g(\"x_\");",
            "#define USE x_",
            "g('x_');",
            "A::A() : x_(1) {}",
            "A::A(int x_) : x_(x_), y(x_) {}",
            "g(o.x_ + p->x_ + B::x_);",
            "g(x_); for (auto& x_ : list) {}",
            "g(x_); struct B { int w_, x_; };",
            "g(x_); int a_(1), x_(2);",
            "g(x_); for (int i = 0, x_ = 2;;) {}",
            "g(x_); int B::x_ = 0;",
            "g(x_); enum { x_ };",
            "g(x_); enum E { w_, x_ };",
            "g(x_); auto [x_] = p;",
            "g(x_); auto f = [x_ = v] {};",
            "g(x_); offsetof(A, x_);",
            "g(x_); assert(int a, x_);",
        ] {
            assert!(!used(body), "{body}");
        }
        for body in [
            "g(x_);",
            "assert(1); x_ = 2;",
            "#ifdef A\n#if B\n#endif\n#endif\ng(x_);",
            "g(\"(\"); g(x_);",
            "return this->x_;",
            "f(y_, x_);",
            "A::A(int v) : w_(f(v, 1)), x_{v} { g(w_, x_); }",
            "{ x_ = a[x_]; }",
        ] {
            assert!(used(body), "{body}");
        }
        assert!(!surely_used("g(size);", &macros).contains("size"));
    }
}
