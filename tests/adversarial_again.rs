//! Ways to break warmcc that a second review found.

#[allow(dead_code)]
mod common;

use common::{assert_plain_and_same, project};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const READS_DIFFERENTLY: &str = "warnings would read differently";
const MAY_BE_UNUSED: &str = "a private field may be unused";

#[test]
fn no_object_appears_after_warmcc_is_stopped() {
    let p = project("stopped", &[], "#pragma once\n");
    p.body(
        "constexpr int spin(int n) { int s = 0; for (int i = 0; i < n; ++i) s ^= i; return s; }\n\
         static_assert(spin(30000000) >= 0);",
    );
    for signal in ["-TERM", "-INT", "-HUP"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_warmcc"))
            .args(["clang++", "-fconstexpr-steps=1000000000", "-c", "sub dir/a.cc", "-o", "o.o"])
            .current_dir(&p.dir)
            .env("WARMCC_DIR", p.dir.join("cache"))
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let id = child.id().to_string();
        let children = || Command::new("pgrep").args(["-P", &id]).output().unwrap().stdout;
        let deadline = Instant::now() + Duration::from_secs(60);
        while children().is_empty() {
            assert!(Instant::now() < deadline);
            sleep(Duration::from_millis(5));
        }
        let compiler = String::from_utf8(children()).unwrap().trim().to_owned();
        assert!(Command::new("kill").args([signal, &id]).status().unwrap().success());
        assert!(child.wait().unwrap().signal().is_some());
        let running = || Command::new("kill").args(["-0", &compiler]).stderr(Stdio::null()).status().unwrap().success();
        while running() {
            assert!(Instant::now() < deadline, "the compiler goes on after {signal}");
            sleep(Duration::from_millis(5));
        }
        assert!(!p.dir.join("o.o").exists(), "{signal}");
    }
}

#[test]
fn a_private_field_is_missed_in_no_shape_of_class() {
    let cases = [
        ("pimpl", "class A { struct Impl; int x; public: int f() { return 1; } };\n", "struct A::Impl { int y; };"),
        (
            "member-template",
            "class A { int x; public: template <class T> T f(T t); };\n",
            "template <class T> T A::f(T t) { return t; }",
        ),
        ("same-name", "class A { int x; public: A(int x); };\n", "A::A(int x) : x(x) {}"),
    ];
    for (name, header, body) in cases {
        let p = project(name, &["-Wall", "-Werror"], header);
        p.warm_up();
        p.assert_warm_and_same("int g() { return 1; }");
        assert_plain_and_same(&p, body, MAY_BE_UNUSED);
    }
}

#[test]
fn a_long_source_is_checked_quickly() {
    let header = "struct S { S* n; int v; };\nclass A { int x; public: int f(); int g(); };\n";
    let p = project("long", &["-Wall"], header);
    p.warm_up();
    let body = format!("int g(S* s) {{ {} return 0; }}", "s->n->n->v = s->n->v;\n".repeat(8000));
    // It once took 40 times as long as clang. A busy machine can make any single run slow.
    let mut times = Vec::new();
    let is_quick = (0..3).any(|again| {
        p.body(&format!("{body}\nint again_{again};"));
        let started = Instant::now();
        assert_eq!(p.warmcc().0, "warm");
        let ours = started.elapsed();
        p.assert_same_object();
        times.push((ours, started.elapsed() - ours));
        ours < (started.elapsed() - ours) * 5 + Duration::from_secs(1)
    });
    assert!(is_quick, "{times:?}");
}

#[test]
fn an_allocation_function_told_the_type_is_used() {
    let header = "#pragma once\n#include <new>\n#include <type_traits>\n#include <cstdlib>\n\
        template <class T> void* operator new(std::type_identity<T>, std::size_t n, std::align_val_t) \
        { return std::malloc(n); }\n";
    project("typed-new", &["-std=c++20", "-w"], header).warm_up_expecting("refused at #include \"h.h\"");
    let hidden = header
        .replace("std::type_identity<T>", "TYPE")
        .replace("template <", "#define TYPE std::type_identity<T>\ntemplate <");
    project("typed-new-macro", &["-std=c++20", "-w"], &hidden).warm_up_expecting("refused at #include \"h.h\"");
}

#[test]
fn ubsan_reports_the_original_header_name() {
    let mut p = project("ubsan", &["-Iinc", "-fsanitize=undefined"], "");
    p.includes = "#include <n.h>";
    p.write("inc/n.h", "inline int add(int a, int b) { return a + b; }\n");
    p.body("int first;");
    p.warmcc();
    p.body("int second;");
    p.warmcc();
    p.wait_for_builds(1);
    p.body("int g(int a) { return add(a, 1); }");
    p.warmcc();
    p.assert_same_object();
}

#[test]
fn only_the_annotate_attribute_is_refused() {
    // The standard library on macOS has functions with such names.
    project("annotate-name", &[], "inline int __annotate_new(int n) { return n; }\n").warm_up();
    let header = "inline int f() __attribute__((annotate(\"x\")));\ninline int f() { return 1; }\n";
    project("annotate", &[], header).warm_up_expecting("refused at #include \"h.h\"");
}

#[test]
fn a_deprecated_macro_inside_another_still_warns() {
    let p = project("deprecated", &["-Werror"], "#define OLD 1\n#pragma clang deprecated(OLD)\n#define USES OLD\n");
    p.warm_up();
    assert_plain_and_same(&p, "int g = USES;", "uses a name that a header marks");
}

#[test]
fn a_precompiled_forced_header_is_left_to_clang() {
    let p = project("forced", &["-include", "pre.h"], "inline int f() { return V; }\n");
    p.write("pre.h", "#define V 1\n");
    p.warm_up();
    p.assert_warm_and_same("int g() { return f(); }");
    p.write("pre.h.pch", "");
    p.body("int g() { return f() + 1; }");
    assert_eq!(p.warmcc().1, "-include header is precompiled");
}

#[test]
fn messages_that_need_the_whole_file_come_from_a_normal_compile() {
    let cases = [
        ("scratch", "#define PASTE(a, b) a##b\n", "int g() { int PASTE(un, used); return 0; }"),
        (
            "late",
            "static int theirs();\ninline int h() { return theirs(); }\n",
            "static int mine(); int g() { return mine() + h(); }",
        ),
        ("early", "inline int h() { int unused; return 0; }\n", "#pragma message \"hello\"\nint g;"),
    ];
    for (name, header, body) in cases {
        let p = project(name, &["-Wall"], header);
        p.warm_up();
        assert_plain_and_same(&p, body, READS_DIFFERENTLY);
    }
}
