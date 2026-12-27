//! Ways to break warmcc that an eleventh review found.

#[allow(dead_code)]
mod common;

use common::{Project, project};
use std::fs;

const UNUSED: &str = "a private field may be unused";
const HEADER: &str = "#pragma once\n#include <string>\n#include <vector>\nnamespace n { namespace {\n\
    class Buffer { public: explicit Buffer(int limit); void add(const std::string& s); int count() const;\n\
    private: int size; std::vector<std::string> items_; class Impl; Impl* impl_; int mode_; }; } }\n";
const REST: &str = "class alignas(8) n::Buffer::Impl { public: int x; };\n\
    n::Buffer::Buffer(int limit) : size(limit), impl_(nullptr), mode_(1) {}\n\
    int n::Buffer::count() const { return mode_ + (impl_ ? 1 : 0); }\n";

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

fn assert_warm(p: &Project, change: &str) {
    let (mut what, mut why) = assert_same(p);
    // Learned from one normal compile. Which names it takes depends on the standard library.
    if why == "new symbol names" {
        (what, why) = assert_same(p);
    }
    assert_eq!(what, "warm", "{change}: {why}");
}

#[test]
fn only_a_use_of_the_field_itself_counts() {
    let p = project("itself", &["-std=c++17", "-Wall", "-Werror"], HEADER);
    p.warm_up();
    let add = |line: &str| format!("{REST}void n::Buffer::add(const std::string& s) {{ {line} items_.push_back(s); }}");
    for line in ["if (size > 3) return;", "if (int(s.size()) > size) return;", "auto f = [this] { return size; }; f();"]
    {
        p.body(&add(line));
        assert_warm(&p, line);
    }
    for line in [
        "if (s.size() > 3) return;",
        "for (auto [size, n] : std::vector<std::pair<int, int>>()) mode_ += size + n;",
        "int k = 1, size = 2; mode_ = k + size;",
        "int size(3); mode_ = size;",
        "struct Local { int size; }; mode_ = Local{1}.size;",
    ] {
        p.body(&add(line));
        assert_eq!(assert_same(&p).1, UNUSED, "{line}");
    }
}

#[test]
fn a_copied_object_does_not_use_its_fields() {
    let header = "class Pair { public: Pair(int); friend Pair operator+(const Pair&, const Pair&);\n\
        private: int left = 1; };\n";
    let p = project("copied", &["-std=c++17", "-Wall"], header);
    p.warm_up();
    p.body("Pair::Pair(int) {}\nPair operator+(const Pair& a, const Pair&) { return a; }");
    assert_eq!(assert_same(&p).1, UNUSED);
    p.body("Pair::Pair(int) {}\nPair operator+(const Pair& a, const Pair&) { return Pair(a.left); }");
    assert_warm(&p, "");
}

#[test]
fn headers_after_the_first_ones_do_not_use_fields() {
    let p = project("later", &["-std=c++17", "-Wall"], "class A { public: A(); private: int size; };\n");
    p.write("sub dir/later.h", "inline int longer(const char* s, int size) { return s[size]; }\n");
    p.warm_up();
    p.body("int before;\n#include \"later.h\"\nA::A() : size(1) {}");
    assert_eq!(assert_same(&p).1, UNUSED);
}

/// warmcc starts with the files that the last compile read.
#[test]
fn other_headers_after_the_first_ones_are_noticed() {
    let first = "class A { public: A(); int get(); private: int size; };\n";
    let p = project("others", &["-std=c++17", "-Wall"], first);
    p.write("sub dir/uses.h", "int A::get() { return size; }\n");
    p.write("sub dir/drops.h", "int A::get() { return 1; }\n");
    p.warm_up();
    for round in 0..2 {
        p.body(&format!("int n{round};\n#include \"uses.h\"\nA::A() : size(1) {{}}"));
        assert_warm(&p, "");
        assert_warm(&p, "");
        p.body(&format!("int n{round};\n#include \"drops.h\"\nA::A() : size(1) {{}}"));
        assert_eq!(assert_same(&p).1, UNUSED);
    }
    p.write("sub dir/drops.h", "int A::get() { return size; }\n");
    assert_warm(&p, "");
}

#[test]
fn only_friends_that_a_template_can_define_are_refused() {
    let stateful = "template <int N> struct Flag { friend constexpr auto get(Flag); };\n\
        template <int N> struct Set { friend constexpr auto get(Flag<N>) { return 1; } };\n\
        struct Config { int v; int get() const { return v; } };\n";
    project("stateful", &["-std=c++20"], stateful).warm_up_expecting("refused at #include \"h.h\"");
    let ordinary = "struct Time { int t; friend constexpr bool operator<(Time a, Time b); friend constexpr int raw(const Time& t); };\n\
        constexpr bool operator<(Time a, Time b) { return a.t < b.t; }\n\
        template <class T = int> constexpr int other(T) { return 1; }\n\
        __attribute__((unused)) constexpr int raw(const Time& t) { return t.t; }\n";
    project("ordinary", &["-std=c++20"], ordinary).warm_up();
}

#[test]
fn damage_that_keeps_the_size_is_noticed() {
    let p = project("zeros", &["-std=c++17", "-Wall"], HEADER);
    p.warm_up();
    let dir = fs::read_dir(p.dir.join("cache/pch")).unwrap().next().unwrap().unwrap().path();
    let len = fs::metadata(dir.join("fields")).unwrap().len();
    assert!(len > 0);
    fs::write(dir.join("fields"), vec![0; len as usize]).unwrap();
    p.body("int again;");
    assert_eq!(assert_same(&p).1, "cold, warming");
}

#[test]
fn classes_that_are_hard_to_print_are_read_too() {
    let header = "namespace n { class Flag final { public: Flag(int); int get() const; private: int value; int size; };\n\
        class User { friend class Flag; };\n\
        class Outer { public: Outer(); class Inner final { public: Inner(); int get(); private: int count; }; }; }\n";
    let p = project("hidden", &["-std=c++17", "-Wall"], header);
    p.warm_up();
    let flag =
        |get: &str| format!("n::Flag::Flag(int v) : value(v), size(v) {{}}\nint n::Flag::get() const {{ {get} }}\n");
    let inner =
        |get: &str| format!("n::Outer::Inner::Inner() : count(1) {{}}\nint n::Outer::Inner::get() {{ {get} }}\n");
    p.body(&(flag("return value + size;") + "n::Outer::Outer() {}\n" + &inner("return count;")));
    assert_warm(&p, "");
    p.body(
        &("class Late { friend class n::Flag; };\nnamespace n { class Flag; }\n".to_owned()
            + &flag("return value + size;")),
    );
    assert_warm(&p, "");
    p.body(&flag("return value;"));
    assert_eq!(assert_same(&p).1, UNUSED);
    p.body(&inner("return 1;"));
    assert_eq!(assert_same(&p).1, UNUSED);
}

#[test]
fn fields_that_clang_has_not_loaded_are_read_too() {
    let header = "#include <array>\nnamespace n { class Builder { public: void build(int v); int size() const { return size_; }\n\
        private: int size_ = 0; std::array<char, 9> data{}; int kind; };\n\
        class Copied { public: void set(int v); private: int value; int other; };\n\
        inline Copied twice(const Copied& c) { return c; } }\n";
    let p = project("loaded", &["-std=c++17", "-Wall"], header);
    p.warm_up();
    p.body("void n::Builder::build(int v) { data[0] = v; kind = v; }");
    assert_warm(&p, "");
    p.body("void n::Builder::build(int v) { data[0] = v; }");
    assert_eq!(assert_same(&p).1, UNUSED);
    p.body("void n::Copied::set(int v) { value = v; other = v; }");
    assert_warm(&p, "");
    p.body("void n::Copied::set(int v) { value = v; }");
    assert_eq!(assert_same(&p).1, UNUSED);
}
