//! Ways to break warmcc that a fifteenth review found: other code for functions whose constants are known too late.

#[allow(dead_code)]
mod common;

use common::{Project, assert_plain_and_same, project};
use std::process::Command;

const DEFINES: &str = "defines a constant that headers use";

/// Leaves a finished background build behind, and expects that it did not keep the headers.
fn refused(name: &str, flags: &[&'static str], header: &str) -> Project {
    let p = project(name, flags, header);
    p.body("int first;");
    p.warmcc();
    p.body("int second;");
    p.warmcc();
    let outcome = p.wait_for_builds(1);
    assert!(outcome.starts_with("refused"), "{name}: {outcome}");
    p
}

const POOL: &str = "class Pool { public: static const int& clamp(const int& n) { static const int limit = most(); return n < limit ? n : limit; }\n\
    private: static constexpr int most() { return 100; } };\n";

#[test]
fn objects_of_both_kinds_work_together() {
    for level in ["-O0", "-O1", "-O2", "-Os"] {
        let p = refused(&format!("mixed{level}"), &["-std=c++17", level], POOL);
        p.write("sub dir/main.cc", "#include \"h.h\"\nint k(int);\nint main(int c, char**) { return k(c + 200) == 100 && Pool::clamp(c + 300) == 100 ? 0 : 1; }\n");
        p.body("int k(int n) { return Pool::clamp(n); }");
        assert!(p.warmcc().2.status.success());
        p.assert_same_object();
        for order in [["w.o", "main.cc"], ["main.cc", "w.o"]] {
            let place = |f: &str| p.dir.join(if f == "w.o" { "w.o".into() } else { format!("sub dir/{f}") });
            let program = p.dir.join("program");
            let mut link = Command::new("clang++");
            link.args(["-std=c++17", level]).args(order.map(place)).arg("-o").arg(&program);
            assert!(link.status().unwrap().success());
            assert_eq!(Command::new(&program).status().unwrap().code(), Some(0), "{level} {order:?}");
        }
    }
}

#[test]
fn initializers_that_are_known_later_are_noticed() {
    for (i, header) in [
        "struct P { int f(int a) const { const bool fast = isFast(); if (fast) return a; return a + 1; } static constexpr bool isFast() { return true; } };",
        "template <int N> constexpr int lim();\ninline int g(int a) { const int n = lim<3>(); return a + n; }\ntemplate <int N> constexpr int lim() { return N; }",
        "constexpr int most();\ninline const int& top() { static const int n = most(); return n; }\nconstexpr int most() { return 7; }",
    ]
    .iter()
    .enumerate()
    {
        let p = refused(&format!("later{i}"), &["-std=c++17"], header);
        p.body("int third;");
        assert!(p.warmcc().2.status.success());
        p.assert_same_object();
    }
}

#[test]
fn constants_are_known_by_their_symbols() {
    let header = "struct Size { int max; };\nextern const Size kSize;\nextern const int k\u{e4};\n\
        inline int most() { const int n = kSize.max; return n; }\ninline int other() { const int n = k\u{e4}; return n; }\n\
        extern const int kMax; inline int full() { const int n = kMax; return n; }\n";
    let p = project("symbols", &["-std=c++17"], header);
    p.warm_up();
    p.assert_warm_and_same("int k() { return most() + other() + full(); }");
    p.assert_warm_and_same("struct Local { int kMax; }; int k(Local l) { return l.kMax; }");
    for body in [
        "constexpr Size kSize{4}; int k() { return most(); }",
        "const int k\u{e4} = 4; int k() { return other(); }",
        "int z;\n#define DEFINE(name) const int name = 4\nDEFINE(kMax); int k() { return full(); }",
    ] {
        assert_plain_and_same(&p, body, DEFINES);
    }
}

#[test]
fn a_macro_can_name_the_class() {
    let header = "#define SELF Wid\nclass Wid { public: Wid(); int get(); private: int count_; };\n";
    for (i, body) in ["SELF::SELF() {} int SELF::get() { return 1; }", "Wid::Wid() {} int SELF::get() { return 1; }"]
        .iter()
        .enumerate()
    {
        let p = project(&format!("self{i}"), &["-std=c++17", "-Wall"], header);
        p.warm_up();
        assert_plain_and_same(&p, body, "a private field may be unused");
    }
}

#[test]
fn symbols_of_the_c_library_are_not_assembly() {
    let p = project("renamed", &["-flto", "-O2"], "#include <cstdio>\n#include <cstdlib>\n#include <cwchar>\n");
    p.warm_up();
}

#[cfg(target_arch = "x86_64")]
#[test]
fn intrinsics_that_do_not_compile_unused_are_left_out() {
    let header = "#include <immintrin.h>\ninline __m128i sum(__m128i a, __m128i b) { return _mm_add_epi32(a, b); }\n";
    let p = project("intrinsics", &["-O2", "-march=sapphirerapids", "-fcolor-diagnostics"], header);
    p.warm_up();
    p.assert_warm_and_same("__m128i k(__m128i a) { return sum(a, a); }");
}
