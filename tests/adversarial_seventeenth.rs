//! Ways to break warmcc that a seventeenth review found: constants whose value is known too late, in spellings that no
//! reading of the headers recognised. Programs of warm and plain objects crashed or printed wrong numbers.

#[allow(dead_code)]
mod common;

use common::{Project, assert_plain_and_same, project};
use std::process::Command;

const NEW_VARIABLES: &str = "new shared variables";
const LIM: &str = "constexpr int lim() { return 100; }\n";

/// `inline const int& get(const int& a)`, which gives the smaller of `a` and `value`.
fn get(value: &str) -> String {
    format!("inline const int& get(const int& a) {{ static const int n = {value}; return a < n ? a : n; }}\n")
}

/// The same as a lambda.
fn lambda(start: &str, variable: &str) -> String {
    let n = if variable.contains("Size") { "n.v" } else { "n" };
    format!(
        "inline auto get = {start}(const int& a) -> const int& {{ static {variable}; return a < {n} ? a : {n}; }};\n"
    )
}

/// Compiles the same functions with warmcc and normally, links both in both orders, and runs the programs.
fn assert_works(name: &str, flags: &[&'static str], header: &str, late: &str) {
    let p = project(&format!("late-{name}"), &[&["-std=c++2b", "-w"], flags].concat(), header);
    let show = "__attribute__((noinline, weak)) int show(const int& n) { return n; }\n";
    // The headers may be refused.
    for first in ["int first;", "int second;"] {
        p.body(first);
        p.warmcc();
    }
    p.wait_for_builds(1);
    p.write("sub dir/main.cc", &format!("#include \"h.h\"\n{late}{show}int k(int);\nint main(int c, char**) {{ return k(c + 200) == 100 && show(get(c + 300)) == 100 ? 0 : 1; }}\n"));
    // The second time, warmcc knows more.
    for edit in ["", "int more;"] {
        p.body(&format!("{late}{show}int k(int n) {{ return show(get(n)); }}\n{edit}"));
        assert!(p.warmcc().2.status.success(), "{name}");
        p.assert_same_object();
        for order in [["w.o", "sub dir/main.cc"], ["sub dir/main.cc", "w.o"]] {
            let link =
                Command::new("clang++").args(&p.flags).args(order).args(["-o", "program"]).current_dir(&p.dir).status();
            assert!(link.unwrap().success(), "{name}");
            assert_eq!(Command::new(p.dir.join("program")).status().unwrap().code(), Some(0), "{name} {order:?}");
        }
    }
}

#[test]
fn lambdas_work_together() {
    let size = "struct Size { int v; constexpr Size(int a = 100); };\n";
    let body = "constexpr Size::Size(int a) : v(a) {}\n";
    let early = "constexpr int lim();\nconstexpr int kOne = 1;\ntypedef const int cint;\n";
    let member = "struct Pool { static const int kMax; };\n";
    for (name, header) in [
        (
            "product",
            format!("{member}{}inline const int Pool::kMax = 50;\n", lambda("[]", "const int n = 2 * Pool::kMax")),
        ),
        ("constructor", format!("{size}{}{body}", lambda("[]", "const Size n = 100"))),
        ("braces", format!("{size}{}{body}", lambda("[]", "const Size n{}"))),
        ("alias", format!("{early}{}{LIM}", lambda("[]", "cint n = lim()"))),
        ("decltype", format!("{early}{}{LIM}", lambda("[]", "decltype(kOne) n = lim()"))),
        ("attribute", format!("{early}{}{LIM}", lambda("[] [[nodiscard]] ", "const int n = lim()"))),
        ("variable", format!("{early}{}{LIM}", lambda("[]", "int n = lim()"))),
    ] {
        assert_works(name, &["-O2"], &header, "");
    }
}

#[test]
fn constants_of_the_source_work_together() {
    let lim = "struct Lim { static const int kMax, kMin; };\n";
    let size = "struct Size { int v; constexpr Size() : v(100) {} };\n";
    let macros =
        "#define DEFINE_LIMIT(name, value) inline const int Lim::k##name = value\n#define constant inline const\n";
    let tagged = "struct Lim { static const int kMax __attribute__((abi_tag(\"v2\"))); };\n";
    for (name, header, late) in [
        (
            "macro",
            format!("{lim}{}", get("Lim::kMax")),
            "#define LIMIT(n, v) inline const int Lim::n = v\nLIMIT(kMax, 100);\n",
        ),
        ("pasted", format!("{macros}{lim}{}", get("Lim::kMax")), "DEFINE_LIMIT(Max, 100);\n"),
        ("lowercase", format!("{macros}{lim}{}", get("Lim::kMax")), "constant int Lim::kMax = 100;\n"),
        ("list", format!("{lim}{}", get("Lim::kMax")), "inline const int Lim::kMin{1}, Lim::kMax = 100;\n"),
        (
            "number",
            format!("{size}template <int N> struct Lim {{ static const Size kMax; }};\n{}", get("Lim<4>::kMax.v")),
            "template <int N> const Size Lim<N>::kMax{};\n",
        ),
        ("tag", format!("{tagged}{}", get("Lim::kMax")), "inline const int Lim::kMax = 100;\n"),
        ("brace", format!("constexpr decltype(int{{}})\nlim();\n{}", get("lim()")), LIM),
    ] {
        assert_works(name, &["-O2"], &header, late);
    }
}

#[test]
fn bitcode_and_unoptimised_objects_work_together() {
    let macros = "#define constant inline const\nstruct Lim { static const int kMax; };\n";
    let late = "constant int Lim::kMax = 100;\n";
    for (name, flags) in [("plain", ["-O0", "-fPIC"]), ("lto", ["-O2", "-flto"])] {
        assert_works(name, &flags, &format!("{macros}{}", get("Lim::kMax")), late);
    }
}

#[test]
fn values_are_learned_from_a_normal_compile() {
    let header = "template <class T> const int& limit() { static const int n = sizeof(T); return n; }\n";
    let p = project("learned", &["-std=c++17"], header);
    p.warm_up();
    assert_plain_and_same(&p, "const int& k() { return limit<char>(); }", NEW_VARIABLES);
    p.assert_warm_and_same("const int& k() { return limit<char>(); } int a;");
    assert_plain_and_same(&p, "const int& k() { return limit<int>(); }", NEW_VARIABLES);
    p.assert_warm_and_same("const int& k() { return limit<char>(); } const int& l() { return limit<int>(); }");
}

#[test]
fn values_are_forgotten_when_a_header_changes() {
    let early = "#pragma once\nstruct Lim { static const int kMax; };\n";
    let value = "inline constexpr int Lim::kMax = 100;\n";
    let p: Project = project("forgotten", &["-std=c++17", "-O2", "-w"], &format!("{early}{value}{}", get("Lim::kMax")));
    p.warm_up();
    let body = "const int& k(const int& a) { return get(a); }";
    p.body(body);
    p.warmcc();
    p.assert_warm_and_same(&format!("{body} int a;"));
    p.write("sub dir/h.h", &format!("{early}{}{value}", get("Lim::kMax")));
    for (i, edit) in ["int b;", "int c;", "int d;"].iter().enumerate() {
        p.body(&format!("{body} {edit}"));
        p.warmcc();
        p.assert_same_object();
        if i == 0 {
            p.wait_for_builds(2);
        }
    }
}

#[test]
fn a_pushed_macro_may_be_defined_again() {
    let header = "#define CFG 4\n#define OTHER 4\n#pragma push_macro(\"CFG\")\n#undef CFG\n#define CFG 7\n#pragma pop_macro(\"CFG\")\n";
    let p = project("pushed", &["-std=c++17"], header);
    p.warm_up();
    for body in ["int a;\n#define CFG 5\nint k = CFG;", "int a;\n#define OTHER 5\nint k = OTHER;"] {
        assert_plain_and_same(&p, body, "warnings would read differently");
        p.assert_warm_and_same("int k = CFG;");
    }
}
