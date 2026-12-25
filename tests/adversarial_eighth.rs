//! Ways to break warmcc that an eighth review found.

#[allow(dead_code)]
mod common;

use common::{Project, project};

const CPP20: &[&str] = &["-std=c++20"];

const CHECKED: &str = "consteval int percent(int v) { return v > 100 ? throw 1 : v; }
struct Style { int width; };
template <class T> constexpr Style width(T v) { return {percent(v)}; }
inline constexpr auto twice = [](int v) { return 2 * percent(v); };
inline Style full() { return width(100); }
";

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
        p.warm_up();
        assert_same(&p, body);
    }
}

#[test]
fn a_run_time_value_for_a_consteval_function_is_still_an_error() {
    for (i, body) in ["Style any(int x) { return width(x); }", "int any(int x) { return twice(x); }"].iter().enumerate()
    {
        let p = project(&format!("consteval-error-{i}"), CPP20, CHECKED);
        p.warm_up();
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
    let p = project("consteval-ordinary", CPP20, CHECKED);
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
