//! Ways to break warmcc that a seventh review found: all change the answer of a concept.

#[allow(dead_code)]
mod common;

use common::{assert_plain_and_same, project};

const CHANGES_ANSWER: &str = "changes the answer of a concept";
const CPP20: &[&str] = &["-std=c++20"];

/// Asks whether a `Point` can be printed.
const ASKS: &str = "struct Out { };
template <class T> concept Printable = requires(Out& o, const T& t) { o << t; };
template <class T> int show(const T&) { return 1; }
template <Printable T> int show(const T&) { return 2; }
namespace geo { struct Point { int x; }; }
inline int early() { return show(geo::Point{0}); }
";
const SHOWS: &str = "int g() { return show(geo::Point{1}); }";

#[test]
fn headers_that_change_an_answer_among_themselves_are_not_reused_together() {
    let mut p = project("among-headers", CPP20, ASKS);
    p.write("sub dir/later.h", "namespace geo { inline Out& operator<<(Out& o, const Point&) { return o; } }\n");
    p.includes = "#include \"h.h\"\n#include \"later.h\"";
    p.warm_up_expecting("partial, up to #include \"later.h\"");
    assert_plain_and_same(&p, SHOWS, CHANGES_ANSWER);
}

#[test]
fn a_change_is_noticed_however_it_is_written() {
    let p = project("spellings", CPP20, ASKS);
    p.warm_up();
    let operators = [
        "namespace geo { [[deprecated(\"old\")]] Out& operator<<(Out& o, const Point&) { return o; } }",
        "namespace geo { template <class T, class = int> Out& operator<<(Out& o, const T&) { return o; } }",
        "namespace geo { template <class T> requires requires(T t) { t.x; } Out& operator<<(Out& o, const T&) { return o; } }",
        "#define PRINTS(T) Out& operator<<(Out& o, const T&) { return o; }\nnamespace geo { PRINTS(Point) }",
        "namespace geo { struct Any { template <class T> Any(T); }; Out& operator<<(Out&, Any); }",
    ];
    // After three in a row warmcc would wait before it tries again.
    for operator in operators {
        assert_plain_and_same(&p, &format!("int first;\n{operator}\n{SHOWS}"), CHANGES_ANSWER);
        p.assert_warm_and_same(SHOWS);
    }
}

#[test]
fn a_clause_without_a_concept_is_asked_again_too() {
    let header = "struct Out { }; struct Point { int x; };
template <class T> int show(const T&) { return 1; }
template <class T> int show(const T& t) requires requires(Out& o) { o << t; } { return 2; }
inline int early() { return show(Point{0}); }
";
    let p = project("clause", CPP20, header);
    p.warm_up();
    let changed = "Out& operator<<(Out& o, const Point&) { return o; } int g() { return show(Point{1}); }";
    assert_plain_and_same(&p, changed, CHANGES_ANSWER);
    p.assert_warm_and_same("int g() { return show(Point{1}); }");
}

#[test]
fn private_types_are_asked_about() {
    let header = "struct Out { };
template <class T> concept Printable = requires(Out& o, const T& t) { o << t; };
class Shape { struct Impl { int x; }; public: static int early() { return Printable<Impl>; }
    friend Out& operator<<(Out&, const Impl&); template <class T> static int late() { return Printable<Impl>; } };
class Other { struct Later; public: static int early() { return Printable<Later>; } static int late(); };
";
    let p = project("private-type", CPP20, header);
    p.warm_up();
    let changed = "struct Other::Later { friend Out& operator<<(Out& o, const Later&) { return o; } };";
    assert_plain_and_same(&p, &format!("{changed} int Other::late() {{ return Printable<Later>; }}"), CHANGES_ANSWER);
}

#[test]
fn ordinary_sources_stay_fast() {
    let p = project("ordinary-20", CPP20, ASKS);
    p.warm_up();
    for body in [
        "struct Mine { int a; }; Out& operator<<(Out& o, const Mine&) { return o; } int g() { return show(Mine{1}); }",
        "namespace geo { bool operator==(const Point& a, const Point& b) { return a.x == b.x; } }",
        "template <class T> T twice(T t) { return t * 2; } int g() { return twice(4) + show(geo::Point{1}); }",
    ] {
        p.assert_warm_and_same(body);
    }
}

/// When warmcc last saw that all answers were as before.
fn when_asked(p: &common::Project) -> std::time::SystemTime {
    let mut entries = std::fs::read_dir(p.dir.join("cache/pch")).unwrap().flatten();
    let file = entries.find_map(|e| std::fs::metadata(e.path().join("answers")).ok());
    file.expect("nothing was remembered").modified().unwrap()
}

#[test]
fn answers_are_asked_again_if_a_later_header_changes() {
    let p = project("later-header", CPP20, ASKS);
    p.write("sub dir/later.h", "int nothing();\n");
    p.warm_up();
    let body = |n: u32| format!("int first;\n#include \"later.h\"\nint g() {{ return show(geo::Point{{{n}}}); }}");
    p.assert_warm_and_same(&body(1));
    let asked = when_asked(&p);
    p.assert_warm_and_same(&body(2));
    assert_eq!(when_asked(&p), asked, "asked again although only a function body changed");
    p.write("sub dir/later.h", "namespace geo { inline Out& operator<<(Out& o, const Point&) { return o; } }\n");
    assert_plain_and_same(&p, &body(3), CHANGES_ANSWER);
    p.write("sub dir/later.h", "int nothing();\n");
    p.assert_warm_and_same(&body(4));
    let declares = "int first;\nnamespace geo { Out& operator<<(Out& o, const Point&) { return o; } }\n";
    assert_plain_and_same(&p, &format!("{declares}{SHOWS}"), CHANGES_ANSWER);
}
