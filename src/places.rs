//! Places in the source that clang writes into bitcode, for messages of the linker: where assembly is, and where a
//! function is called that has the attribute `error` or `warning`. After a precompiled header all have other numbers,
//! except those in the source file itself and outside of macros.

use crate::args::Compile;
use crate::pragmas::add_users;
use crate::questions::Macro;
use crate::text::is_word;
use crate::uses::{last_word, placed_words};
use std::collections::BTreeSet;
use std::path::Path;
use std::{fs, io};

const FILE: &str = "places";

pub fn are_written(compile: &Compile) -> bool {
    compile.shared.iter().any(|f| f.starts_with("-flto"))
}

pub fn are_in(text: &str) -> bool {
    has_assembly(text) || has_complaint(text)
}

/// Saves the macros in header texts that stand for something with a place.
pub fn save_macros(dir: &Path, headers: &[String]) -> io::Result<()> {
    let mut names: BTreeSet<_> = headers.iter().flat_map(|h| macros_with_one(h)).collect();
    add_users(headers, &mut names);
    fs::write(dir.join(FILE), names.into_iter().collect::<Vec<_>>().join("\n"))
}

/// Checks the text after the preamble: the source's `own`, and `all` with the headers that follow it.
pub fn check(compile: &Compile, dir: &Path, own: &str, all: &str) -> Result<(), &'static str> {
    if !are_written(compile) {
        return Ok(());
    }
    let macros = fs::read_to_string(dir.join(FILE)).map_err(|_| "cache cleared")?;
    let macros: BTreeSet<_> = macros.lines().collect();
    let later = all.strip_prefix(own).unwrap_or(all);
    let differ = are_in(later)
        || has_complaint(own)
        || macros_with_one(all).next().is_some()
        || all.split(|c| !is_word(c)).any(|w| macros.contains(w));
    if differ { Err("assembly would have another place") } else { Ok(()) }
}

fn macros_with_one(text: &str) -> impl Iterator<Item = String> {
    text.lines().filter_map(Macro::read).filter(|m| are_in(m.body)).map(|m| m.name.to_owned())
}

/// Whether a function gets the attribute `error` or `warning`.
fn has_complaint(text: &str) -> bool {
    let words = placed_words(text)
        .filter(|(_, w, after)| matches!(w.trim_matches('_'), "error" | "warning") && after.starts_with('('));
    words.into_iter().any(|(before, ..)| {
        let start = before.rfind([';', '{', '}']).map_or(0, |i| i + 1);
        before.ends_with("::") && matches!(last_word(before.trim_end_matches(':')).trim_matches('_'), "gnu")
            || before[start..].contains("__attribute")
    })
}

/// Whether a function contains assembly.
fn has_assembly(preprocessed: &str) -> bool {
    let text: String = preprocessed.lines().filter(|l| !l.starts_with("# ")).flat_map(|l| [l, "\n"]).collect();
    placed_words(&text).filter(|(_, word, _)| matches!(*word, "asm" | "__asm" | "__asm__")).any(|(before, _, after)| {
        // After a declaration it gives the symbol: `int f() asm("g");`.
        let declares = before.ends_with(is_word) && !matches!(last_word(before), "else" | "do");
        let follows_condition = || {
            let mut depth = 0;
            let open = before.char_indices().rev().take(4000).find(|(_, c)| {
                depth += i32::from(*c == ')') - i32::from(*c == '(');
                depth == 0
            });
            open.is_none_or(|(at, _)| {
                matches!(last_word(before[..at].trim_end()), "if" | "while" | "for" | "switch" | "constexpr")
            })
        };
        !after.starts_with('(') || !(declares || (before.ends_with(')') && !follows_condition()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_assembly_from_symbols() {
        for text in [
            "void f() { asm(\"nop\"); }",
            "if (b) asm(\"nop\");",
            "do asm goto(\"\"); while (0);",
            "{ __asm__ __volatile__(\"\"); }",
            "x: asm(\"nop\");",
        ] {
            assert!(has_assembly(text), "{text}");
        }
        for text in [
            "int f(int) asm(\"g\");",
            "int f()\n# 3 \"a.h\"\n __asm__(\"\" \"g\");",
            "extern int x __asm(\"y\");",
            "int f() noexcept (true) asm(\"g\");",
        ] {
            assert!(!has_assembly(text), "{text}");
        }
    }

    #[test]
    fn tells_attributes_from_calls() {
        for text in [
            "void f() __attribute__((warning(\"no\")));",
            "int g(); [[gnu::error(\"no\")]] void f();",
            "void f() __attribute__((cold, __error__(\"no\")));",
        ] {
            assert!(has_complaint(text), "{text}");
        }
        for text in ["void f() { log.error(\"x\"); }", "int g() __attribute__((cold)); int k() { return error(1); }"] {
            assert!(!has_complaint(text), "{text}");
        }
    }

    #[test]
    fn finds_macros() {
        let names = |text: &str| macros_with_one(text).collect::<Vec<_>>();
        assert_eq!(names("# define P(x) asm(\"nop\")\n#define R(n, p) n p __asm__ (\"x\")\n#define Q 1\n"), ["P"]);
    }
}
