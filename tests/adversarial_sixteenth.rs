//! Ways to break warmcc that a sixteenth review found: programs of warm and plain objects that crashed, as both must agree
//! on who sets a static constant.

#[allow(dead_code)]
mod common;

use common::{Project, assert_plain_and_same, project};
use std::process::Command;

const GET: &str = "const int& get(const int& a) { static const int n = lim(); return a < n ? a : n; }\n";
const LIM: &str = "constexpr int lim() { return 100; }\n";

/// Links `k` from warmcc's object with a normal one, in both orders, and runs the program.
fn assert_works(p: &Project, name: &str) {
    let main = "#include \"h.h\"\n#include \"late.h\"\nint k(int);\nint main(int c, char**) { return k(c + 200) == 100 && get(c + 300) == 100 ? 0 : 1; }\n";
    p.write("sub dir/main.cc", main);
    p.body("#include \"late.h\"\nint k(int n) { return get(n); }");
    assert!(p.warmcc().2.status.success(), "{name}");
    p.assert_same_object();
    let (ours, main) = (p.dir.join("w.o"), p.dir.join("sub dir/main.cc"));
    for order in [[&ours, &main], [&main, &ours]] {
        let program = p.dir.join("program");
        let mut link = Command::new("clang++");
        assert!(link.args(["-std=c++17", "-O2"]).args(order).arg("-o").arg(&program).status().unwrap().success());
        assert_eq!(Command::new(&program).status().unwrap().code(), Some(0), "{name}");
    }
}

#[test]
fn objects_of_both_kinds_work_together() {
    let early = "constexpr int lim();\n";
    let lambda = "inline constexpr auto get = [](const int& a) -> const int& { static const int n = lim(); return a < n ? a : n; };\n";
    let holder = "struct A { static inline auto f = [](const int& a) -> const int& { static const int n = lim(); return a < n ? a : n; }; };\ninline const int& get(const int& a) { return A::f(a); }\n";
    let template = "template <class T> struct A { static constexpr int lim(); };\ninline const int& get(const int& a) { static const int n = A<int>::lim(); return a < n ? a : n; }\n";
    let operator = "struct M { int v; };\nconstexpr int operator*(M a, M b);\ninline const int& get(const int& a) { static const int n = M{10} * M{10}; return a < n ? a : n; }\n";
    let default = "constexpr int lim(int a = 100);\n";
    let object = "struct Size { int max; };\nextern const Size kSize;\ninline const int& get(const int& a) { static const int n = kSize.max; return a < n ? a : n; }\n";
    for (name, header, late) in [
        ("always", format!("{early}__attribute__((always_inline)) inline {GET}{LIM}"), ""),
        ("spelled", format!("{early}[[gnu::always_inline]] inline {GET}{LIM}"), ""),
        ("lambda", format!("{early}{lambda}{LIM}"), ""),
        ("holder", format!("{early}{holder}{LIM}"), ""),
        ("later", format!("{early}inline {GET}"), LIM),
        ("system", format!("#pragma GCC system_header\n{early}inline {GET}"), LIM),
        (
            "macro",
            format!("{early}#define IMPL(f, v) constexpr int f() {{ return v; }}\ninline {GET}"),
            "IMPL(lim, 100)\n",
        ),
        ("default", format!("{default}inline {GET}"), "constexpr int lim(int a) { return a; }\n"),
        ("template", template.to_owned(), "template <class T> constexpr int A<T>::lim() { return 100; }\n"),
        ("operator", operator.to_owned(), "constexpr int operator*(M a, M b) { return a.v * b.v; }\n"),
        ("object", object.to_owned(), "inline constexpr Size kSize{100};\n"),
    ] {
        let p = project(&format!("both-{name}"), &["-std=c++17", "-O2", "-w"], &header);
        p.write("sub dir/late.h", &format!("#pragma once\n{late}"));
        p.body("int first;");
        p.warmcc();
        p.body("int second;");
        p.warmcc();
        p.wait_for_builds(1);
        assert_works(&p, name);
    }
}

#[test]
fn ordinary_functions_of_a_source_do_not_stop_reuse() {
    let header = "#pragma GCC diagnostic ignored \"-Wundefined-func-template\"\n\
        template <class T> struct Log { void add(T); static int count; };\nextern int level;\n\
        inline void add(int a) { static const int n = 4; Log<int> log; log.add(a + n + level); }\n\
        inline auto twice = [](int a) { static constexpr int n = 2; static const int m = 3; return a * n + m; };\n";
    let p = project("ordinary", &["-std=c++17", "-Wall", "-pedantic-errors"], header);
    p.warm_up();
    p.assert_warm_and_same("int level = 3; void k() { add(1); }");
    assert_plain_and_same(&p, "int level = 3; void k() { add(twice(1)); }", "new variables with a value");
    p.assert_warm_and_same("int level = 4; void k() { add(twice(1)); }");
    p.assert_warm_and_same("template <class T> void Log<T>::add(T a) { level += a; } void k() { add(1); }");
}

#[test]
fn a_member_of_a_template_may_leave_no_symbol() {
    let header = "template <class T> struct A { static const int kMax; };\ninline int most() { const int n = A<int>::kMax; return n; }\n";
    let p = project("no-symbol", &["-std=c++17"], header);
    p.warm_up();
    p.assert_warm_and_same("int k() { return most(); }");
    let body = "template <class T> const int A<T>::kMax = 4; int k() { return most(); }";
    assert_plain_and_same(&p, body, "defines a constant that headers use");
}

#[test]
fn warnings_before_the_first_word_keep_their_place() {
    let header = "inline void f() noexcept { throw 1; }\n";
    let p = project("first-word", &["-std=c++17", "-Wall", "-fno-diagnostics-show-option"], header);
    p.warm_up();
    for body in ["/* a /* */ int k;", "\n/* a\n/* */\nint k;"] {
        assert_plain_and_same(&p, body, "warnings would read differently");
    }
    p.assert_warm_and_same("int k; /* a /* */");
    p.assert_warm_and_same("static int k;");
}

#[test]
fn bitcode_names_the_same_places() {
    let header = "#include <cstddef>\n#define NOP(x) asm(\"nop\")\n#define WRAP(x) NOP(x)\n";
    let p = project("places", &["-std=c++17", "-O2", "-flto"], header);
    p.write("sub dir/later.h", "inline int q() { asm(\"nop\"); return 2; }\n");
    p.write("sub dir/bad.h", "void bad() __attribute__((warning(\"no\")));\ninline void b(int a) { if (a) bad(); }\n");
    p.write("sub dir/symbol.h", "int s() asm(\"symbol\");\n");
    p.warm_up();
    p.assert_warm_and_same("int k() { asm(\"nop\"); return 1; }");
    p.assert_warm_and_same("int k;\n#include \"symbol.h\"");
    for body in [
        "int k() { WRAP(1); return 1; }",
        "int k;\n#define P asm(\"nop\")\nvoid f() { P; }",
        "int k;\n#include \"later.h\"\nint f() { return q(); }",
        "int k;\n#include \"bad.h\"\nvoid f(int a) { b(a); }",
    ] {
        assert_plain_and_same(&p, body, "assembly would have another place");
        p.assert_warm_and_same("int k;");
    }
}

#[test]
fn suggested_fixes_name_headers_the_same_way() {
    let flags = &["-std=c++17", "-Wmismatched-tags", "-fdiagnostics-parseable-fixits", "-iquote", "inc"];
    let mut p = Project::new("fixes", flags, "");
    p.includes = "#include \"n.h\"";
    p.write("inc/n.h", "struct A {};\nstruct B;\n");
    p.warm_up();
    p.assert_warm_and_same("struct C {}; class C;");
    assert_plain_and_same(&p, "class B { int b; };", "warnings would read differently");
}
