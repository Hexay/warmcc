//! Concepts whose answer a source changes after a header asked.
//!
//! Clang remembers the first answer for the rest of a file, as in "can a `Point` be printed?", but forgets it in a
//! precompiled header. So if the headers of a project use concepts, a source that may change an answer is compiled
//! normally: one that completes a class, declares an operator or a function that a concept calls, or specialises a
//! template.

use crate::declarations::{
    after, called_by_concepts, classes, declarations, function, own_text, typedefs, types, words,
};
use crate::pragmas;
use crate::text::{is_word, without_literals};
use std::collections::BTreeSet;
use std::path::Path;
use std::{fs, io};

const FILE: &str = "answers";
const USE_CONCEPTS: [&str; 3] = ["concept", "requires", "compare_three_way"];
const OPENS_STD: &str = "using namespace std";

/// What could change an answer. Empty if no header has concepts.
#[derive(Default, Debug)]
pub struct Asked {
    /// Types that the project's headers name.
    types: BTreeSet<String>,
    /// Classes that they declare but do not define.
    open: BTreeSet<String>,
    /// Functions that concepts call.
    functions: BTreeSet<String>,
    /// Those of the functions, and operators, that the project's headers declare already.
    declared: BTreeSet<String>,
    /// Macros that may declare one of those, or an operator.
    macros: BTreeSet<String>,
    /// Names of the standard concepts, if the project's headers use none. A source may still use one.
    only_with: BTreeSet<String>,
}

impl Asked {
    /// Takes preprocessed text and the texts of all headers.
    pub fn new(preprocessed: &str, headers: &[String]) -> Self {
        let own = own_text(preprocessed);
        let mut only_with: BTreeSet<_> = after(preprocessed, &["concept"]).map(str::to_owned).collect();
        if only_with.is_empty() {
            return Self::default();
        }
        let text = without_literals(&own);
        if uses_concepts(&text, &only_with) {
            only_with.clear();
        } else if own.contains(OPENS_STD) {
            only_with.insert(OPENS_STD.to_owned());
        }
        let (types, open) = types(&own);
        let functions: BTreeSet<_> = called_by_concepts(preprocessed);
        let heads = declarations(&text)
            .into_iter()
            .filter(|(h, _)| h.contains("operator") || words(h).any(|w| functions.contains(w)));
        let declared = heads.filter_map(|(h, _)| signature(h)).collect();
        let mut macros = functions.clone();
        macros.insert("operator".to_owned());
        pragmas::add_users(headers, &mut macros);
        macros.retain(|m| !functions.contains(m) && m != "operator");
        Self { types, open, functions, declared, macros, only_with }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let all = [&self.types, &self.open, &self.functions, &self.declared, &self.macros, &self.only_with];
        fs::write(dir.join(FILE), all.map(|names| names.iter().cloned().collect::<Vec<_>>().join("\t")).join("\n"))
    }

    pub fn load(dir: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(dir.join(FILE))?;
        let mut lines = text.split('\n').map(|l| l.split('\t').filter(|n| !n.is_empty()).map(str::to_owned).collect());
        let mut next = || lines.next().unwrap_or_default();
        let (types, open, functions) = (next(), next(), next());
        Ok(Self { types, open, functions, declared: next(), macros: next(), only_with: next() })
    }

    /// Whether text without comments, from the source or a later header of the project, may change an answer.
    pub fn may_change(&self, text: &str) -> bool {
        if self.types.is_empty() && self.functions.is_empty() {
            return false;
        }
        if !self.only_with.is_empty() && !uses_concepts(&without_literals(text), &self.only_with) {
            return false;
        }
        let source = Source::new(text, self);
        let text = without_literals(text);
        declarations(&text)
            .into_iter()
            .any(|(head, body)| (body && self.completes(head, &source)) || self.adds(head, &source))
    }

    /// Defines `struct Later`, or specialises a class. Clang rejects `struct A<B>` after a use if `A` was defined.
    fn completes(&self, head: &str, source: &Source) -> bool {
        let Some((name, rest)) = classes(head).last() else { return false };
        let defined = self.types.contains(name) && !self.open.contains(name);
        if rest.starts_with('<') {
            return !(defined && is_full_specialisation(head)) && !source.templates.contains(name);
        }
        self.only_with.is_empty() && self.open.contains(name)
    }

    /// Declares an operator or a function that a concept may find for a type of the headers, or specialises something.
    fn adds(&self, head: &str, source: &Source) -> bool {
        if words(head).any(|w| self.macros.contains(w) || source.macros.contains(w)) {
            return true;
        }
        if first(head) == "using" {
            // Neither `using namespace a` nor `using a = b` adds a function to the namespace of a type.
            let last = words(head).last().unwrap_or_default();
            let ours = !head.contains("std::") && (head.contains("operator") || self.functions.contains(last));
            return ours && !head.contains('=') && !head.contains("namespace");
        }
        if is_full_specialisation(head) && classes(head).next().is_none() {
            return true;
        }
        let Some((name, parameters)) = function(head) else { return false };
        let before = head[..name.as_ptr() as usize - head.as_ptr() as usize].trim_end();
        let operator = name.strip_prefix("operator").is_some_and(|o| !is_member_only(o.trim()));
        if before.is_empty()
            || before.ends_with("::")
            || before.contains('=')
            || !(operator || self.functions.contains(name))
        {
            return false;
        }
        let about = |types: &BTreeSet<String>| words(parameters).any(|w| types.contains(w));
        let concerns = source.in_std || head.contains("template") || about(&self.types) || about(&source.names);
        let local = about(&source.local) && !parameters.contains('=');
        concerns && !local && !signature(head).is_some_and(|s| self.declared.contains(&s))
    }
}

/// Whether a text uses one of the standard concepts, or has its own. `view` can also be a variable, `std::view` cannot.
fn uses_concepts(text: &str, standard: &BTreeSet<String>) -> bool {
    let open = text.contains(OPENS_STD) || standard.contains(OPENS_STD);
    words(text).any(|word| {
        let at = word.as_ptr() as usize - text.as_ptr() as usize;
        let qualified = open || text[..at].trim_end().ends_with("::");
        let ranges = word == "ranges" && text[at + word.len()..].trim_start().starts_with("::");
        USE_CONCEPTS.contains(&word) || ranges || (qualified && standard.contains(word))
    })
}

/// What a source declares by itself.
struct Source {
    /// Other names for types, and `auto`.
    names: BTreeSet<String>,
    /// Types that no header knows and nothing converts to.
    local: BTreeSet<String>,
    /// Class templates that no header knows.
    templates: BTreeSet<String>,
    /// Macros that may declare an operator.
    macros: BTreeSet<String>,
    in_std: bool,
}

impl Source {
    fn new(text: &str, asked: &Asked) -> Self {
        let names = after(text, &["using"]).chain(typedefs(text)).chain(["auto", "decltype"]);
        let names: BTreeSet<_> = names.map(str::to_owned).collect();
        let (all, open) = types(text);
        let converts = |name: &str| text.split(name).skip(1).any(|t| t.trim_start().starts_with('('));
        let ours = |n: &String| !asked.types.contains(n) && !names.contains(n) && !open.contains(n) && !converts(n);
        let local = all.into_iter().filter(ours).collect();
        let templates = declarations(text).into_iter().filter(|(head, _)| first(head) == "template");
        let templates =
            templates.filter_map(|(head, _)| classes(head).last()).filter(|(_, rest)| !rest.starts_with('<'));
        let templates = templates.map(|(name, _)| name.to_owned()).filter(|n| !asked.types.contains(n)).collect();
        let mut macros = BTreeSet::from(["operator".to_owned()]);
        pragmas::add_users(&[text.to_owned()], &mut macros);
        macros.remove("operator");
        let in_std = after(text, &["namespace"]).any(|n| n == "std");
        Self { names, local, templates, macros, in_std }
    }
}

fn first(head: &str) -> &str {
    words(head).next().unwrap_or_default()
}

fn is_full_specialisation(head: &str) -> bool {
    let list = head.trim_start().strip_prefix("template").map(str::trim_start);
    list.and_then(|l| l.strip_prefix('<')).is_some_and(|l| l.trim_start().starts_with('>'))
}

/// `a = b`, `a[b]`, `a->b`, conversions and literals are never found outside the class of `a`.
fn is_member_only(operator: &str) -> bool {
    matches!(operator, "=" | "" | "[]" | "->")
        || (operator.contains(is_word) && operator != "co_await")
        || operator.contains('"')
}

/// `f(int a)` without spaces, or the whole head of a template.
fn signature(head: &str) -> Option<String> {
    let (name, parameters) = function(head)?;
    let head = if head.contains("template") { head } else { "" };
    Some([head, name, parameters].concat().split_whitespace().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "# 1 \"/usr/s.h\" 1 3\ntemplate <class T> concept range = requires(T t) { begin(t); };\n\
        # 1 \"a.h\" 1\nstruct Later; struct Point { }; const Point* begin(Point p); inline int f() { return n<std::range>(Point{}); }\n";

    #[test]
    fn finds_what_may_change_an_answer() {
        let asked = Asked::new(HEADER, &["#define PRINTS(T) void operator<<(int, T)\n".to_owned()]);
        let changes = |text: &str| asked.may_change(text);
        for text in [
            "struct Later : Point { };",
            "namespace n { int operator==(Point, Point) { return 1; } }",
            "const int* begin(const Point&);",
            "template <> struct std::hash<Point> { };",
            "template <> struct Later<Point> { };",
            "bool operator<(const Point& a, Local b = {}) { } struct Local { };",
            "struct Any { template <class T> Any(T); }; int begin(Any, Point);",
            "#define OP(T) bool operator!(T)\nOP(Point) { }",
            "template <class T> struct hash<T*> { };",
            "template <> constexpr bool enabled<Point> = true;",
            "PRINTS(Point) { }",
            "using P = Point; bool operator==(P, P);",
            "struct __attribute__((x(1))) n::Later final { };",
            "namespace std { int begin(int); }",
            "extern \"C++\" { using other::begin; }",
        ] {
            assert!(changes(text), "{text}");
        }
        for text in [
            "int main() { struct Later* p; begin(1); a == b; const char* s = \"operator{\"; }",
            "struct Mine { bool operator==(const Mine&) const; }; bool Mine::operator==(const Mine&) const { }",
            "const int* Point::begin() { } int x = begin(1); struct Later* y;",
            "#define MOVES(T) T& operator=(T&&) = default\nstruct Mine { MOVES(Mine); };",
            "enum class Mode { A }; int begin(Point, Mode); const Point* begin(Point p) { }",
            "Later::Later(Point p) : x(begin(p)) { } n::Point::operator bool() const { } using std::begin;",
            "template <> struct Point<int> { };",
            "template <class T> struct Mine; template <class T> struct Mine<T*> { };",
            "using namespace begin; using X = Y; int operator==(Mine, Mine); int begin(int);",
        ] {
            assert!(!changes(text), "{text}");
        }
    }

    #[test]
    fn asks_only_if_the_project_uses_concepts() {
        let asked = Asked::new(&HEADER.replace("n<std::range>", "int range = n"), &[]);
        let operator = "int operator==(Point, Point);";
        assert!(!asked.may_change(operator) && !asked.may_change("struct Later { }; int x = std::range<Later>;"));
        assert!(asked.may_change(&format!("{operator} int x = std::range<Point>;")));
        assert!(!asked.may_change(&format!("{operator} int range = 1;")));
        assert!(asked.may_change(&format!("using namespace std; {operator} int x = range<Point>;")));
        assert!(!Asked::new("struct Point;", &[]).may_change("requires; int operator==(Point, Point);"));
    }
}
