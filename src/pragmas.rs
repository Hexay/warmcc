//! Pragmas whose effect reaches past the headers but is lost, or changed, by a precompiled header.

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

/// A header's text with continued lines joined and every run of blanks made one space.
pub fn normalised(header: &str) -> String {
    let joined = header.replace("\\\r\n", "").replace("\\\n", "");
    joined.split([' ', '\t']).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Collects the names a header passes to `push_macro`, which preprocessed text does not show. False if one cannot be
/// read, as when a macro makes it. Takes `normalised` text.
pub fn pushed_macros(header: &str, names: &mut BTreeSet<String>) -> bool {
    header.split("push_macro").skip(1).all(|rest| {
        let rest = rest.trim_start_matches([' ', '(']);
        let Some(name) = rest.strip_prefix("\\\"").or(rest.strip_prefix('"')) else { return false };
        let len = name.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        names.insert(name[..len].to_owned());
        len > 0 && name[len..].starts_with(['"', '\\'])
    })
}

/// True if a header marks macros in a way that later uses are warned about, which a precompiled header forgets.
/// Takes `normalised` text.
pub fn marks_macros(header: &str) -> bool {
    let marks = |rest: &str| ["deprecated", "final", "restrict_expansion"].iter().any(|m| rest.starts_with(m));
    header.contains("pragma") && header.split("clang ").skip(1).any(marks)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let text = normalised("#pragma push_\\\nmacro (\t\"A\")\n_Pragma(\"push_macro(\\\"B\\\")\")\n");
        assert!(pushed_macros(&text, &mut names));
        for unreadable in ["push_macro /* x */ (\"X\")", "DO(push_macro(#n))", "push_macro(\"\u{e9}\")"] {
            assert!(!pushed_macros(unreadable, &mut BTreeSet::new()), "{unreadable}");
        }
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["A", "B"]);
        assert!(
            marks_macros(&normalised("#pragma clang \\\n\tfinal(X)\n"))
                && !marks_macros("#pragma clang diagnostic push\n")
        );
    }
}
