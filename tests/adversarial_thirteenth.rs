//! Ways to break warmcc that a thirteenth review found, most of them with generated classes.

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
fn two_classes_with_defaulted_functions() {
    let class = |name: &str| {
        format!("class {name} {{ public: {name}(int v); {name}(const {name}&); private: int f{name}_; }};\n")
    };
    let p = project("two", FLAGS, &["A", "B", "C"].map(class).concat());
    p.warm_up();
    let define =
        |name: &str| format!("{name}::{name}(int v) : f{name}_(v) {{}}\n{name}::{name}(const {name}&) = default;\n");
    assert_unused(&p, &["A", "B"].map(define).concat());
    assert_unused(&p, &["A", "B", "C"].map(define).concat());
}

#[test]
fn fields_that_only_mention_a_class_are_checked() {
    for (i, field) in [
        "std::vector<int>* const p_",
        "std::vector<int>* p_[4]",
        "void (*p_)(const std::vector<int>&)",
        "Pool<int>::Handle p_",
    ]
    .into_iter()
    .enumerate()
    {
        let header = format!(
            "#include <vector>\ntemplate <class T> struct Pool {{ Pool(); ~Pool(); struct Handle {{ int i; }}; }};\n\
            class A {{ public: A(); private: {field}; }};\n"
        );
        let p = project(&format!("mention{i}"), FLAGS, &header);
        p.warm_up();
        assert_unused(&p, "A::A() : p_{} {}");
    }
}

#[test]
fn a_friend_class_is_the_right_one_of_several() {
    let header = "#include <functional>\nclass Key; template <> struct std::hash<Key> { std::size_t operator()(const Key& k) const; };\n\
        class Key { public: explicit Key(int v) : x_(v), y_(v) {} private: friend struct std::hash<Key>; int x_; int y_; };\n\
        namespace m { class Builder { public: int g() { return 1; } }; }\n\
        namespace n { class A { public: explicit A(int v) : x_(v), z_(v) {} private: friend class Builder; int x_; int z_; }; }\n";
    let p = project("friends", FLAGS, header);
    p.warm_up();
    assert_unused(&p, "std::size_t std::hash<Key>::operator()(const Key& k) const { return k.x_; }");
    assert_unused(&p, "namespace n { class Builder { public: int g(A& a) { return a.x_; } }; }");
    p.body("std::size_t std::hash<Key>::operator()(const Key& k) const { return k.x_ + k.y_; }");
    assert_warm(&p, "used");
}

#[test]
fn a_friend_class_can_be_in_an_inline_namespace() {
    let header = "namespace lib { inline namespace v1 { template <class T> struct hash; template <> struct hash<int> {}; } }\n\
        class Key; template <> struct lib::hash<Key> { int operator()(const Key& k) const; };\n\
        class Key { public: explicit Key(int v) : x_(v), y_(v) {} private: FRIEND; int x_; int y_; };\n";
    for (i, friend) in ["friend struct lib::hash<Key>", "friend struct lib::v1::hash<Key>"].into_iter().enumerate() {
        let p = project(&format!("inline{i}"), FLAGS, &header.replace("FRIEND", friend));
        p.warm_up();
        assert_unused(&p, "int lib::hash<Key>::operator()(const Key& k) const { return k.x_; }");
    }
}

#[test]
fn functions_that_are_declared_often_or_written_oddly_count() {
    let header = "#define API(type) type\nclass A { public: explicit A(int v) : x_(v), y_(v) {} friend int len(const A&); friend int show(const A&);\n\
        private: int x_; int y_; };\nint len(const A&); int show(const A&);\ninline int len(const A& a) { return a.x_; }\n";
    let p = project("often", FLAGS, header);
    p.warm_up();
    for body in [
        "int show(const A&) { return 1; }",
        "int __attribute__((noinline)) show(const A&) { return 1; }",
        "API(int) show(const A&) { return 1; }",
        "decltype(1 + 1) show(const A&) { return 1; }",
        "int (show)(const A&) { return 1; }",
    ] {
        assert_unused(&p, body);
    }
    p.body("int g(const A& a) { return show(a) + len(a); }");
    assert_warm(&p, "calls");
}

#[test]
fn nested_classes_are_read_with_their_fields() {
    let header = "class Out { public: class In { public: In(int v) : size(v) {} int f(); private: int size; }; struct Impl; private: int more; };\n\
        struct Out::Impl { int g(); };\n";
    let p = project("inner", FLAGS, header);
    p.warm_up();
    p.body("int Out::In::f() { return size; }");
    assert_warm(&p, "used");
    assert_unused(&p, "int Out::In::f() { return size; }\nint Out::Impl::g() { return 1; }");
}

#[test]
fn friends_with_a_deduced_result_after_an_arrow_are_refused() {
    let header = "template <int N> struct Flag { friend auto get(Flag) -> auto; };\ninline int get(Flag<7>, int) { return 1; }\n";
    project("arrow", FLAGS, header).warm_up_expecting("refused at #include \"h.h\"");
}
