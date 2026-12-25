//! Ways to break warmcc that a sixth review found.

#[allow(dead_code)]
mod common;

use common::{assert_plain_and_same, project};

const CHANGES_ANSWER: &str = "may change the answer of a concept";

/// Asks whether a `Point` can be printed, before anything could say yes.
const PRINTABLE: &str = "struct Out { };
template <class T> concept Printable = requires(Out& o, const T& t) { o << t; };
template <class T> concept Complete = requires { sizeof(T); };
template <class T> int show(const T&) { return 1; }
template <Printable T> int show(const T&) { return 2; }
struct Point { int x; }; struct Later;
inline int early() { return show(Point{0}) + Complete<Later>; }
";

#[test]
fn a_source_that_changes_the_answer_of_a_concept_is_compiled_normally() {
    let p = project("concept-changes", &["-std=c++20"], PRINTABLE);
    p.warm_up();
    let prints = "Out& operator<<(Out& o, const Point&) { return o; }";
    assert_plain_and_same(&p, &format!("{prints} int g() {{ return show(Point{{1}}); }}"), CHANGES_ANSWER);
    assert_plain_and_same(&p, "struct Later { int x; }; int g() { return Complete<Later>; }", CHANGES_ANSWER);
}

#[test]
fn a_source_that_cannot_change_an_answer_stays_fast() {
    let p = project("concept-stays", &["-std=c++20"], PRINTABLE);
    p.warm_up();
    p.assert_warm_and_same("struct Mine { int a; }; int g(int n) { return show(Point{n}) + (n << 2); }");
}

#[test]
fn private_members_stay_private_if_one_instance_is_a_friend() {
    let header = "template <class T> class Handle;
class Registry { int slots_ = 3; friend class Handle<int>; };
template <class T> class Handle { public: int slots(Registry& r) { return r.slots_; } };
";
    let p = project("befriended", &[], header);
    p.warm_up();
    p.body("int g(Registry& r) { return Handle<long>().slots(r); }");
    let (_, why, ours) = p.warmcc();
    assert!(!why.is_empty(), "was compiled with the precompiled header");
    let clangs = p.command(None, "p.o");
    assert!(!clangs.status.success());
    assert_eq!((ours.status.code(), ours.stderr), (clangs.status.code(), clangs.stderr));
}
