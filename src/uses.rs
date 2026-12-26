//! Which fields the text of a source surely uses, without parsing it.

use crate::declarations::{closing, words};
use crate::questions::{Macro, directive};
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
pub fn placed_words(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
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
pub fn surely_used<'a>(text: &'a str, macros: &HashSet<&str>, gluing: &HashSet<&str>) -> HashSet<&'a str> {
    // Another way to write `#`.
    if text.contains("%:") {
        return HashSet::new();
    }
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
    // Macros can put names together: `FIELD(size)` for `int size_`.
    let mut passed = passed_to_macros(text, gluing);
    if text.contains("##") {
        passed.extend(text.lines().filter_map(Macro::read).flat_map(|m| words(m.body)));
    }
    used.retain(|name| !passed.iter().any(|w| w != name && (name.starts_with(w) || name.ends_with(w))));
    let mut declared = HashSet::new();
    for (before, word, after) in placed_words(text).filter(|(_, w, _)| used.contains(w)) {
        if !declared.contains(word) && may_be_declared(before, after, macros) {
            declared.insert(word);
        }
    }
    placed_words(text).map(|(_, w, _)| w).filter(|w| used.contains(w) && !declared.contains(w)).collect()
}

pub fn passed_to_macros<'a>(text: &'a str, macros: &HashSet<&str>) -> HashSet<&'a str> {
    let calls = placed_words(text).filter(|(_, w, after)| macros.contains(w) && after.starts_with('('));
    calls.flat_map(|(_, _, after)| words(&after[..closing(after, '(', ')').unwrap_or(after.len())])).collect()
}

/// Whether a name may be declared here, as in `int x,` or `const T& x)`. True for all but well-known places of a use.
fn may_be_declared(before: &str, after: &str, macros: &HashSet<&str>) -> bool {
    // As in `int (x)(2);`.
    let after_bracket = after.strip_prefix(')').map(str::trim_start).unwrap_or_default();
    if before.ends_with('(') && after_bracket.starts_with(['(', '{', '[', '=']) && !after_bracket.starts_with("==") {
        let outer = last_word(before[..before.len() - 1].trim_end());
        if !outer.is_empty() && !is_statement(outer) {
            return true;
        }
    }
    let last = last_word(before);
    if !last.is_empty() {
        return !is_no_type(last);
    }
    let outer = || before[..before.len() - 1].trim_end();
    match before.chars().next_back() {
        None => false,
        Some('=' | '+' | '-' | '/' | '%' | '!' | '<' | '|' | '^' | '~') => false,
        Some('>') => !before.ends_with("->"),
        // It could be a label.
        Some('?' | ';' | '}') => after.starts_with(':'),
        Some(':') => before.ends_with("::") || after.starts_with(':'),
        Some('(') => is_statement(last_word(outer())) && after.starts_with(':') || macros.contains(last_word(outer())),
        Some(',') => !is_in_constructor_list(before) && !is_argument(before, macros),
        Some('{') => {
            after.starts_with(':')
                || words(outer().rsplit([';', '{', '}']).next().unwrap_or_default()).any(|w| w == "enum")
        }
        // Only an index is a use, but not a capture or a structured binding.
        Some('[') => {
            let array = last_word(outer());
            !after.starts_with(']')
                || !(outer().ends_with([']', ')']) || !array.is_empty() && array != "auto" && !is_no_type(array))
        }
        _ => true,
    }
}

fn is_statement(word: &str) -> bool {
    matches!(word, "" | "for" | "if" | "while" | "switch")
}

/// Whether a name follows a type, perhaps with a scope between them, as in `const int n::A<B>::x`.
pub fn follows_type(before: &str) -> bool {
    let mut before = before;
    while let Some(scope) = before.strip_suffix("::") {
        let is_global = scope.ends_with(char::is_whitespace);
        before = scope.trim_end();
        if is_global {
            break;
        }
        if before.ends_with('>') {
            let mut depth = 0;
            let start = before.char_indices().rev().take(1000).find(|(_, c)| {
                depth += i32::from(*c == '>') - i32::from(*c == '<');
                depth == 0
            });
            before = start.map_or("", |(at, _)| before[..at].trim_end());
        }
        before = before.trim_end_matches(is_word).trim_end();
    }
    before.ends_with(['&', '*', '>']) && !before.ends_with("->")
        || (before.ends_with(is_word) && !is_no_type(last_word(before)))
}

pub fn last_word(text: &str) -> &str {
    text.rsplit(|c| !is_word(c)).next().unwrap_or_default()
}

/// The text before the bracket that is still open at the end, and that bracket. `None` if a string is in the way.
fn open_bracket(text: &str) -> Option<(&str, char)> {
    // Far enough for real code, and long tables take no time.
    const FAR: usize = 4000;
    let mut depth = 0;
    for (at, c) in text.char_indices().rev().take(FAR) {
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
    !is_statement(callee) && !callee.contains("offsetof") && !macros.contains(callee)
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

fn is_no_type(word: &str) -> bool {
    const WORDS: &str = " return co_return co_yield co_await throw delete case else do sizeof not and or xor ";
    WORDS.contains(&format!(" {word} "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_certain_uses_count() {
        let macros = ["assert", "assert2"].into();
        let used = |body: &str| surely_used(body, &macros, &HashSet::from(["assert2"])).contains("x_");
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
            "g(x_); assert2(x_);",
            "g(x_); assert2(x);",
            "g(x_); int (x_)(2);",
            "g(x_); template <int x_> struct B;",
            "g(x_); template <class... T> void f(T... x_) {}",
            "g(x_); decltype(v.size()) x_ = 0;",
            "g(x_); int x_ __attribute__((unused)) = 0;",
            "g(x_); goto x_; x_: g(1);",
            "g(x_); asm(\"nop\" : [x_] \"=r\"(y));",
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
        assert!(!surely_used("g(size);", &macros, &HashSet::new()).contains("size"));
    }
}
