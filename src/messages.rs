//! Joins the warnings saved with a preamble to those of the compile that used it, as one compile would print them.

use std::io::IsTerminal;

/// Whether to colour messages, for compiler flags that may say so themselves. `None` in a terminal that is not known to
/// have colours: some builds of Clang 23 use them all the same.
pub fn coloured(flags: &[String]) -> Option<bool> {
    let unwanted = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let is_known = std::env::var_os("TERM").is_some_and(|t| t != "dumb");
    let terminal = if unwanted || !std::io::stderr().is_terminal() { Some(false) } else { is_known.then_some(true) };
    let asked = flags.iter().rev().find_map(|f| match f.as_str() {
        "-fdiagnostics-color=auto" => Some(terminal),
        "-fcolor-diagnostics" | "-fdiagnostics-color" | "-fdiagnostics-color=always" => Some(Some(true)),
        "-fno-color-diagnostics" | "-fno-diagnostics-color" | "-fdiagnostics-color=never" => Some(Some(false)),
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
    // The driver speaks before the compiler does.
    let (driver, fresh) = fresh.split_at(about_unused_arguments(fresh));
    let mut out = [driver, saved, fresh].concat();
    match a + b {
        0 => {}
        1 => out.extend(b"1 warning generated.\n"),
        n => out.extend(format!("{n} warnings generated.\n").bytes()),
    }
    out
}

/// Length of the first lines that come from clang's driver, as in `clang++: warning: -lm: 'linker' input unused`.
fn about_unused_arguments(text: &[u8]) -> usize {
    let from_driver = |l: &&[u8]| {
        let line = String::from_utf8_lossy(&without_colour(l)).into_owned();
        line.split_once(": warning: ").is_some_and(|(program, _)| !program.contains(':'))
    };
    text.split_inclusive(|b| *b == b'\n').take_while(from_driver).map(<[u8]>::len).sum()
}

/// How wide clang would make its messages, if it limits that at all.
pub fn columns(flags: &[String]) -> Option<usize> {
    let asked = flags.iter().rev().find_map(|f| f.strip_prefix("-fmessage-length="));
    let width = match asked {
        Some(n) => n.parse().ok(),
        None if std::io::stderr().is_terminal() => {
            let set = std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()).filter(|c| *c > 0);
            set.or_else(terminal_width)
        }
        None => None,
    };
    width.filter(|w| *w > 0)
}

fn terminal_width() -> Option<usize> {
    unsafe extern "C" {
        fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
    }
    const GET_SIZE: std::ffi::c_ulong = if cfg!(target_os = "macos") { 0x4008_7468 } else { 0x5413 };
    let mut size = [0u16; 4];
    // SAFETY: this request fills in four 16-bit numbers: rows, columns and two that are unused.
    (unsafe { ioctl(2, GET_SIZE, size.as_mut_ptr()) } == 0).then_some(size[1].into())
}

/// Whether a line comes close enough to the last column that clang might break or shorten it. Clang 21 counts colour
/// codes too.
pub fn reach(text: &[u8], columns: usize) -> bool {
    text.split(|b| *b == b'\n').any(|l| l.len() + 10 > columns)
}

/// Clang gives these at the end of a file, whether they are about a header or the source.
const LATE: &[&str] =
    &["-Wunused-local-typedef", "-Wundefined-inline", "-Wundefined-internal", "-Wundefined-func-template"];

/// Clang gives these while it still reads the preamble, before most warnings about headers.
const EARLY: &[&str] = &["-W#pragma-messages", "-W#warnings"];

/// Whether the messages would not read as in a normal compile. Besides their order, clang names the files that include
/// a header only if the message before was not about the same one, and counts lines that `##` makes from the start.
pub fn differ(saved: &[u8], fresh: &[u8]) -> bool {
    let [saved, fresh] = [saved, &fresh[about_unused_arguments(fresh)..]].map(without_colour);
    let [saved, fresh] = [&saved, &fresh].map(|t| String::from_utf8_lossy(t));
    let count = |text: &str, tags: &[&str]| tags.iter().map(|t| text.matches(t).count()).sum::<usize>();
    let after_others = !saved.is_empty() && (count(&fresh, EARLY) > 0 || fresh.contains("In file included from "));
    let late = count(&fresh, LATE) > 1 || (!fresh.is_empty() && count(&saved, LATE) > 0);
    after_others || late || fresh.contains("<scratch space>")
}

/// Whether the first message is about text up to `end`, the first word after the preamble. Clang reads that far before
/// it is done with the last function of the headers, and warns about it first.
pub fn begin_early(saved: &[u8], fresh: &[u8], source: &str, end: (usize, usize)) -> bool {
    let [saved, fresh] = [saved, &fresh[about_unused_arguments(fresh)..]].map(|t| &t[about_the_command(t).0..]);
    if split_count(saved).0.is_empty() {
        return false;
    }
    let fresh = without_colour(split_count(fresh).0);
    let text = String::from_utf8_lossy(&fresh);
    let Some(place) = text.strip_prefix(source) else { return !text.is_empty() };
    let place = place.split(": ").next().unwrap_or(place);
    let mut numbers = place.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok());
    (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)) <= end
}

/// Whether there is a message that a precompiled header can change. In a line such as `fix-it:"a.h":{1:2-1:3}:"b"` it
/// makes the name of a header absolute. And it forgets `#pragma push_macro`, after which a macro may be defined again.
pub fn can_be_wrong(fresh: &[u8], source: &str) -> bool {
    let text = without_colour(fresh);
    let text = String::from_utf8_lossy(&text);
    let mut fixes = text.lines().filter_map(|l| l.strip_prefix("fix-it:\""));
    text.contains("' macro redefined") || fixes.any(|l| !l.starts_with(&format!("{source}\":")))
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
    fn the_driver_speaks_first() {
        let fresh = b"clang++: warning: -lm: unused\na.cc:1:1: warning: x\n1 warning generated.\n";
        let want = b"clang++: warning: -lm: unused\nh.h:1:1: warning: y\na.cc:1:1: warning: x\n2 warnings generated.\n";
        assert_eq!(join(b"h.h:1:1: warning: y\n1 warning generated.\n", fresh, false), want);
    }

    #[test]
    fn knows_which_fixes_are_for_headers() {
        assert!(can_be_wrong(b"a.cc:1:1: x\nfix-it:\"/b/h.h\":{3:1-3:2}:\"s\"\n", "a.cc"));
        assert!(!can_be_wrong(b"a.cc:1:1: x\nfix-it:\"a.cc\":{3:1-3:2}:\"s\"\n", "a.cc"));
    }

    #[test]
    fn knows_which_messages_come_early() {
        let early = |text: &str| begin_early(b"h.h:1:1: warning: y", text.as_bytes(), "a.cc", (6, 26));
        for text in ["a.cc:6:18: warning: x", "a.cc:6: warning: x", "a.cc:5:40: warning: x"] {
            assert!(early(text), "{text}");
        }
        assert!(!early("a.cc:6:28: warning: x") && !early("a.cc:7: warning: x") && !early(""));
        assert!(!begin_early(b"", b"a.cc:6:18: warning: x", "a.cc", (6, 26)));
        let command = "warning: unsafe directory\n";
        assert!(!early(command) && !early(&format!("{command}a.cc:7:1: warning: x")));
        assert!(early(&format!("{command}a.cc:6:1: warning: x")));
        let alone = format!("{command}1 warning generated.\n");
        assert!(!begin_early(alone.as_bytes(), b"a.cc:6:18: warning: x", "a.cc", (6, 26)));
        assert!(early("\x1b[1ma.cc:6:18: \x1b[0mwarning: x"));
    }

    #[test]
    fn follows_the_last_colour_flag() {
        let flags = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(coloured(&flags("-fno-color-diagnostics -g -fdiagnostics-color=always")), Some(true));
        assert_eq!(coloured(&flags("-fcolor-diagnostics -fno-color-diagnostics")), Some(false));
    }
}
