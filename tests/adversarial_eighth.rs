//! Ways to break warmcc that an eighth review found.

#[allow(dead_code)]
mod common;

use common::{Project, assert_plain_and_same, project};

const CPP20: &[&str] = &["-std=c++20"];

const CHECKED: &str = "consteval int percent(int v) { return v > 100 ? throw 1 : v; }
struct Style { int width; };
template <class T> constexpr Style width(T v) { return {percent(v)}; }
inline constexpr auto twice = [](int v) { return 2 * percent(v); };
inline Style full() { return width(100); }
";

/// Before version 24 clang forgets such functions in a precompiled header, so these headers are refused.
fn warm_up_or_refuse(p: &Project) {
    for i in 0..2 {
        p.body(&format!("int before{i};"));
        p.warmcc();
    }
    let outcome = p.wait_for_builds(1);
    assert!(matches!(outcome.as_str(), "done" | "refused at #include \"h.h\""), "{outcome}");
}

/// Newer clangs get these right from a precompiled header, so why it was compiled normally does not matter.
fn assert_same(p: &Project, body: &str) {
    p.body(body);
    let (_, why, ours) = p.warmcc();
    let clangs = p.command(None, "p.o");
    assert_eq!((ours.status.code(), ours.stderr), (clangs.status.code(), clangs.stderr), "{why}: {body}");
    assert!(!ours.status.success() || p.read("w.o") == p.read("p.o"), "{why}: {body}");
}

#[test]
fn functions_that_became_consteval_are_not_called_at_run_time() {
    for (i, body) in ["Style half() { return width(50); }", "int half() { return twice(50); }"].iter().enumerate() {
        let p = project(&format!("consteval-{i}"), CPP20, CHECKED);
        warm_up_or_refuse(&p);
        assert_same(&p, body);
    }
}

#[test]
fn a_run_time_value_for_a_consteval_function_is_still_an_error() {
    for (i, body) in ["Style any(int x) { return width(x); }", "int any(int x) { return twice(x); }"].iter().enumerate()
    {
        let p = project(&format!("consteval-error-{i}"), CPP20, CHECKED);
        warm_up_or_refuse(&p);
        assert_same(&p, body);
        assert!(!p.warmcc().2.status.success(), "accepted: {body}");
    }
}

#[test]
fn a_source_with_its_own_consteval_function_stays_correct() {
    let header = "#define NOW consteval\ntemplate <class F> constexpr int call(F f, int v) { return f(v); }\n";
    for (i, body) in [
        "consteval int own(int v) { return v; }\nint g() { return call([](int v) { return own(v); }, 1); }",
        "NOW int own(int v) { return v; }\nint g() { return call([](auto v) { return own(v); }, 1); }",
        "struct A { int v; consteval A operator+(int n) const { return {v + n}; } };\n\
         int g() { return call([](int v) { return (A{1} + v).v; }, 1); }",
        "int g() { return call([](int v) consteval { return v; }, 1); }",
    ]
    .iter()
    .enumerate()
    {
        let p = project(&format!("consteval-own-{i}"), CPP20, header);
        p.warm_up();
        assert_same(&p, body);
    }
}

#[test]
fn ordinary_uses_of_consteval_stay_warm() {
    let header = "#include <string_view>\nconsteval int percent(int v) { return v > 100 ? throw 1 : v; }
struct Style { int width; };
template <class T> constexpr Style width(T v) { return {percent(v)}; }
inline Style full() { return {percent(100)}; }
";
    let p = project("consteval-ordinary", CPP20, header);
    p.warm_up();
    for i in 1..3 {
        p.assert_warm_and_same(&format!(
            "constexpr Style s = width({i});\nint g() {{ return s.width + percent({i}); }}"
        ));
    }
}

#[test]
fn a_second_name_with_a_dot_stays_in_the_dependency_file() {
    let mut p = project("dotted", &["-Isub dir"], "#pragma once\n#include \"in/one.h\"\n");
    p.write("sub dir/in/one.h", "#pragma once\ninline int one() { return 1; }\n");
    p.write("sub dir/in/two.h", "#pragma once\n#include \"./one.h\"\ninline int two() { return one() + 1; }\n");
    p.includes = "#include <h.h>";
    p.warm_up();
    for i in 1..3 {
        p.assert_warm_and_same(&format!("int before;\n#include <in/two.h>\nint g() {{ return two() + {i}; }}"));
    }
}

/// `f` asks something about a `Point`, and the source then gives it what was missing.
fn assert_change_is_noticed(name: &str, header: &str, change: &str, call: &str) {
    let start = "#pragma once\nstruct Out { };\nnamespace geo { struct Point { int x; }; template <class T> struct Box { }; }\n";
    let p = project(name, CPP20, &format!("{start}{header}"));
    p.warm_up();
    p.assert_warm_and_same(&format!("int g() {{ return {call}; }}"));
    assert_plain_and_same(&p, &format!("{change}\nint g() {{ return {call}; }}"), "changes the answer of a concept");
}

const PRINTS: &str = "namespace geo { inline Out& operator<<(Out& o, const Point&) { return o; } }";

#[test]
fn clauses_about_function_parameters_are_asked_again() {
    let general = "template <class... T> int f(const T&...) { return 1; }\n";
    let asks = "inline int early() { return f(geo::Point{0}); }\n";
    for (i, clause) in [
        "int f(const auto& t) requires requires(Out& o) { o << t; } { return 2; }",
        "template <class T> int f(const T& t) requires requires(Out& o) { o << t; } { return 2; }",
        "template <class T> int f(const T& t) requires (sizeof(*static_cast<Out*>(nullptr) << t) > 0) { return 2; }",
        "template <class T>\n// A\n// long\n// comment\n// that\n// clang\n// skips\n// with\n// a\n// marker\n// of\n// lines\n\
         int f(const T& t) requires requires(Out& o) { o << t; } { return 2; }",
    ]
    .iter()
    .enumerate()
    {
        assert_change_is_noticed(&format!("clause-{i}"), &format!("{general}{clause}\n{asks}"), PRINTS, "f(geo::Point{1})");
    }
}

#[test]
fn clauses_of_operators_and_members_are_asked_again() {
    let operators = "struct F { template <class T> int operator()(const T&, ...) const { return 1; }\n\
        template <class T> int operator()(const T& t, int) const requires requires(Out& o) { o << t; } { return 2; } };\n\
        inline int early() { return F()(geo::Point{0}, 1); }\n";
    assert_change_is_noticed("call-operator", operators, PRINTS, "F()(geo::Point{1}, 1)");
    let qualified = "template <class T> struct G { int get(...) & { return 1; }\n\
        int get(int) & requires requires(Out& o, T t) { o << t; } { return 2; } };\n\
        inline int early() { G<geo::Point> g; return g.get(1); }\n";
    assert_change_is_noticed("ref-qualified", qualified, PRINTS, "[] { G<geo::Point> g; return g.get(1); }()");
}

#[test]
fn types_that_clang_prints_without_their_namespace_are_asked_about() {
    let header = "namespace geo { template <> struct Box<Point> { int y; }; }\n\
        template <class T> concept Printable = requires(Out& o, const T& t) { o << t; };\n\
        template <class T> int f(const T&) { return 1; }\ntemplate <Printable T> int f(const T&) { return 2; }\n\
        inline int early() { return f(geo::Box<geo::Point>{}); }\n";
    let change = "namespace geo { inline Out& operator<<(Out& o, const Box<Point>&) { return o; } }";
    assert_change_is_noticed("specialised", header, change, "f(geo::Box<geo::Point>{})");
}

#[test]
fn headers_with_a_question_that_cannot_be_asked_are_refused() {
    let start = "struct Out { };\nstruct Thing { };\nint Thing(int);\n";
    let header = format!(
        "{start}template <class T> concept Printable = requires(Out& o, const T& t) {{ o << t; }};\n\
         inline bool early() {{ return Printable<struct Thing>; }}\n"
    );
    project("hidden-name", CPP20, &header).warm_up_expecting("refused at #include \"h.h\"");
}
