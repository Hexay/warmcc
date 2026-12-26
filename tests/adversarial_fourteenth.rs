//! Ways to break warmcc that a fourteenth review found: constants, instantiated friends and macros.

#[allow(dead_code)]
mod common;

use common::{Project, project};

const UNUSED: &str = "a private field may be unused";
const FLAGS: &[&str] = &["-std=c++20", "-Wall", "-Werror"];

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

fn assert_unused(p: &Project, body: &str) {
    p.body(body);
    assert_eq!(assert_same(p).1, UNUSED, "{body}");
}

#[test]
fn constants_that_the_source_defines_change_functions_of_headers() {
    let header = "extern const int kMax; class Pool { public: static const int kSize; bool full() const { const int n = kSize; return n_ >= n; } int n_ = 0; };\n\
        inline bool full(int n) { const int max = kMax; return n >= max; }\nconstexpr int twice(int);\ninline int four() { const int n = twice(2); return n; }\n";
    let p = project("constant", &["-std=c++17"], header);
    p.warm_up();
    p.body("bool k(int a) { return full(a) || a == kMax; }");
    assert_warm(&p, "use");
    for body in [
        "const int kMax = 4; bool k(int a) { return full(a); }",
        "const int Pool::kSize{4}; bool k(Pool& p) { return p.full(); }",
        "constexpr int twice(int a) { return a * 2; } int k() { return four(); }",
    ] {
        p.body(body);
        assert_eq!(assert_same(&p).1, "defines a constant that headers use", "{body}");
    }
}

#[test]
fn a_friend_can_be_complete_once_a_template_is_filled_in() {
    let template = "template <class T> struct Access { static T& get() { static T t; return t; } };\n\
        template <class T> int peek(const T&) { return 1; }\nclass D { public: ~D(); operator int() const; };\n";
    for (i, (friend, body)) in [
        ("friend struct Access<A>;", "int k() { return Access<A>::get().f(); }"),
        ("friend int peek<>(const A&);", "int k(const A& a) { return peek(a); }"),
        ("friend D::~D();", "D::~D() {}"),
        ("friend D::operator int() const;", "D::operator int() const { return 1; }"),
    ]
    .into_iter()
    .enumerate()
    {
        let class = format!(
            "class A {{ public: A() : x_(0) {{}} int f() const {{ return 1; }} private: {friend} int x_; }};\n"
        );
        let p = project(&format!("filled{i}"), FLAGS, &format!("{template}{class}"));
        p.warm_up();
        assert_unused(&p, body);
    }
}

#[test]
fn macros_can_hide_what_completes_a_class() {
    let header = "#define FINAL final\n#define SELF A::\n#define GET(C, f) int C::f() { return 1; }\nclass A { public: A(int v); int f(); private: int count_; };\n\
        struct D { struct Impl; };\n\
        class B { public: B(int v) : b_(v) {} private: friend struct D::Impl; int b_; };\n";
    let p = project("macros", FLAGS, header);
    p.warm_up();
    let make = "A::A(int v) : count_(v) {}\n";
    for body in [
        "struct D::Impl FINAL { int z; };".to_owned(),
        format!("{make}#define NONE ()\nint A::f NONE {{ return 1; }}"),
        format!("{make}GET(A, f)"),
        format!("{make}#define MAKE(C) int C::f() {{ return 1; }}\nMAKE(A)"),
        format!("{make}int SELF f() {{ return 1; }}"),
        format!("{make}int A::f [[gnu::cold]] () {{ return 1; }}"),
        format!("{make}int A::f() {{ int (count_)(2); return count_; }}"),
        format!(
            "{make}int A::f() {{ return 1; }}\n#define FIELD(n) int n##_;\nstruct Z {{ FIELD(count) int k() {{ return count_; }} }};"
        ),
    ] {
        assert_unused(&p, &body);
    }
}

#[test]
fn assembly_is_not_reused_for_link_time_optimization() {
    let header = "template <class T> void keep(T& v) { asm volatile(\"\" : : \"m\"(v) : \"memory\"); }\n";
    let p = project("asm", &["-flto", "-O2"], header);
    p.body("int first;");
    assert_same(&p);
    p.body("int second;");
    assert_same(&p);
    p.wait_for_builds(1);
    p.body("void k(int a) { keep(a); }");
    assert_ne!(assert_same(&p).0, "warm");
}
