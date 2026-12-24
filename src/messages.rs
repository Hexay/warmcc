//! Joins the warnings saved with a preamble to those of the compile that used it, as one compile would print them.

use std::io::IsTerminal;

/// Whether to colour messages, for compiler flags that may say so themselves.
pub fn coloured(flags: &[String]) -> bool {
    let terminal = std::io::stderr().is_terminal() && std::env::var_os("TERM").is_some_and(|t| t != "dumb");
    let asked = flags.iter().rev().find_map(|f| match f.as_str() {
        "-fdiagnostics-color=auto" => Some(terminal),
        "-fcolor-diagnostics" | "-fdiagnostics-color" | "-fdiagnostics-color=always" => Some(true),
        "-fno-color-diagnostics" | "-fno-diagnostics-color" | "-fdiagnostics-color=never" => Some(false),
        _ => None,
    });
    asked.unwrap_or(terminal)
}

/// `saved` is always coloured.
pub fn join(saved: &[u8], fresh: &[u8], coloured: bool) -> Vec<u8> {
    let saved = if coloured { saved.to_vec() } else { without_colour(saved) };
    let ((saved, a), (fresh, b)) = (split_count(&saved), split_count(fresh));
    let (len, repeated) = about_the_command(saved);
    let (fresh, b) = fresh.strip_prefix(&saved[..len]).map_or((fresh, b), |rest| (rest, b.saturating_sub(repeated)));
    let mut out = [saved, fresh].concat();
    match a + b {
        0 => {}
        1 => out.extend(b"1 warning generated.\n"),
        n => out.extend(format!("{n} warnings generated.\n").bytes()),
    }
    out
}

/// Length and number of the first lines that warn about no file, such as `-Wpoison-system-directories`. Every compile
/// with the same flags prints them.
fn about_the_command(text: &[u8]) -> (usize, u32) {
    let lines = text.split_inclusive(|b| *b == b'\n').take_while(|l| without_colour(l).starts_with(b"warning: "));
    lines.fold((0, 0), |(len, n), line| (len + line.len(), n + 1))
}

/// Clang says that the first line of `source` includes the preamble. Drops that line wherever the next one is about
/// `source` too.
pub fn without_preamble(text: &[u8], source: &str) -> Vec<u8> {
    const FROM: &str = "In file included from ";
    let lines: Vec<_> = text.split_inclusive(|b| *b == b'\n').collect();
    let extra = format!("{FROM}{source}:1:");
    let names_source = |line: &[u8]| {
        let line = without_colour(line);
        line.strip_prefix(FROM.as_bytes()).unwrap_or(&line).starts_with(format!("{source}:").as_bytes())
    };
    let mut out = Vec::with_capacity(text.len());
    for (i, line) in lines.iter().enumerate() {
        let codes = line.windows(FROM.len()).position(|w| w == FROM.as_bytes()).unwrap_or(0);
        let is_extra = without_colour(line).trim_ascii_end() == extra.as_bytes();
        let keep = if is_extra && lines.get(i + 1).is_some_and(|l| names_source(l)) { codes } else { line.len() };
        out.extend(&line[..keep]);
    }
    out
}

/// Separates clang's closing "2 warnings generated."
fn split_count(text: &[u8]) -> (&[u8], u32) {
    let body = text.strip_suffix(b"\n").unwrap_or(text);
    let mut start = body.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    // Clang resets the colour first.
    while body[start..].starts_with(b"\x1b[") {
        start += body[start..].iter().position(|b| *b == b'm').map_or(body.len() - start, |i| i + 1);
    }
    let count = std::str::from_utf8(&body[start..]).ok().and_then(|line| {
        let number = line.strip_suffix(" warnings generated.").or(line.strip_suffix(" warning generated."))?;
        number.parse().ok()
    });
    count.map_or((text, 0), |n| (&text[..start], n))
}

fn without_colour(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.windows(2).position(|w| w == b"\x1b[") {
        out.extend(&rest[..start]);
        let end = rest[start..].iter().position(|b| *b == b'm').map_or(rest.len(), |i| start + i + 1);
        rest = &rest[end..];
    }
    out.extend(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_the_counts() {
        let saved = b"\x1b[1mh.h:1: \x1b[0;35mwarning: x\x1b[0m\n1 warning generated.\n";
        assert_eq!(join(saved, b"", false), b"h.h:1: warning: x\n1 warning generated.\n");
        assert_eq!(join(saved, b"y\n2 warnings generated.\n", false), b"h.h:1: warning: x\ny\n3 warnings generated.\n");
        assert_eq!(join(saved, b"", true), saved);
        let twice = join(b"a\n\x1b[0m1 warning generated.\n", b"b\n\x1b[0m1 warning generated.\n", true);
        assert_eq!(twice, b"a\n\x1b[0mb\n\x1b[0m2 warnings generated.\n");
        assert_eq!(join(b"", b"note\n", false), b"note\n");
    }

    #[test]
    fn hides_the_preamble() {
        let from = |s: &str| format!("In file included from {s}:\n");
        let text = [from("a.cc:1"), from("a.cc:5"), "h.h:1: x\n".into(), from("a.cc:1"), "h.h:2: y\n".into()].concat();
        let want = [from("a.cc:5"), "h.h:1: x\n".into(), from("a.cc:1"), "h.h:2: y\n".into()].concat();
        assert_eq!(without_preamble(text.as_bytes(), "a.cc"), want.as_bytes());
        let coloured = format!("\x1b[0m{}{}", from("a.cc:1"), "\x1b[1ma.cc:3:1: \x1b[0mz\n");
        assert_eq!(without_preamble(coloured.as_bytes(), "a.cc"), b"\x1b[0m\x1b[1ma.cc:3:1: \x1b[0mz\n");
    }

    #[test]
    fn shows_warnings_about_the_command_once() {
        let (command, count) = ("warning: bad directory\n", "1 warning generated.\n");
        let fresh = format!("{command}a.cc:1: x\n2 warnings generated.\n");
        assert_eq!(join(format!("{command}{count}").as_bytes(), fresh.as_bytes(), false), fresh.as_bytes());
        let saved = format!("{command}h.h:1: y\n2 warnings generated.\n");
        assert_eq!(join(saved.as_bytes(), format!("{command}{count}").as_bytes(), false), saved.as_bytes());
    }

    #[test]
    fn follows_the_last_colour_flag() {
        let flags = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert!(coloured(&flags("-fno-color-diagnostics -g -fdiagnostics-color=always")));
        assert!(!coloured(&flags("-fcolor-diagnostics -fno-color-diagnostics")));
    }
}
