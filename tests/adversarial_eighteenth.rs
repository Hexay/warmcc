//! Ways to break warmcc that an eighteenth review found: variables of classes with a `constexpr` destructor, of which warm
//! and plain objects disagreed about who sets them, and a cache file that was cut short.

#[allow(dead_code)]
mod common;

use common::{Project, project};
use std::fs;
use std::process::Command;

/// Compiles the same functions with warmcc and normally, links both in both orders, and compares with plain clang.
fn assert_works(name: &str, flags: &[&'static str], header: &str, call: &str) {
    let p = project(&format!("shared-{name}"), &[&["-std=c++20", "-w"], flags].concat(), header);
    // The headers may be refused.
    for first in ["int first;", "int second;"] {
        p.body(first);
        p.warmcc();
    }
    p.wait_for_builds(1);
    let main = format!(
        "#include \"h.h\"\nextern \"C\" int printf(const char*, ...);\nint k(int);\n\
        int main(int c, char**) {{ int a = k(c), b = {call}, d = k(c), e = {call}; printf(\"%d %d %d %d\", a, b, d, e); }}\n"
    );
    p.write("sub dir/main.cc", &main);
    let run = |objects: [&str; 2]| {
        let link =
            Command::new("clang++").args(&p.flags).args(objects).args(["-o", "program"]).current_dir(&p.dir).status();
        assert!(link.unwrap().success(), "{name}");
        let out = Command::new(p.dir.join("program")).output().unwrap();
        assert!(out.status.success(), "{name} {objects:?} {:?}", out.status);
        out.stdout
    };
    // The second time, warmcc knows more.
    for edit in ["", "int more;"] {
        p.body(&format!("int k(int c) {{ return {call}; }}\n{edit}"));
        assert!(p.warmcc().2.status.success(), "{name}");
        p.assert_same_object();
        for ours in [["w.o", "sub dir/main.cc"], ["sub dir/main.cc", "w.o"]] {
            assert_eq!(run(ours), run(ours.map(|o| if o == "w.o" { "p.o" } else { o })), "{name} {ours:?}");
        }
    }
}

#[test]
fn variables_with_a_constexpr_destructor_work_together() {
    let zero = "struct C { int n; constexpr C(int); constexpr ~C() {} };\n\
        inline auto get = [](int) { static C c{0}; return ++c.n; };\nconstexpr C::C(int v) : n(v) {}\n";
    let guard = "void done(int);\nstruct C { int n; constexpr C(int); constexpr ~C() { if (n) done(n); } };\n\
        inline auto get = [](int) { static C c{100}; return ++c.n; };\n\
        constexpr C::C(int v) : n(v) {}\ninline void done(int) {}\n";
    let table = "void closed(const int*);\nstruct T { const int* first; constexpr T(); constexpr ~T() { if (first) closed(first); } };\n\
        inline constexpr auto get = [](int i) -> int { static T t; return t.first[i & 1]; };\n\
        inline int values[2] = {7, 7};\nconstexpr T::T() : first(values) {}\ninline void closed(const int*) {}\n";
    let nested = "#include <vector>\nstruct Ids {\n\
        struct State { int last; std::vector<int> freed; constexpr State() : last(1000) {} };\n\
        static constexpr auto next = [](int) { static State s; return ++s.last; };\n};\n\
        inline int get(int i) { return Ids::next(i); }\n";
    let pointer = "struct C { int n = 0; int* p = nullptr; constexpr C(); constexpr ~C() { delete p; } };\n\
        inline auto get = [](int) { static C c; return ++c.n; };\nconstexpr C::C() {}\n";
    for (name, header) in [("zero", zero), ("guard", guard), ("table", table), ("nested", nested), ("pointer", pointer)]
    {
        assert_works(name, &["-O2"], header, "get(c)");
    }
    for (name, header) in [("zero-lto", zero), ("guard-lto", guard)] {
        assert_works(name, &["-O2", "-flto"], header, "get(c)");
    }
}

#[test]
fn an_entry_that_was_cut_short_is_not_used() {
    let mut p = Project::new("cut", &["-std=c++17", "-isystem", "sys"], "");
    p.includes = "#include \"h.h\"\n#include <late.h>";
    p.write("sys/late.h", "inline int late() { return 3; }\n");
    p.warm_up();
    p.assert_warm_and_same("int k() { return late(); }");
    let entries = fs::read_dir(p.dir.join("cache/entries")).unwrap().map(|e| e.unwrap().path());
    for entry in entries {
        let text = fs::read_to_string(&entry).unwrap();
        fs::write(&entry, &text[..text.find("late.h").map_or(0, |at| text[..at].rfind('\n').unwrap() + 1)]).unwrap();
    }
    p.write("sys/late.h", "inline int late() { return 4000; }\n");
    p.body("int k() { return late(); }");
    p.warmcc();
    p.assert_same_object();
}
