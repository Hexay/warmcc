//! Ways to break warmcc that a ninth review found.

#[allow(dead_code)]
mod common;

use common::project;

const CPP20: &[&str] = &["-std=c++20"];
const POINT: &str = "struct Point { int x; };\ntemplate <class T> struct Describe;\n";
const DESCRIBES: &str = "template <> struct Describe<Point> { static constexpr bool enabled = true; };";
const NAMES: &str = "int name_of(const Point&);";

fn assert_change_is_noticed(name: &str, header: &str, change: &str, call: &str) {
    let p = project(name, CPP20, &format!("#pragma once\n{POINT}{header}"));
    p.warm_up();
    p.assert_warm_and_same(&format!("int g(Point& p) {{ return {call}; }}"));
    let changed = format!("{change}\nint g(Point& p) {{ return {call}; }}");
    // A new symbol name alone can be the reason too, and then the headers are refused.
    for again in ["", "int again;", "int and_again;"] {
        p.body(&format!("{changed}\n{again}"));
        let (what, why, ours) = p.warmcc();
        assert_eq!(what, "plain", "{name}");
        let known = ["changes the answer of a concept", "new symbol names", "headers refused"];
        assert!(known.contains(&why.as_str()) && ours.status.success(), "{name}: {why}");
        p.assert_same_object();
    }
}

#[test]
fn clauses_about_traits_and_functions_are_asked_again() {
    let general = "template <class T> int show(const T&, long) { return 1; }\n";
    let asks = "int show(const T&, int) { return 2; }\ninline int early(Point& p) { return show(p, 1); }\n";
    for (i, (before, clause, change)) in [
        ("", "requires (Describe<T>::enabled)", DESCRIBES),
        ("", "requires Describe<T>::enabled", DESCRIBES),
        (
            "constexpr bool on(...) { return false; }\n",
            "requires (on(T{}))",
            "constexpr bool on(Point) { return true; }",
        ),
    ]
    .iter()
    .enumerate()
    {
        let header = format!("{before}{general}template <class T> {clause} {asks}");
        assert_change_is_noticed(&format!("trait-{i}"), &header, change, "show(p, 1)");
    }
}

#[test]
fn clauses_are_found_after_any_function_head() {
    let trailing = "template <class T> auto pick(T& t, long) -> T& { t.x = 1; return t; }\n\
        template <class T> auto pick(T& t, int) -> T& requires requires { name_of(t); } { t.x = 2; return t; }\n\
        inline int early(Point& p) { return pick(p, 1).x; }\n";
    assert_change_is_noticed("trailing", trailing, NAMES, "pick(p, 1).x");
    let equal = "template <class T> struct Cell { bool operator==(const void*) const& { return false; }\n\
        bool operator==(const T* t) const& requires requires { name_of(*t); } { return true; } };\n\
        inline bool early(Point& p) { Cell<Point> c; return c == &p; }\n";
    assert_change_is_noticed("equal", equal, NAMES, "[&] { Cell<Point> c; return c == &p; }()");
    let greater = "template <class T, bool Big = (sizeof(T) > 8), class U = int>\n\
        concept Pair = requires(const U& u) { name_of(u); };\n\
        template <class T> int show(const T&, long) { return 1; }\n\
        template <class T> requires Pair<int, true, T> int show(const T&, int) { return 2; }\n\
        inline int early(Point& p) { return show(p, 1); }\n";
    assert_change_is_noticed("greater", greater, NAMES, "show(p, 1)");
}

#[test]
fn both_types_of_a_name_are_asked_about() {
    let header = "namespace geo { struct Point { float y; }; template <class T> struct Handle { };\n\
        template <> struct Handle<Point> { int slot; }; }\n\
        template <class T> concept Named = requires(const T& t) { name_of(t); };\n\
        template <class T> int show(const T&) { return 1; }\ntemplate <Named T> int show(const T&) { return 2; }\n\
        inline int early() { return show(geo::Handle<geo::Point>{}); }\n";
    let change = "namespace geo { int name_of(const Handle<Point>&); }";
    assert_change_is_noticed("same-name", header, change, "show(geo::Handle<geo::Point>{})");
}

#[test]
fn format_strings_made_by_a_template_stay_checked() {
    let header = "#include <version>\n#if __has_include(<format>)\n#include <format>\n#endif\n#ifdef __cpp_lib_format\n\
        template <class T> constexpr auto pattern(T s) { return std::format_string<int&>(s); }\n\
        inline auto early(int i) { return std::format(pattern(\"{}\"), i); }\n#endif\n";
    let p = project("format", CPP20, header);
    for body in ["int before;", "int again;"] {
        p.body(body);
        p.warmcc();
    }
    p.wait_for_builds(1);
    for text in ["{:x}", "{:s}"] {
        p.body(&format!(
            "#ifdef __cpp_lib_format\nauto g(int i) {{ return std::format(pattern(\"{text}\"), i); }}\n#endif"
        ));
        let ((_, why, ours), clangs) = (p.warmcc(), p.command(None, "p.o"));
        assert_eq!((ours.status.code(), ours.stderr), (clangs.status.code(), clangs.stderr), "{text}: {why}");
        assert!(!ours.status.success() || p.read("w.o") == p.read("p.o"), "{text}: {why}");
    }
}

#[test]
fn every_spelling_of_a_header_is_in_the_dependency_file() {
    let mut p = project("spellings", &["-Isub dir"], "#pragma once\n#include \"in/one.h\"\n");
    p.write("sub dir/in/one.h", "#pragma once\ninline int one() { return 1; }\n");
    p.write("sub dir/in/two.h", "#pragma once\n#include <in//one.h>\ninline int two() { return one() + 1; }\n");
    p.includes = "#include <h.h>";
    p.warm_up();
    p.assert_warm_and_same("int before;\n#include <in/two.h>\nint g() { return two(); }");
}
