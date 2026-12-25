//! Header text in a form that is easy to search. Good enough to find directives, not to compile.

/// Whether `c` can be part of a C++ name.
pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The name that `text` starts with, or an empty one.
pub fn first_word(text: &str) -> &str {
    &text[..text.find(|c| !is_word(c)).unwrap_or(text.len())]
}

/// Continued lines joined, and every run of blanks made one space.
pub fn normalised(raw: &[u8]) -> String {
    let raw = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.as_ref();
    while let Some(at) = rest.find('\\') {
        // Clang allows blanks between the backslash and the newline.
        let after = rest[at + 1..].trim_start_matches([' ', '\t', '\r', '\x0b', '\x0c']);
        match after.strip_prefix('\n') {
            Some(_) => out += &rest[..at],
            None => out += &rest[..=at],
        }
        rest = after.strip_prefix('\n').unwrap_or(&rest[at + 1..]);
    }
    out += rest;
    let mut last = ' ';
    out.retain(|c| {
        let blank = |c: char| c != '\n' && c.is_ascii_whitespace() || c == '\x0b';
        let keep = !(blank(c) && blank(last));
        last = c;
        keep
    });
    out.replace(['\t', '\r', '\x0b', '\x0c'], " ")
}

/// `normalised` text with each comment made one space.
pub fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['/', '"', '\n']) {
        let (before, from) = rest.split_at(at);
        out += before;
        if let Some(comment) = from.strip_prefix("/*") {
            out.push(' ');
            rest = comment.split_once("*/").map_or("", |(_, after)| after);
        } else if from.starts_with("//") {
            rest = &from[from.find('\n').unwrap_or(from.len())..];
        } else if from.starts_with('"') && !(out.ends_with('\'') && from[1..].starts_with('\'')) {
            let end = string_end(from);
            out += &from[..end];
            rest = &from[end..];
        } else {
            out += &from[..1];
            rest = &from[1..];
        }
    }
    out + rest
}

/// Where the string literal that `text` starts with ends. One that does not end on its line is only a quote mark.
fn string_end(text: &str) -> usize {
    let mut escaped = false;
    for (i, b) in text.bytes().enumerate().skip(1) {
        match b {
            b'\n' => return 1,
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return i + 1,
            _ => {}
        }
    }
    1
}

/// Length of a literal, with its quotes.
pub fn quoted(text: &str, quote: char) -> usize {
    let mut escaped = false;
    let end = text.char_indices().skip(1).find(|(_, c)| {
        let ends = !escaped && (*c == quote || *c == '\n');
        escaped = !escaped && *c == '\\';
        ends
    });
    end.map_or(text.len(), |(at, c)| at + c.len_utf8())
}

/// Length of `"x( ... )x"`.
pub fn raw_string(text: &str) -> usize {
    let Some((mark, _)) = text[1..].split_once('(') else { return 1 };
    let end = format!("){mark}\"");
    text.find(&end).map_or(text.len(), |at| at + end.len())
}

/// `0xFF'FF` or `1.5e3f`.
pub fn number(text: &str) -> &str {
    let bytes = text.as_bytes();
    let part = |i: usize| bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'));
    let len = (0..bytes.len()).find(|&i| !part(i) && !(bytes[i] == b'\'' && part(i + 1))).unwrap_or(bytes.len());
    &text[..len]
}

/// Text with every string and character replaced by an empty string, and without directives.
pub fn without_literals(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut last = "";
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let word = if c.is_ascii_digit() { number(rest) } else { first_word(rest) };
        let len = match c {
            _ if !word.is_empty() => word.len(),
            '#' if out.trim_end_matches(' ').is_empty() || out.trim_end_matches(' ').ends_with('\n') => {
                rest.find('\n').unwrap_or(rest.len())
            }
            '"' if last.ends_with('R') => raw_string(rest),
            '"' | '\'' => quoted(rest, c),
            _ => c.len_utf8(),
        };
        out += if !word.is_empty() || !matches!(c, '#' | '"' | '\'') { &rest[..len] } else { "\"\"" };
        last = word;
        at += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_lines_and_blanks() {
        assert_eq!(normalised(b"a \\ \n\t b\\\r\nc\n\x0b d\\e"), "a bc\n d\\e");
    }

    #[test]
    fn drops_comments_but_not_strings() {
        let text = "a/* \n */b \"/* no */\" '\"' // x \"\n\"unclosed\nc /";
        assert_eq!(without_comments(text), "a b \"/* no */\" '\"' \n\"unclosed\nc /");
    }
}
