//! Finds the leading block of preprocessor directives that can be precompiled on its own.

pub const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

/// Lengths in bytes of the directive-only prefixes that contain an `#include`, end at a line start and leave no
/// conditional open: one per `#include` or `#endif`, shortest first. Empty if there is nothing worth precompiling.
pub fn scan(src: &[u8]) -> Vec<usize> {
    let start = if src.starts_with(BYTE_ORDER_MARK) { BYTE_ORDER_MARK.len() } else { 0 };
    let (mut pos, mut depth, mut included, mut cuts) = (start, 0usize, false, Vec::new());
    while let Some(start) = skip_blank(src, pos) {
        let blank_from = pos;
        pos = start;
        if src.get(pos) != Some(&b'#') {
            break;
        }
        let end = directive_end(src, pos);
        let line = &src[pos..end];
        // A trigraph for a backslash may or may not continue the line, depending on the flags.
        if src[blank_from..end].windows(3).any(|w| w == b"??/") {
            break;
        }
        let name = directive_name(line);
        match name {
            b"include" => included = true,
            b"if" | b"ifdef" | b"ifndef" => depth += 1,
            b"endif" => {
                let Some(d) = depth.checked_sub(1) else { break };
                depth = d;
            }
            b"define" | b"undef" | b"else" | b"elif" | b"elifdef" | b"elifndef" | b"error" | b"warning" => {}
            // #pragma state (push/pop, pack) does not survive the split; #line would shift locations.
            _ => break,
        }
        if line.windows(2).any(|w| w == b"R\"") || src.get(end - 1) != Some(&b'\n') {
            break;
        }
        pos = end;
        if depth == 0 && included {
            if !matches!(name, b"include" | b"endif") {
                cuts.pop();
            }
            cuts.push(pos);
        }
    }
    cuts
}

/// True if the text may define a macro. Also counts comments that say so.
pub fn defines_macros(text: &[u8]) -> bool {
    text.windows(7).any(|w| w.starts_with(b"define") && w[6] != b'd')
}

/// Line and column where the first word of code after `len` ends. The last line there is if `#if` may skip code.
pub fn first_word_end(src: &[u8], len: usize) -> (usize, usize) {
    let mut pos = len;
    while let Some(at) = skip_blank(src, pos).filter(|at| *at < src.len()) {
        pos = at;
        if src[at] != b'#' {
            pos += src[at..].iter().take_while(|c| !c.is_ascii_whitespace()).count();
            let start = src[..pos].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            return (src[..start].iter().filter(|b| **b == b'\n').count() + 1, pos - start);
        }
        if directive_name(&src[at..]).starts_with(b"if") {
            break;
        }
        pos = line_end(src, at);
    }
    (usize::MAX, 0)
}

fn directive_name(line: &[u8]) -> &[u8] {
    let rest = line[1..].trim_ascii_start();
    let len = rest.iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
    &rest[..len]
}

/// Skips whitespace and comments. `None` on an unterminated block comment.
fn skip_blank(src: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        match src.get(pos..)? {
            [b'/', b'/', ..] => pos = line_end(src, pos),
            [b'/', b'*', ..] => pos = block_comment_end(src, pos)?,
            [c, ..] if c.is_ascii_whitespace() => pos += 1,
            _ => return Some(pos),
        }
    }
}

fn block_comment_end(src: &[u8], pos: usize) -> Option<usize> {
    let body = src.get(pos + 2..)?;
    body.windows(2).position(|w| w == b"*/").map(|i| pos + 2 + i + 2)
}

/// Position just past the newline that ends the logical line, honouring backslash continuations.
fn line_end(src: &[u8], mut pos: usize) -> usize {
    while pos < src.len() {
        if src[pos] == b'\n' && !continued(src, pos) {
            return pos + 1;
        }
        pos += 1;
    }
    pos
}

fn continued(src: &[u8], newline: usize) -> bool {
    // Clang allows blanks between the backslash and the newline.
    src[..newline].trim_ascii_end().last() == Some(&b'\\')
}

fn directive_end(src: &[u8], mut pos: usize) -> usize {
    let mut quote = None;
    while pos < src.len() {
        match (src[pos], quote) {
            (b'\n', _) if !continued(src, pos) => return pos + 1,
            (b'\\', Some(_)) => pos += 1,
            (c, Some(q)) if c == q => quote = None,
            (c @ (b'"' | b'\''), None) => quote = Some(c),
            (b'/', None) if src.get(pos + 1) == Some(&b'/') => return line_end(src, pos),
            (b'/', None) if src.get(pos + 1) == Some(&b'*') => match block_comment_end(src, pos) {
                Some(end) => {
                    pos = end;
                    continue;
                }
                None => return src.len(),
            },
            _ => {}
        }
        pos += 1;
    }
    src.len()
}

#[cfg(test)]
mod tests {
    use super::{first_word_end, scan};

    fn kept(src: &str) -> Option<&str> {
        scan(src.as_bytes()).last().map(|&n| &src[..n])
    }

    #[test]
    fn stops_at_code_and_ignores_trailing_comments() {
        assert_eq!(kept("// hi\n#include <a>\n/* x */\nint x;\n"), Some("// hi\n#include <a>\n"));
    }

    #[test]
    fn never_leaves_a_conditional_open() {
        assert_eq!(kept("#include <a>\n#ifdef X\n#include <b>\nint x;\n#endif\n"), Some("#include <a>\n"));
        assert_eq!(kept("#ifdef X\n#include <b>\n#endif\nint x;"), Some("#ifdef X\n#include <b>\n#endif\n"));
        assert_eq!(kept("#ifdef X\n#include <b>\nint x;\n#endif\n"), None);
    }

    #[test]
    fn offers_a_cut_after_every_include() {
        let src = "#include <a>\n#define X\n#ifdef Y\n#include <b>\n#endif\n#include <c>\n";
        let kept: Vec<_> = scan(src.as_bytes()).into_iter().map(|n| src[..n].lines().last().unwrap()).collect();
        assert_eq!(kept, ["#define X", "#endif", "#include <c>"]);
    }

    #[test]
    fn stops_at_pragmas_and_line_directives() {
        assert_eq!(kept("#include <a>\n#pragma pack(push, 1)\n#include <b>\n"), Some("#include <a>\n"));
        assert_eq!(kept("#line 5\n#include <a>\n"), None);
    }

    #[test]
    fn finds_the_first_word() {
        assert_eq!(first_word_end(b"#include <a>\n// c\n#define B \\\n 1\n/* d */ int e;", 13), (5, 11));
        assert_eq!(first_word_end(b"#include <a>\n#ifdef C\nint e;\n#endif", 13), (usize::MAX, 0));
        assert_eq!(first_word_end(b"#include <a>\n", 13), (usize::MAX, 0));
    }

    #[test]
    fn follows_continuations_and_comments_inside_directives() {
        let src = "#define A(x) \\\n  x\n#include <a> /* one\n two */\nint y;";
        assert_eq!(kept(src), Some("#define A(x) \\\n  x\n#include <a> /* one\n two */\n"));
        assert_eq!(kept("#include <a> // c \\\nstill comment\nint y;"), Some("#include <a> // c \\\nstill comment\n"));
    }

    #[test]
    fn survives_apostrophes_and_odd_input() {
        assert_eq!(
            kept("#include <a>\n#ifdef X\n#error don't\n#endif\nint x;"),
            Some("#include <a>\n#ifdef X\n#error don't\n#endif\n")
        );
        for s in ["", "#", "#include <a>", "/*", "#endif\n", "int x;", "#define X R\"(\n"] {
            assert_eq!(kept(s), None, "{s:?}");
        }
    }
}
