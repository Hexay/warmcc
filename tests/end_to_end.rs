//! Drives the real binary with the real clang++ and compares every result with an ordinary compile.

#[allow(dead_code)]
mod common;

use common::{HEADER, Project};
use std::fs;
use std::process::Command;

#[test]
fn edits_are_warm_and_byte_identical() {
    for (name, flags) in [("o0", &["-O0"][..]), ("o2", &["-O2", "-std=c++20", "-fPIC"])] {
        let p = Project::new(name, flags, HEADER);
        p.warm_up();
        for body in [
            "int g() { return f(); }",
            "static int a = f(), b = a + f(); int* c = &b;",
            "int k = __COUNTER__; int l = __LINE__; const char* m = __FILE__;",
        ] {
            p.body(body);
            assert_eq!(p.warmcc().0, "warm");
            p.assert_same_object();
        }
    }
}

#[test]
fn header_edits_are_never_missed() {
    let p = Project::new("header", &["-O0"], HEADER);
    p.warm_up();
    p.body("int g() { return f(); }");
    assert_eq!(p.warmcc().0, "warm");
    p.write("sub dir/h.h", &HEADER.replace("return 1", "return 2"));
    assert_eq!(p.warmcc().1, "cold, warming");
    p.assert_same_object();
    assert_eq!(p.wait_for_builds(2), "done");
    p.body("int g() { return f() + 1; }");
    assert_eq!(p.warmcc().0, "warm");
    p.assert_same_object();
}

#[test]
fn errors_look_exactly_like_clangs() {
    let p = Project::new("errors", &["-O0"], HEADER);
    p.warm_up();
    p.body("int g() { return nope; }");
    let (what, why, out) = p.warmcc();
    assert_eq!((what.as_str(), why.as_str()), ("plain", "warm compile failed"));
    let plain = p.command(None, "p.o");
    assert_eq!((out.status.code(), out.stderr), (plain.status.code(), plain.stderr));
}

#[test]
fn a_new_header_that_shadows_an_old_one_is_noticed() {
    let p = Project::new("shadow", &["-O0", "-Ifirst", "-Isecond"], "#pragma once\n#include <lib/x.h>\n");
    fs::create_dir_all(p.dir.join("first")).unwrap();
    fs::create_dir_all(p.dir.join("second/lib")).unwrap();
    p.write("second/lib/x.h", "inline int x() { return 2; }\n");
    p.warm_up();
    p.body("int g() { return x(); }");
    assert_eq!(p.warmcc().0, "warm");
    fs::create_dir_all(p.dir.join("first/lib")).unwrap();
    p.write("first/lib/x.h", "inline int x() { return 1; }\n");
    assert_eq!(p.warmcc().1, "cold, warming");
    p.assert_same_object();
}

#[test]
fn headers_that_embed_the_time_are_refused() {
    for (name, flags) in [("time", &["-O0"][..]), ("time-quiet", &["-O0", "-w", "-Werror"])] {
        let p = Project::new(name, flags, "#pragma once\ninline const char* built() { return __TIME__; }\n");
        p.warm_up_expecting("refused at #include \"h.h\"");
    }
}

/// Clang 21 gets the order of these wrong when they come from a PCH.
const REORDERED: &str = "#include \"h.h\"\nint make(int);\nstruct S { int v; S(int x) : v(x) {} ~S() {} };\n\
    namespace n { int q(); }\nnamespace n { static S width(make(7)); static S area(width.v * 6); }\n";

#[test]
fn startup_code_in_the_right_order_is_kept() {
    let p = Project::new("startup", &["-O0"], &format!("{HEADER}int make();\nstatic int made = make();\n"));
    p.warm_up();
    p.body("static int mine = make() + made; int* g = &mine;");
    assert_eq!(p.warmcc().0, "warm");
    p.assert_same_object();
}

#[test]
fn a_reordering_header_is_left_out_of_the_preamble() {
    let p = Project::new("partial", &["-O0"], HEADER);
    p.write("sub dir/bad.h", REORDERED);
    let edit = |body: &str| p.write("sub dir/a.cc", &format!("#include \"h.h\"\n#include \"bad.h\"\n{body}\n"));
    edit("int a;");
    p.warmcc();
    edit("int b;");
    p.warmcc();
    assert_eq!(p.wait_for_builds(1), "partial, up to #include \"bad.h\"");
    edit("int c = n::area.v;");
    assert_eq!(p.warmcc().0, "warm");
    p.assert_same_object();
}

#[test]
fn a_file_with_only_a_reordering_header_is_refused() {
    let p = Project::new("refused", &["-O0"], REORDERED.trim_start_matches("#include \"h.h\"\n"));
    p.warm_up_expecting("refused at #include \"h.h\"");
    p.body("int g;");
    assert_eq!(p.warmcc().1, "headers refused");
    p.assert_same_object();
}

#[test]
fn a_full_cache_drops_the_oldest_preamble() {
    let mut p = Project::new("evict", &["-O0"], HEADER);
    p.max_gb = "0.000001";
    p.warm_up();
    p.write("sub dir/a.cc", "#include \"h.h\"\nint other_preamble;\n");
    assert_eq!(p.warmcc().1, "cold, warming");
    assert_eq!(p.wait_for_builds(2), "done");
    assert_eq!(fs::read_dir(p.dir.join("cache/pch")).unwrap().count(), 1);
    p.write("sub dir/a.cc", "#include \"h.h\"\nint still_warm;\n");
    assert_eq!(p.warmcc().0, "warm");
    p.assert_same_object();
}

#[test]
fn common_build_system_flags_stay_warm() {
    let cases: [(&str, &[&'static str]); 8] = [
        (
            "bazel",
            &["-no-canonical-prefixes", "-Wno-builtin-macro-redefined", "-D__DATE__=\"redacted\"", "-iquote", "."],
        ),
        ("strict", &["-O0", "-Wall", "-Wextra", "-Werror"]),
        ("modmap", &["-std=c++20", "@a.o.modmap"]),
        ("forced", &["-O0", "-include", "config.h"]),
        ("language", &["-O0", "-x", "c++"]),
        ("sanitizers", &["-O1", "-fsanitize=address,undefined"]),
        ("lto", &["-O2", "-flto=thin"]),
        ("hardened", &["-O2", "-fPIC", "-fvisibility=hidden", "-ffunction-sections", "-fno-exceptions", "-fno-rtti"]),
    ];
    for (name, flags) in cases {
        let p = Project::new(name, flags, HEADER);
        p.write("a.o.modmap", "");
        p.write("config.h", "#define CONFIGURED 1\n#include <string>\n");
        p.warm_up();
        // `to_string` may hold a lambda, whose name must first be seen in a normal compile.
        p.body("std::string g() { return std::to_string(f()); }");
        p.warmcc();
        p.assert_same_object();
        p.body("std::string g() { return std::to_string(f() + 1); }");
        assert_eq!(p.warmcc().0, "warm", "{name}");
        p.assert_same_object();
    }
}

#[test]
fn new_functions_do_not_end_reuse_with_lto() {
    for flags in [&["-O2", "-flto=thin"], &["-O0", "-flto"]] {
        let p = Project::new(&format!("lto{}", flags[0]), flags, "#include <map>\n#include <string>\nint f();\n");
        p.warm_up();
        let lambda = "inline auto size() { return [](auto x) { return int(x.size()) + f(); }; }\n";
        for i in 0..4 {
            p.body(&format!("{lambda}int g{i}(const std::string& s) {{ return size()(s) + {i}; }}\nint more_{i};"));
            let (what, why, _) = p.warmcc();
            assert!(i == 0 || what == "warm", "{flags:?} {i}: {why}");
            p.assert_same_object();
        }
    }
}

#[test]
fn a_preamble_that_stops_working_is_dropped() {
    let p = Project::new("broken", &["-O0"], HEADER);
    p.warm_up();
    let pch = fs::read_dir(p.dir.join("cache/pch")).unwrap().next().unwrap().unwrap().path().join("p.pch");
    // Of another size it would just be built again.
    fs::write(&pch, vec![b'x'; fs::metadata(&pch).unwrap().len() as usize]).unwrap();
    p.body("int g() { return f(); }");
    let (_, why, out) = p.warmcc();
    assert_eq!((why.as_str(), out.status.success(), out.stderr.is_empty()), ("warm compile failed", true, true));
    p.body("int g() { return f() + 1; }");
    assert_eq!(p.warmcc().1, "headers refused");
    p.assert_same_object();
}

#[test]
fn simultaneous_compiles_do_not_disturb_each_other() {
    let p = Project::new("race", &["-O0"], HEADER);
    p.warm_up();
    std::thread::scope(|s| {
        for i in 0..8 {
            let p = &p;
            s.spawn(move || {
                let object = format!("r{i}.o");
                let out = p.command(Some(env!("CARGO_BIN_EXE_warmcc")), &object);
                assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
            });
        }
    });
    p.command(None, "p.o");
    for i in 0..8 {
        assert!(fs::read(p.dir.join(format!("r{i}.o"))).unwrap() == fs::read(p.dir.join("p.o")).unwrap());
    }
}

#[test]
fn stats_and_clear_work() {
    let p = Project::new("stats", &["-O0"], HEADER);
    p.warm_up();
    p.body("int g;");
    p.warmcc();
    let run = |flag: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_warmcc"));
        String::from_utf8(c.arg(flag).env("WARMCC_DIR", p.dir.join("cache")).output().unwrap().stdout).unwrap()
    };
    let stats = run("--stats");
    assert!(stats.contains("1 files warm") && stats.contains("1 warm,") && stats.contains("2 normal,"), "{stats}");
    assert_eq!(run("--clear"), "cache cleared\n");
    assert!(run("--stats").contains("0 files warm"));
    p.body("int h;");
    assert_eq!(p.warmcc().1, "cold");
}
