//! Ways to break warmcc that a twelfth review found.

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
fn functions_defaulted_in_the_source_do_not_use_fields() {
    let header = "class A { public: A(int v); A(const A&); A& operator=(A&&); private: int height_; };\n";
    let p = project("defaulted", FLAGS, header);
    p.warm_up();
    let rest = "A::A(int v) : height_(v) {}\n";
    assert_unused(&p, &format!("{rest}A::A(const A&) = default;\nA& A::operator=(A&&) = default;"));
    assert_unused(&p, &format!("{rest}A::A(const A&) {{}}\nA& A::operator=(A&&) = default;"));
}

#[test]
fn friends_can_be_defined_with_their_full_name() {
    let header = "#include <ostream>\nnamespace n { class A; class B { public: int g(A&); }; template <class T> int peek(const T&);\n\
        class A { public: explicit A(int v) : x_(v), height_(v) {} private: friend FRIEND; int x_; int height_; };\n\
        std::ostream& operator<<(std::ostream& o, const A& a); void reset(A& a); }\n";
    for (i, (friend, body)) in [
        ("void reset(A& a)", "void n::reset(A& a) { a.x_ = 0; }"),
        (
            "std::ostream& operator<<(std::ostream& o, const A& a)",
            "std::ostream& n::operator<<(std::ostream& o, const A& a) { return o << a.x_; }",
        ),
        ("int peek<A>(const A&)", "template <> int n::peek<n::A>(const A& a) { return a.x_; }"),
        ("int B::g(A&)", "int n::B::g(A& a) { return a.x_; }"),
    ]
    .into_iter()
    .enumerate()
    {
        let p = project(&format!("friend{i}"), FLAGS, &header.replace("FRIEND", friend));
        p.warm_up();
        assert_unused(&p, body);
    }
}

#[test]
fn another_thing_with_the_name_of_a_field_is_no_use() {
    let header = "class A { public: A(int v); int f(int v); private: int height_; int width_; };\n\
        class B { public: static int inc(); private: static int height_; };\n\
        template <class T> class C { public: T get() const { return width_; } private: T width_{}; };\n";
    let p = project("other", FLAGS, header);
    p.warm_up();
    let rest = "A::A(int v) : height_(v), width_(v) {}\n";
    p.body(&format!("{rest}int A::f(int v) {{ return v + height_ + width_; }}"));
    assert_warm(&p, "both used");
    let f = |what: &str| format!("{rest}int A::f(int v) {{ return v + width_; }}\n{what}");
    assert_unused(&p, &f("int B::height_;\nint B::inc() { return ++height_; }"));
    assert_unused(&p, &f("struct Box { int depth_, height_; int area() { return depth_ * height_; } };"));
    assert_unused(&p, &f("enum { height_ = 3 }; int g() { return height_; }"));
}

#[test]
fn classes_in_nested_namespaces_and_specializations_are_read() {
    let class =
        |name: &str| format!("class {name} {{ public: {name}(int v); int get(); private: int name_; int id; }};\n");
    let header = format!(
        "namespace a::b {{ {}{} }}\nnamespace a::b::inline v1 {{ {} }}\n\
        template <class T> class S; template <> class S<int> {{ public: int get(); private: int size; }};\n",
        class("One"),
        class("Two"),
        class("Three")
    );
    let p = project("nested", FLAGS, &header);
    p.warm_up();
    let define = |name: &str| {
        format!("a::b::{name}::{name}(int v) : name_(v), id(v) {{}} int a::b::{name}::get() {{ return name_ + id; }}\n")
    };
    p.body(&["One", "Two", "Three"].map(define).concat());
    assert_warm(&p, "three classes");
    p.body("int S<int>::get() { return size; }");
    assert_warm(&p, "specialization");
    assert_unused(&p, "int S<int>::get() { return 1; }");
    assert_unused(&p, &(define("One") + &define("Two").replace("+ id", "")));
}

#[test]
fn a_friend_can_be_constexpr_before_the_word() {
    let header = "template <int N> struct Slot { constexpr friend int slot(Slot); };\n\
        template <int N> struct Fill { friend constexpr int slot(Slot<N>) { return N; } static constexpr int value = N; };\n";
    project("order", &["-std=c++20"], header).warm_up_expecting("refused at #include \"h.h\"");
}

#[test]
fn other_operators_and_calls_do_not_define_a_friend() {
    let header = "#include <iosfwd>\n#include <utility>\nclass Money { public: explicit Money(int c) : cents_(c) {}\n\
        friend std::ostream& operator<<(std::ostream& o, const Money& m); private: int cents_; };\n\
        class Bag { public: Bag() {} friend void swap(Bag&, Bag&) noexcept; private: int size_ = 0; };\n";
    let p = project("operators", FLAGS, header);
    p.warm_up();
    p.body("struct V { int x; }; V operator+(V a, V b) { return {a.x + b.x}; } void f(int& a, int& b) { std::swap(a, b); }");
    assert_warm(&p, "others");
    assert_unused(&p, "void swap(Bag&, Bag&) noexcept {}");
    assert_unused(&p, "std::ostream& operator << (std::ostream& o, const Money&) { return o; }");
}
