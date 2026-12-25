//! Where a parameter or local variable hides a field of the same name.

use crate::text::is_word;

/// Whether a name stands where one is declared, as in `int x,`, `const T& x)` or `auto x = 1`.
pub fn is_declared(before: &str, after: &str) -> bool {
    const NOT_TYPES: &str = " return co_return co_yield co_await throw delete case else sizeof not and or goto new ";
    let ends = after.starts_with([',', ')', ';', '{', '[']) || (after.starts_with('=') && !after.starts_with("=="));
    if !(ends || (after.starts_with(':') && !after.starts_with("::"))) {
        return false;
    }
    let of_type = before.trim_end_matches(['&', '*', ' ']);
    if of_type.ends_with('>') {
        return template_name(of_type).is_some();
    }
    let word = of_type.rsplit(|c| !is_word(c)).next().unwrap_or_default();
    if word.is_empty() || word.starts_with(|c: char| c.is_ascii_digit()) || NOT_TYPES.contains(&format!(" {word} ")) {
        return false;
    }
    // `a * x` can be a product.
    let is_plain = !before.trim_end().ends_with(['&', '*']);
    is_plain || starts_declaration(&of_type[..of_type.len() - word.len()])
}

/// Whether a type can follow, as after `(` or `const`, but not after `=` or `return`.
fn starts_declaration(before: &str) -> bool {
    const BEFORE_TYPES: &str = " const volatile static constexpr struct class unsigned signed long typename mutable ";
    let mut before = before.trim_end();
    while let Some(outer) = before.strip_suffix("::") {
        before = outer.trim_end().trim_end_matches(is_word).trim_end();
    }
    let word = before.rsplit(|c| !is_word(c)).next().unwrap_or_default();
    before.is_empty() || before.ends_with(['(', ',', ';', '{', '}']) || BEFORE_TYPES.contains(&format!(" {word} "))
}

/// `A` in `A<int>`, but nothing for `a > b < c >`.
fn template_name(text: &str) -> Option<&str> {
    let mut depth = 0;
    for (at, c) in text.char_indices().rev() {
        match c {
            '>' => depth += 1,
            '<' => depth -= 1,
            ';' | '{' | '}' => return None,
            _ => {}
        }
        if depth == 0 {
            return Some(text[..at].trim_end()).filter(|t| t.ends_with(is_word));
        }
    }
    None
}

/// Blanks a name wherever something else of that name is meant.
pub fn without_hidden(text: &str, name: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut from, mut hidden_until) = (0, 0);
    for (at, _) in text.match_indices(name) {
        let (before, after) = (&text[..at], &text[at + name.len()..]);
        if before.ends_with(is_word) || after.starts_with(is_word) {
            continue;
        }
        let (before, after) = (before.trim_end(), after.trim_start());
        if is_declared(before, after) {
            hidden_until = hidden_until.max(at + scope(&text[at..]));
        }
        let of_object = before.ends_with('.') || before.ends_with("->");
        let is_set = (before.ends_with(',') || before.ends_with(':')) && after.starts_with(['(', '{']);
        if at < hidden_until && !of_object && !is_set {
            out += &text[from..at];
            out.push('0');
            from = at + name.len();
        }
    }
    out + &text[from..]
}

/// How far a declaration reaches: to the end of the function or loop it is a parameter of, or of the block around it.
fn scope(text: &str) -> usize {
    let (mut depth, mut is_parameter) = (0, false);
    for (at, c) in text.char_indices() {
        match c {
            '{' if is_parameter && depth == 0 && !sets_member(&text[..at]) => {
                let mut open = 0;
                let end = text[at..].char_indices().find(|(_, c)| {
                    open += i32::from(*c == '{') - i32::from(*c == '}');
                    open == 0
                });
                return end.map_or(text.len(), |(len, _)| at + len);
            }
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => is_parameter = true,
            '}' if depth == 0 => return at,
            ')' | ']' | '}' => depth -= 1,
            ';' if depth == 0 && is_parameter => return at,
            _ => {}
        }
    }
    text.len()
}

/// Whether a `{` after this text belongs to a constructor's list, as in `: a(1), b{`.
fn sets_member(before: &str) -> bool {
    let name = before.trim_end();
    let list = name.trim_end_matches(is_word);
    let list = list.trim_end();
    name.ends_with(is_word) && (list.ends_with(',') || (list.ends_with(':') && !list.ends_with("::")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blanks_only_what_means_something_else() {
        for (text, left) in [
            ("A(int x) : x(x), y{x} { g(x); } int f() { return x; }", 2),
            ("A(int x); int f() { return x; }", 1),
            ("int f() { auto g = [](int x) { return x + 1; }; return x; }", 1),
            ("int f() { { int x = 1; g(x); } return x; }", 1),
            ("int f(const V<int>& x) { return x + this->x + o.x; }", 2),
            ("int f() { for (auto x : list) { g(x); } return x; }", 1),
            ("int f() { return w * x; } int g() { if (a > x) return x; return 2 * x; }", 4),
            ("int f() { y = w * x; g(w & x); return x; }", 2),
        ] {
            let kept = without_hidden(text, "x");
            assert_eq!(kept.split(|c| !is_word(c)).filter(|w| *w == "x").count(), left, "{kept}");
        }
    }
}
