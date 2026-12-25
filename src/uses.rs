//! What the text of a source surely uses and defines, without parsing it.

use crate::declarations::classes;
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

/// Names of fields that are used beyond doubt. They must look like one, as `size` can be so much else.
pub fn surely_used<'a>(text: &'a str, macros: &HashSet<&str>) -> HashSet<&'a str> {
    let looks_like_field = |w: &str| w.ends_with('_') || w.starts_with('_') || w.starts_with("m_");
    let certain = certain(text, macros);
    let (mut used, mut declared) = (HashSet::new(), HashSet::new());
    for (before, word, after) in placed_words(&certain).filter(|(_, w, _)| looks_like_field(w)) {
        // Setting a field in a constructor's list is no use of it.
        let is_set = before.ends_with([',', ':']) && after.starts_with(['(', '{']);
        let of_other = before.ends_with(['.', ':']) || (before.ends_with("->") && !before.ends_with("this->"));
        if !is_set && !of_other {
            used.insert(word);
        }
    }
    for (before, word, after) in placed_words(text).filter(|(_, w, _)| looks_like_field(w)) {
        if may_be_declared(before, after) {
            declared.insert(word);
        }
    }
    placed_words(text).map(|(_, w, _)| w).filter(|w| used.contains(w) && !declared.contains(w)).collect()
}

/// Whether a name stands where one could be declared, as in `int x,` or `const T& x)`. Too often is fine.
fn may_be_declared(before: &str, after: &str) -> bool {
    const NOT_TYPES: &str = " return co_return co_yield co_await throw delete case else do sizeof not and or xor goto ";
    let last = before.rsplit(|c| !is_word(c)).next().unwrap_or_default();
    let ends = after.starts_with([',', ')', ';', '{', '[', '(', '=', ':', ']']) && !after.starts_with("==");
    let follows_type = before.ends_with(['&', '*']) || (before.ends_with('>') && !before.ends_with("->"));
    let follows_word = !last.is_empty() && !NOT_TYPES.contains(&format!(" {last} "));
    ends && (follows_type || follows_word)
}

/// What the text defines: members such as `A::f`, `+A` for a class `A`, and other functions by their name.
pub fn defined(text: &str) -> HashSet<String> {
    let mut found: HashSet<_> = classes(text).map(|(name, _)| format!("+{name}")).collect();
    for (before, word, after) in placed_words(text) {
        let scope = before.strip_suffix('~').map_or(before, str::trim_end).strip_suffix("::");
        if let Some(scope) = scope {
            found.insert(format!("{}::{word}", class_before(scope)));
        } else if (after.starts_with('(') || word == "operator")
            && before.ends_with(|c| is_word(c) || "&*>".contains(c))
        {
            found.insert(word.to_owned());
        }
    }
    found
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
        assert!(has("S& operator<<(S& s, A) {}", "operator") && !has("A& A::operator=(A) {}", "operator"));
        assert!(has("void swap(A& a, A& b) {}", "swap") && !has("{ std::swap(a, b); swap(a, b); }", "swap"));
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
        ] {
            assert!(!used(body), "{body}");
        }
        for body in [
            "g(x_);",
            "assert(1); x_ = 2;",
            "#ifdef A\n#if B\n#endif\n#endif\ng(x_);",
            "g(\"(\", x_);",
            "return this->x_;",
        ] {
            assert!(used(body), "{body}");
        }
        assert!(!surely_used("g(size);", &macros).contains("size"));
    }
}
