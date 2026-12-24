//! Ways to break warmcc that a reviewer found by trying to.

#[allow(dead_code)]
mod common;

use common::Project;
use std::fs;
use std::os::unix::fs::symlink;
use std::thread::sleep;
use std::time::{Duration, Instant};

fn project(name: &str, flags: &[&'static str], header: &str) -> Project {
    let mut p = Project::new(name, flags, header);
    p.includes = "#include \"h.h\"";
    p
}

/// Compiles `body` and expects what plain clang gives, by a normal compile for this reason.
fn assert_plain_and_same(p: &Project, body: &str, reason: &str) {
    p.body(body);
    let (_, why, ours) = p.warmcc();
    assert_eq!(why, reason, "{:?}", p.dir);
    let clangs = p.command(None, "p.o");
    assert_eq!((ours.status.code(), ours.stderr), (clangs.status.code(), clangs.stderr));
    if ours.status.success() {
        assert!(p.read("w.o") == p.read("p.o") && p.read("w.o.d") == p.read("p.o.d"), "{:?}", p.dir);
    }
}

#[test]
fn a_private_field_that_becomes_unused_still_warns() {
    let header = "#pragma once\nclass A { public: A(); int f(); private: int x; [[maybe_unused]] int y; };\n\
        class Other { public: void g(); private: int z; };\n";
    let p = project("field", &["-Wall", "-Werror"], header);
    p.warm_up();
    p.assert_warm_and_same("A::A() : x(1) {} int A::f() { return x; }");
    p.assert_warm_and_same("A::A() : x(1) {}");
    assert_plain_and_same(&p, "A::A() : x(1) {} int A::f() { return 2; }", "a private field may be unused");
}

#[test]
fn a_header_that_leaves_a_private_field_unused_is_refused() {
    let header = "#pragma once\nclass A { public: int f() { return 1; } private: int x; };\n";
    project("field-header", &["-Wall"], header).warm_up_expecting("refused at #include \"h.h\"");
    project("field-quiet", &["-Wall", "-Wno-unused-private-field"], header).warm_up();
}

#[test]
fn a_file_that_appears_during_the_build_is_noticed() {
    let slow = "#include <regex>\n#include <iostream>\n";
    let ask = "#pragma once\n#if __has_include(\"opt.h\")\ninline int v() { return 1; }\n#else\n\
        inline int v() { return 2; }\n#endif\n";
    let p = project("meanwhile", &[], &format!("{ask}{slow}"));
    p.body("int first;");
    p.warmcc();
    p.body("int second;");
    p.warmcc();
    // The first step of a build has ended once this exists.
    let deadline = Instant::now() + Duration::from_secs(300);
    let stepped = || fs::read_dir(p.dir.join("cache/pch")).unwrap().flatten().any(|d| d.path().join("p.hpp").exists());
    while !stepped() && p.finished_build().is_none() {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(2));
    }
    p.write("sub dir/opt.h", "");
    p.wait_for_builds(1);
    p.body("int g() { return v(); }");
    p.warmcc();
    p.assert_same_object();
}

#[test]
fn a_template_named_without_its_scope_keeps_its_symbol() {
    let header = "#pragma once\nnamespace n { namespace detail {\n\
        template <bool, class T> struct on {};\n\
        template <class T> struct on<true, T> { using type = T; };\n\
        template <bool B, class T> using on_t = typename on<B, T>::type;\n\
        template <class T> constexpr bool is_v = true;\n\
        template <class T> on_t<detail::is_v<T>, int> one(const T&);\n}\nusing namespace detail;\n\
        template <class U> struct box { template <class T> friend on_t<is_v<T>, int> operator==(const box&, T) \
        { return 1; } };\n}\n";
    let p = project("bare-name", &["-std=c++17"], header);
    p.warm_up();
    p.body("int g() { n::box<int> b; return n::detail::one(b); }");
    p.warmcc();
    p.assert_same_object();
}

#[test]
fn files_asked_for_through_macros_are_noticed() {
    let asking = [
        ("one", "#define HAS(x) __has_include(x)\n#define OPT \"opt.h\"\n#if HAS(OPT)\n"),
        ("two", "#define HAS_(x) __has_include(x)\n#define HAS(x) HAS_(x)\n#if HAS(\"opt.h\")\n"),
    ];
    for (name, ask) in asking {
        let header = format!(
            "#pragma once\n{ask}inline int v() {{ return 1; }}\n#else\ninline int v() {{ return 2; }}\n#endif\n"
        );
        let p = project(&format!("ask-{name}"), &[], &header);
        p.warm_up();
        p.assert_warm_and_same("int g() { return v(); }");
        p.write("sub dir/opt.h", "");
        assert_plain_and_same(&p, "int g() { return v() + 1; }", "cold, warming");
    }
}

#[test]
fn a_computed_include_finds_a_new_file() {
    let mut p = Project::new("computed", &["-Iinc"], "");
    p.includes = "#include <lib/x.h>";
    p.write("inc/lib/x.h", "#define CONFIG \"config.h\"\n#include CONFIG\ninline int v() { return V; }\n");
    p.write("inc/config.h", "#define V 2\n");
    p.warm_up();
    p.assert_warm_and_same("int g() { return v(); }");
    p.write("inc/lib/config.h", "#define V 1\n");
    assert_plain_and_same(&p, "int g() { return v() + 1; }", "cold, warming");
}

#[test]
fn a_name_outside_ascii_is_kept() {
    let mut p = Project::new("ascii", &["-Id\u{ed}r"], "");
    p.includes = "#include <n.h>";
    p.write("d\u{ed}r/n.h", "template <class T> const char* where(T) { return __builtin_FILE(); }\n");
    p.warm_up();
    p.assert_warm_and_same("const char* g() { return where(1); }");
}

#[test]
fn a_directory_link_that_moves_is_noticed() {
    let mut p = Project::new("link", &["-Ia", "-Icur", "-Ic"], "");
    p.includes = "#include <x.h>";
    p.write("a/other.h", "");
    p.write("c/x.h", "inline int v() { return 2; }\n");
    p.write("d/x.h", "inline int v() { return 1; }\n");
    symlink("a", p.dir.join("cur")).unwrap();
    p.warm_up();
    p.assert_warm_and_same("int g() { return v(); }");
    fs::remove_file(p.dir.join("cur")).unwrap();
    symlink("d", p.dir.join("cur")).unwrap();
    p.body("int g() { return v() + 1; }");
    assert_eq!(p.warmcc().0, "plain");
    p.assert_same_object();
}

#[test]
fn messages_come_in_clangs_order() {
    let header = "inline int t() { typedef int T; int unused; return 1; }\n";
    let p = project("order", &["-Wall", "-lm"], header);
    p.warm_up();
    assert_plain_and_same(&p, "int f() { typedef int T; return t(); }", "warnings in another order");
    let p = project("order-kept", &["-Wall", "-lm"], "inline int t() { int unused; return 1; }\n");
    p.warm_up();
    p.assert_warm_and_same("int f() { typedef int T; return t(); }");
}

#[test]
fn messages_are_wrapped_as_clang_does() {
    let p = project("wrap", &["-Wall", "-fmessage-length=40"], "inline int t() { int unused; return 1; }\n");
    p.warm_up();
    assert_plain_and_same(&p, "int a;", "header warnings need wrapping");
}

#[test]
fn headers_that_change_the_preprocessor_are_refused() {
    let cases = [
        ("undef", "#undef __has_builtin\n"),
        ("counter", "# undef __COUNTER__\n"),
        ("macro-warning", "#pragma clang diagnostic warning \"-Wunused-macros\"\n"),
    ];
    for (name, text) in cases {
        project(name, &["-w"], text).warm_up_expecting("refused at #include \"h.h\"");
    }
}
