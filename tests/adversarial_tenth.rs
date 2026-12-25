//! Ways to break warmcc that a tenth review found.

#[allow(dead_code)]
mod common;

use common::{Project, project};
use std::fs;

const QUEUE: &str = "#pragma once\n#include <cassert>\nclass Queue { public: Queue(int limit); int push(int v);\n\
    private: int limit_; int count_ = 0; };\n";

/// Clang's messages, exit status and object must be the same, whatever warmcc does.
fn assert_same(p: &Project) -> (String, String) {
    let ((what, why, ours), clangs) = (p.warmcc(), p.command(None, "p.o"));
    let texts = [&ours, &clangs].map(|o| String::from_utf8_lossy(&o.stderr).into_owned());
    assert_eq!((ours.status.code(), &texts[0]), (clangs.status.code(), &texts[1]), "{what} {why}");
    if clangs.status.success() {
        p.assert_same_object();
    }
    (what, why)
}

#[test]
fn a_field_that_only_unread_text_names_is_unused() {
    let p = project("unread", &["-std=c++17", "-Wall", "-Werror", "-O2", "-DNDEBUG"], QUEUE);
    p.warm_up();
    let push = |line: &str| {
        format!(
            "Queue::Queue(int limit) : limit_(limit) {{}}\nint Queue::push(int v) {{\n{line}\nreturn count_ += v; }}"
        )
    };
    for line in ["if (v > limit_) return 0;", "assert(v); v += limit_;"] {
        p.body(&push(line));
        assert_eq!(assert_same(&p).0, "warm", "{line}");
    }
    for line in ["assert(count_ < limit_);", "#ifdef TRACE\nv += limit_;\n#endif", "if (\"limit_\"[0] == v) return 0;"]
    {
        p.body(&push(line));
        assert_eq!(assert_same(&p).1, "a private field may be unused", "{line}");
    }
    let p = project("read", &["-std=c++17", "-Wall", "-Werror", "-O2"], QUEUE);
    p.warm_up();
    p.body(&push("assert(count_ < limit_);"));
    assert_eq!(assert_same(&p).0, "warm");
}

#[test]
fn a_field_that_a_parameter_hides_is_unused() {
    let header = "#pragma once\nclass Point { public: Point(int x); int get() const; private: int x; int y; };\n";
    let p = project("hides", &["-std=c++17", "-Wall"], header);
    p.warm_up();
    p.body("Point::Point(int x) : x(x), y(x + 1) {}\nint Point::get() const { return y; }");
    assert_eq!(assert_same(&p).1, "a private field may be unused");
    p.body("Point::Point(int x) : x(x), y(x + 1) {}\nint Point::get() const { return y * x; }");
    assert_eq!(assert_same(&p).0, "warm");
}

#[test]
fn headers_that_let_a_body_change_a_concept_are_refused() {
    let header = "template <int N> struct Flag { friend constexpr auto get(Flag); };\n\
        template <int N> struct Set { friend constexpr auto get(Flag<N>) { return 1; } };\n\
        template <class T> concept IsSet = requires(T t) { get(t); };\n\
        inline bool before() { return IsSet<Flag<1>>; }\n";
    project("later", &["-std=c++20"], header).warm_up_expecting("refused at #include \"h.h\"");
}

#[test]
fn coloured_messages_name_headers_as_clang_does() {
    let mut p = project("coloured", &["-Iinc", "-fcolor-diagnostics"], "");
    p.write("inc/n.h", "#pragma once\n[[deprecated]] int old(int);\n");
    p.includes = "#include <n.h>";
    p.warm_up();
    p.body("int f() { return old(1); }");
    let text = |o: std::process::Output| String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(!text(p.warmcc().2).contains(&format!("{}/inc/n.h", p.dir.display())));
}

#[test]
fn a_damaged_cache_is_built_again() {
    let p = project("damaged", &["-std=c++17", "-Wall"], QUEUE);
    p.warm_up();
    let dir = fs::read_dir(p.dir.join("cache/pch")).unwrap().next().unwrap().unwrap().path();
    fs::write(dir.join("fields"), "").unwrap();
    p.body("Queue::Queue(int limit) : limit_(limit) {}\nint Queue::push(int v) { return count_ += v; }");
    assert_eq!(assert_same(&p).1, "cold, warming");
    p.wait_for_builds(2);
    p.body("int again;");
    assert_eq!(assert_same(&p).0, "warm");
}
