//! Pragmas whose effect reaches past the headers but is lost, or changed, by a precompiled header.

use crate::questions::Macro;
use crate::text::{first_word, is_word};
use crate::uses::{last_word, placed_words};
use std::collections::{BTreeMap, BTreeSet};

/// Harmless, or saved by clang in the precompiled header.
const SAFE: &[&str] = &[
    "GCC diagnostic",
    "GCC system_header",
    "GCC unroll",
    "GCC ivdep",
    "GCC visibility",
    "GCC warning",
    "GCC poison",
    "clang diagnostic",
    "clang system_header",
    "clang loop",
    "clang fp",
    "clang attribute",
    "clang assume_nonnull",
    "clang arc_cf_code_audited",
    // Clang 24 prints this for `#define __GLIBCXX__`; see `sets_state` for a real one.
    "clang __set_pp_state",
    "STDC",
    "pack",
    "unroll",
    "nounroll",
    "message",
    "mark",
    "region",
    "endregion",
    "once",
];

const SCOPED: &[(&str, &str)] = &[("push", "pop"), ("begin", "end")];

/// The first pragma in preprocessed text that rules out a precompiled header.
pub fn unsafe_one(preprocessed: &str) -> Option<String> {
    let mut open: BTreeMap<String, i32> = BTreeMap::new();
    for line in preprocessed.lines().filter_map(|l| l.trim_start().strip_prefix("#pragma ")) {
        let words = line.replace(['(', ')', ','], " ");
        let words: Vec<_> = words.split_whitespace().collect();
        let safe = SAFE.iter().find(|s| words.starts_with(&s.split(' ').collect::<Vec<_>>()));
        let Some(kind) = safe.filter(|_| !words.contains(&"eval_method")) else { return Some(line.to_owned()) };
        // `GCC diagnostic` and `clang diagnostic` share one stack.
        let stack = kind.rsplit(' ').next().unwrap_or(kind);
        for (enter, leave) in SCOPED {
            let argument = words.get(kind.split(' ').count());
            let step = i32::from(argument == Some(enter)) - i32::from(argument == Some(leave));
            let depth = open.entry(stack.to_owned()).or_default();
            *depth += step;
            if *depth < 0 {
                return Some(line.to_owned());
            }
        }
    }
    open.into_iter().find(|(_, depth)| *depth != 0).map(|(stack, _)| format!("{stack} left open"))
}

/// Warnings that a precompiled header loses in part.
const PARTLY_LOST: [&str; 2] = ["\"-Wunused-macros", "\"-Weverything"];

/// True if a header does something that a precompiled header forgets: writes the pragma that clang otherwise only
/// prints, removes a macro that is built in, or turns on a warning about the macros of the source.
pub fn sets_state(header: &str) -> bool {
    header.contains("__set_pp_state")
        || header.lines().any(|line| {
            let turns_on = line.contains("diagnostic warning") || line.contains("diagnostic error");
            let undefined = line.trim_start().strip_prefix('#').and_then(|l| l.trim_start().strip_prefix("undef "));
            (turns_on && PARTLY_LOST.iter().any(|w| line.contains(w))) || undefined.is_some_and(is_built_in)
        })
}

/// Whether there is an `operator new(std::type_identity<T>, ...)`, which clang forgets.
pub fn allocates_by_type(preprocessed: &str) -> bool {
    preprocessed.split("operator").skip(1).any(|after| {
        let declared = &after[..after.find([';', '{']).unwrap_or(after.len())];
        matches!(first_word(declared.trim_start()), "new" | "delete") && declared.contains("type_identity")
    })
}

/// Whether a function contains assembly. With `-flto` clang writes down where that is, which differs.
pub fn has_assembly(preprocessed: &str) -> bool {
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

/// Adds the macros that use one of `names`, directly or through each other.
pub fn add_users(headers: &[String], names: &mut BTreeSet<String>) {
    let macros: Vec<_> = headers.iter().flat_map(|h| h.lines()).filter_map(Macro::read).collect();
    let mut before = 0;
    while names.len() > before {
        before = names.len();
        // The name of a section need not be a word.
        let odd: Vec<_> = names.iter().filter(|n| !n.chars().all(is_word)).collect();
        let uses = |m: &&Macro| {
            m.body.split(|c| !is_word(c)).any(|w| names.contains(w)) || odd.iter().any(|n| m.body.contains(n.as_str()))
        };
        let users: Vec<_> = macros.iter().filter(uses).map(|m| m.name.to_owned()).collect();
        names.extend(users);
    }
}

fn is_built_in(name: &str) -> bool {
    const EXACT: &str = "__COUNTER__ __LINE__ __FILE__ __FILE_NAME__ __BASE_FILE__ __INCLUDE_LEVEL__ __DATE__ __TIME__ \
        __TIMESTAMP__";
    let name = first_word(name.trim_start());
    name.starts_with("__has_") || EXACT.split_whitespace().any(|m| m == name)
}

/// Collects the names a header passes to `push_macro`, which preprocessed text does not show. False if one cannot be
/// read, as when a macro makes it. Takes `text::normalised` text.
pub fn pushed_macros(header: &str, names: &mut BTreeSet<String>) -> bool {
    header.split("push_macro").skip(1).all(|rest| {
        let rest = rest.trim_start_matches([' ', '(']);
        let Some(name) = rest.strip_prefix("\\\"").or(rest.strip_prefix('"')) else { return false };
        let len = name.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        names.insert(name[..len].to_owned());
        len > 0 && name[len..].starts_with(['"', '\\'])
    })
}

/// Collects the macros a header marks so that later uses are warned about, which a precompiled header forgets. False if
/// a name cannot be read. Takes `text::normalised` text.
pub fn marked_macros(header: &str, names: &mut BTreeSet<String>) -> bool {
    let pragmas =
        header.lines().filter_map(|l| l.split_once("ragma")).flat_map(|(_, rest)| rest.split("clang ").skip(1));
    let marks = |rest: &str| {
        ["deprecated", "final", "restrict_expansion"].iter().find_map(|m| Some(rest.strip_prefix(m)?.to_owned()))
    };
    pragmas.filter_map(marks).all(|rest| {
        let name = rest.trim_start_matches([' ', '(']);
        let len = name.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        names.insert(name[..len].to_owned());
        len > 0 && name[len..].trim_start().starts_with([')', ','])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::normalised;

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
    fn accepts_balanced_scopes_only() {
        let push = "#pragma GCC diagnostic push\n#pragma GCC diagnostic ignored \"-Wall\"\n";
        assert_eq!(unsafe_one(&format!("{push}int a;\n#pragma clang diagnostic pop\n#pragma pack(1)\n")), None);
        assert_eq!(unsafe_one(push).as_deref(), Some("diagnostic left open"));
        assert_eq!(unsafe_one("#pragma pack(push, 1)\n").as_deref(), Some("pack left open"));
        assert_eq!(unsafe_one("#pragma GCC visibility pop\n").as_deref(), Some("GCC visibility pop"));
        assert!(unsafe_one("#pragma clang assume_nonnull begin\n").is_some());
    }

    #[test]
    fn rejects_unknown_pragmas() {
        for p in [
            "redefine_extname a b",
            "clang section bss=\"x\"",
            "clang fp contract(fast) eval_method(double)",
            "omp begin declare target",
            "weak q",
        ] {
            assert_eq!(unsafe_one(&format!("#pragma {p}\n")).as_deref(), Some(p));
        }
    }

    #[test]
    fn finds_macro_pragmas_in_header_text() {
        let mut names = BTreeSet::new();
        let text = normalised(b"#pragma push_\\\nmacro (\t\"A\")\n_Pragma(\"push_macro(\\\"B\\\")\")\n");
        assert!(pushed_macros(&text, &mut names));
        for unreadable in ["push_macro /* x */ (\"X\")", "DO(push_macro(#n))", "push_macro(\"\u{e9}\")"] {
            assert!(!pushed_macros(unreadable, &mut BTreeSet::new()), "{unreadable}");
        }
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["A", "B"]);
    }

    #[test]
    fn finds_marked_macros() {
        let mut names = BTreeSet::new();
        let text =
            normalised(b"#pragma clang \\\n\tfinal(A)\n# pragma clang deprecated (B, \"no\")\n// clang final x\n");
        assert!(marked_macros(&text, &mut names));
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["A", "B"]);
        assert!(!marked_macros("_Pragma(STR(clang deprecated(#x)))", &mut BTreeSet::new()));
    }
}
