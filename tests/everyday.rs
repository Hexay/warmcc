//! What a review of everyday use found: files that appear where warmcc did not look, and many files edited at once.

#[allow(dead_code)]
mod common;

use common::{assert_plain_and_same, project};
use std::fs;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

const BODY: &str = "int k() { return HAS_IT; }";
const ANSWER: &str = "#define HAS_IT 1\n#else\n#define HAS_IT 0\n#endif\n";

#[test]
fn a_new_framework_is_noticed() {
    let p = project("framework", &["-F", "F"], &format!("#if __has_include(<Audio/audio.h>)\n{ANSWER}"));
    p.warm_up();
    p.assert_warm_and_same(BODY);
    p.write("F/Audio.framework/Headers/audio.h", "");
    assert_plain_and_same(&p, BODY, "cold, warming");
}

#[test]
fn a_framework_found_earlier_is_noticed() {
    let p = project("framework-first", &["-F", "A", "-F", "B"], "#include <Foo/h.h>\n");
    p.write("B/Foo.framework/Headers/h.h", "#define HAS_IT 2\n");
    p.warm_up();
    p.assert_warm_and_same(BODY);
    p.write("A/Foo.framework/Headers/h.h", "#define HAS_IT 3\n");
    assert_plain_and_same(&p, BODY, "cold, warming");
}

#[test]
fn a_new_file_is_noticed_under_a_name_with_a_macro_inside() {
    let board = "#define BOARD uno\n#define CONFIG <conf/BOARD.h>\n#if __has_include(CONFIG)\n";
    // As in fmt, with glibc's `#define fcntl fcntl64`.
    let posix = "#include <fcntl.h>\n#define fcntl fcntl64\n#define HAS(x) __has_include(x)\n#if HAS(<conf/fcntl.h>)\n";
    for (name, question, file) in [("board", board, "uno.h"), ("posix", posix, "fcntl64.h")] {
        let p = project(name, &["-Iinc"], &format!("{question}{ANSWER}"));
        p.write("inc/conf/other.h", "");
        p.warm_up();
        p.assert_warm_and_same(BODY);
        p.write(&format!("inc/conf/{file}"), "");
        assert_plain_and_same(&p, BODY, "cold, warming");
    }
}

#[test]
fn a_waiting_build_ends_with_the_cache() {
    let dir = std::env::temp_dir().join(format!("warmcc-e2e-{}-waiting", std::process::id()));
    let slots = dir.join("cache/slots");
    fs::create_dir_all(&slots).unwrap();
    let running = fs::File::create(slots.join("0")).unwrap();
    running.lock().unwrap();
    let source = format!("waiting-{}.cc", std::process::id());
    for body in ["int first;", "int second;"] {
        fs::write(dir.join(&source), format!("#include <cstddef>\n{body}\n")).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_warmcc"));
        c.args(["clang++", "-c", &source]).current_dir(&dir).env("WARMCC_JOBS", "1");
        assert!(c.env("WARMCC_DIR", dir.join("cache")).status().unwrap().success());
    }
    let waits = || Command::new("pgrep").args(["-f", &source]).output().unwrap().status.success();
    sleep(Duration::from_millis(500));
    assert!(waits());
    fs::remove_dir_all(&dir).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while waits() {
        assert!(Instant::now() < deadline, "still waiting");
        sleep(Duration::from_millis(100));
    }
}

#[test]
fn files_edited_together_are_all_warm_the_next_time() {
    let dir = std::env::temp_dir().join(format!("warmcc-e2e-{}-together", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("h.h"), "inline int f() { return 1; }\n").unwrap();
    let log = || fs::read_to_string(dir.join("log")).unwrap_or_default();
    let compile_all = |edit: &str| {
        for i in 0..6 {
            let name = format!("{i}.cc");
            fs::write(dir.join(&name), format!("#include \"h.h\"\nint k{i}() {{ return f(); }}\n{edit}\n")).unwrap();
            let mut c = Command::new(env!("CARGO_BIN_EXE_warmcc"));
            c.args(["clang++", "-c", &name]).current_dir(&dir).env("WARMCC_JOBS", "1");
            c.env("WARMCC_DIR", dir.join("cache")).env("WARMCC_LOG", dir.join("log"));
            assert!(c.status().unwrap().success());
        }
    };
    let count = |start: &str| log().lines().filter(|l| l.starts_with(start)).count();
    let wait_for = |builds: usize| {
        let deadline = Instant::now() + Duration::from_secs(300);
        while count("build\t") < builds {
            assert!(Instant::now() < deadline, "{}", log());
            sleep(Duration::from_millis(50));
        }
    };
    sleep(Duration::from_millis(20));
    compile_all("int first;");
    compile_all("int second;");
    wait_for(6);
    compile_all("int third;");
    assert_eq!(count("warm\t"), 6, "{}", log());
    fs::remove_dir_all(&dir).unwrap();
}

/// Otherwise they slow down the build that someone waits for.
#[test]
fn background_builds_wait_until_no_compile_runs() {
    let dir = std::env::temp_dir().join(format!("warmcc-e2e-{}-quiet", std::process::id()));
    fs::create_dir_all(dir.join("cache/slots")).unwrap();
    fs::write(dir.join("h.h"), "inline int f() { return 1; }\n").unwrap();
    let compile = |edit: &str| {
        fs::write(dir.join("a.cc"), format!("#include \"h.h\"\nint k() {{ return f(); }}\n{edit}\n")).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_warmcc"));
        c.args(["clang++", "-c", "a.cc"]).current_dir(&dir).env("WARMCC_WAIT", "0.3");
        c.env("WARMCC_DIR", dir.join("cache")).env("WARMCC_LOG", dir.join("log"));
        assert!(c.status().unwrap().success());
    };
    let built = || fs::read_to_string(dir.join("log")).unwrap().contains("build\t");
    compile("int first;");
    let other = fs::File::open(dir.join("cache/slots/compiling")).unwrap();
    other.lock_shared().unwrap();
    compile("int second;");
    sleep(Duration::from_millis(1500));
    assert!(!built());
    drop(other);
    let deadline = Instant::now() + Duration::from_secs(300);
    while !built() {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(50));
    }
    let _ = fs::remove_dir_all(dir);
}
