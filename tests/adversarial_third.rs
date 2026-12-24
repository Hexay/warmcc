//! Ways to break warmcc that a third review found.

#[allow(dead_code)]
mod common;

use common::{Project, assert_plain_and_same, project};
use std::fs;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

#[test]
fn attributes_that_clang_forgets_are_refused() {
    let section = if cfg!(target_os = "macos") { "__DATA,mine" } else { "mine" };
    let headers = [
        format!("inline __attribute__((section(\"{section}\"))) int x = 4;\n"),
        "static const int tag __attribute__((type_tag_for_datatype(mpi, int))) = 1;\n".to_owned(),
    ];
    for (i, header) in headers.iter().enumerate() {
        project(&format!("attribute-{i}"), &[], header).warm_up_expecting("refused at #include \"h.h\"");
    }
    let code = if cfg!(target_os = "macos") { "__TEXT,hot" } else { "hot" };
    let header = format!("inline __attribute__((noinline)) int f();\nint h() __attribute__((section(\"{code}\")));\n");
    let p = project("attribute-function", &[], &header);
    p.warm_up();
    p.assert_warm_and_same("int h() { return 1; }");
    // Clang rejects this, as functions are there.
    let clash = format!("__attribute__((section(\"{code}\"))) int x = 1;");
    assert_plain_and_same(&p, &clash, "uses a name that a header marks");
}

/// Presses Ctrl-C at 30 different times and counts the compiles that leave a temporary file.
fn left_by_ctrl_c(p: &Project, program: &str, first: &[&str]) -> usize {
    let interrupt = |i: u64| {
        let mut child = Command::new(program)
            .args(first)
            .args(["-c", "sub dir/a.cc", "-o", "left.o"])
            .current_dir(&p.dir)
            .env("WARMCC_DIR", p.dir.join("cache"))
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        sleep(Duration::from_millis(40 + 5 * i));
        // As Ctrl-C does, this reaches every process.
        let _ = Command::new("kill").args(["-INT", "--", &format!("-{}", child.id())]).stderr(Stdio::null()).status();
        child.wait().unwrap();
        let files = fs::read_dir(&p.dir).unwrap().filter_map(|f| f.unwrap().file_name().into_string().ok());
        let left: Vec<_> = files.filter(|f| f.starts_with("left") && f != "left.o").collect();
        left.iter().for_each(|f| fs::remove_file(p.dir.join(f)).unwrap());
        !left.is_empty()
    };
    (0..30).filter(|i| interrupt(*i)).count()
}

#[test]
fn an_interrupted_compile_leaves_nothing_behind() {
    let p = project("interrupted", &[], "#pragma once\n#include <string>\n#include <vector>\n");
    p.body("int g() { return 1; }");
    let clangs = left_by_ctrl_c(&p, "clang++", &[]);
    let ours = left_by_ctrl_c(&p, env!("CARGO_BIN_EXE_warmcc"), &["clang++"]);
    // Clang itself now and then leaves one. When warmcc sent a second signal at once, it was about ten.
    assert!(ours <= clangs + 4, "{ours} of 30, and {clangs} with plain clang");
}

#[test]
fn a_field_with_an_active_initializer_is_checked() {
    for (name, constructor) in [("none", ""), ("default", "A() = default;")] {
        let header = format!("class A {{ int* x = new int(1); public: {constructor} int f(); }};\n");
        let p = project(&format!("active-{name}"), &["-Wall"], &header);
        p.warm_up();
        p.assert_warm_and_same("int g() { return 1; }");
        assert_plain_and_same(&p, "int A::f() { return 2; }", "a private field may be unused");
    }
    let written = project("active-written", &["-Wall"], "class A { int* x = new int(1); public: A() {} int f(); };\n");
    written.warm_up();
    written.assert_warm_and_same("int A::f() { return 2; }");
}

#[test]
fn a_header_that_never_works_out_is_not_tried_every_time() {
    let p = project("in-vain", &["-Wall"], "inline int h() { int unused; return 0; }\n");
    p.warm_up();
    let body = |i: i32| format!("#pragma message \"hello\"\nint g() {{ return {i}; }}");
    for i in 0..3 {
        assert_plain_and_same(&p, &body(i), "warnings would read differently");
    }
    assert_plain_and_same(&p, &body(3), "discarded too often");
    // 4 to 7 are skipped, and then one tries again and finds the cause gone.
    for i in 4..8 {
        assert_plain_and_same(&p, &body(i), "discarded too often");
    }
    p.assert_warm_and_same("int g() { return 9; }");
    p.assert_warm_and_same("int g() { return 10; }");
}
