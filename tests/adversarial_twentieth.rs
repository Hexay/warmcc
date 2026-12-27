//! Ways to break warmcc that a twentieth review found: variables of templates that are set too late or too early at
//! startup, and files that `__has_include` asks for under a name that warmcc did not work out.

#[allow(dead_code)]
mod common;

use common::project;

const HEADER: &str = "int cores();\nint next_id();\nextern const char* const text;\n\
    __attribute__((pure)) unsigned long length(const char*);\n__attribute__((const)) int twice(int);\n\
    template <class T> struct A;\n";

/// Whatever warmcc decides, its object must be the one of plain clang, with the headers known and after an edit.
fn assert_same(name: &str, header: &str, body: &str) {
    for flags in [&["-std=c++20", "-w", "-O0"][..], &["-std=c++20", "-w", "-O2"]] {
        let p = project(&format!("twentieth-{name}{}", flags[2]), flags, &format!("{HEADER}{header}"));
        for first in ["int first;", "int second;"] {
            p.body(first);
            p.warmcc();
        }
        p.wait_for_builds(1);
        for more in ["", "int more;"] {
            p.body(&format!("{body}\n{more}"));
            assert!(p.warmcc().2.status.success(), "{name}");
            p.assert_same_object();
        }
    }
}

#[test]
fn template_variables_that_only_read_are_set_in_order() {
    let specialized = "template <> struct A<int> {\n static inline const int n = length(text);\n\
        static inline const int m = twice(n);\n};\n";
    assert_same("specialized", specialized, "int k() { return A<int>::m; }");
    let chain = "template <class T> struct B {\n static inline const int n = length(text);\n\
        static inline const int m = twice(n);\n static inline const int l = twice(m);\n};\n\
        inline int all() { return B<int>::n + B<int>::m + B<int>::l; }\n";
    assert_same("chain", chain, "int k() { return B<int>::l; }");
}

#[test]
fn template_variables_stay_behind_those_of_the_source() {
    let deduced = "template <class T> struct Id { static inline auto value = next_id(); };\n\
        inline int id() { return Id<int>::value; }\n";
    assert_same(
        "deduced",
        deduced,
        "struct S { static inline int id = next_id(); };\nint k() { return S::id + id(); }",
    );
}

#[test]
fn template_variables_that_only_the_source_uses_are_set_in_order() {
    let header = "template <int N> auto first = length(text) + N;\n\
        template <class T> struct B { static int m; };\ntemplate <class T> int B<T>::m = twice(first<0>);\n\
        template <class T> struct C { static int m; };\ntemplate <class T> int C<T>::m = twice(first<0>) + 1;\n\
        template struct C<int>;\n";
    assert_same("source", header, "static int early = B<int>::m;\nint k() { return early + C<int>::m; }");
    let own = "namespace { template <class T> struct D { static inline auto m = twice(text[0]) + T(); }; }\n";
    assert_same("own", own, "static int early = twice(D<int>::m);\nint k() { return early + D<int>::m; }");
}

/// Clang writes less about variables for macOS.
#[test]
fn headers_are_reused_for_macos() {
    let flags = &["-std=c++20", "-w", "-target", "arm64-apple-macosx14"];
    let used =
        "template <class T> struct B { static inline int n = next_id(); };\ninline int id() { return B<int>::n; }\n";
    let p = project(
        "twentieth-mac",
        flags,
        &format!("{HEADER}{used}static int own = cores();\ninline int other = cores();\n"),
    );
    p.warm_up();
    p.body("int k() { return id(); }");
    p.warmcc();
    p.assert_warm_and_same("int k() { return id() + own; }");
    let late = "template <class T> struct B { static inline const int n = length(text); };\ninline int id() { return B<int>::n; }\n";
    project("twentieth-mac-late", flags, &format!("{HEADER}{late}")).warm_up_expecting("refused at #include \"h.h\"");
}

/// As in Asio, where every file has such a variable.
#[test]
fn headers_are_reused_if_their_template_variables_have_an_effect() {
    let header = "struct Key { int n; Key() : n(next_id()) {} };\ntemplate <class T> struct Stack { static Key top; };\n\
        template <class T> Key Stack<T>::top;\ninline int top() { return Stack<int>::top.n; }\n";
    let p = project("twentieth-reused", &["-std=c++20", "-w"], &format!("{HEADER}{header}"));
    p.warm_up();
    p.assert_warm_and_same("int k() { return top(); }");
    p.assert_warm_and_same("int k() { return top() + 1; }");
    // Seen in the source when the headers are learned.
    let p = project(
        "twentieth-own",
        &["-std=c++20", "-w"],
        &format!(
            "{HEADER}struct Key {{ Key(int); int n; }};\ntemplate <class T> int zero = 0;\n\
        #if __has_include(\"asked.h\")\n#endif\n"
        ),
    );
    p.write("sub dir/asked.h", "int asked();\n");
    let own = "template <int N> static Key key{next_id() + N};\n#include \"asked.h\"\n#include <climits>\n";
    p.body(own);
    p.warmcc();
    p.body(&format!("{own}int k() {{ return key<0>.n; }}"));
    p.warmcc();
    p.wait_for_builds(1);
    p.assert_warm_and_same(&format!("{own}int k() {{ return key<0>.n + 1; }}"));
    // Added later, as with a test in GoogleTest. An edit that decides how it is set makes warmcc look again.
    for own in ["namespace { struct Fixture {}; }", "namespace { struct Fixture { int more; }; }"] {
        let body = |n: u32| format!("{own}\nint k() {{ return zero<Fixture> + {n}; }}");
        p.body(&body(0));
        assert_eq!(p.warmcc().1, "sets a template's variable at startup");
        p.assert_same_object();
        let is_warm = |n: u32| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            p.body(&body(n));
            p.warmcc().0 == "warm"
        };
        assert!((1..100).any(is_warm), "{own}");
        p.assert_same_object();
    }
}

#[test]
fn a_new_file_is_noticed_under_an_unusual_name() {
    let ask = "#define ASK(x) __has_include(x)\n#define CAT(a, b) a##b\n";
    let answer = "\n#define HAS_IT 1\n#else\n#define HAS_IT 0\n#endif\n";
    for (name, question, file) in [
        ("comment", "#define /* board */ BOARD uno\n#if ASK(<conf/BOARD.h>)", "uno.h"),
        ("pasted", "#if CAT(__has_, include)(<conf/uno.h>)", "uno.h"),
        ("escaped", "#define B\\u00d6ARD uno\n#if ASK(<conf/B\u{d6}ARD.h>)", "uno.h"),
    ] {
        let p = project(&format!("twentieth-{name}"), &["-Iinc", "-w"], &format!("{ask}{question}{answer}"));
        p.write("inc/conf/other.h", "");
        for body in ["int first = HAS_IT;", "int second = HAS_IT;"] {
            p.body(body);
            p.warmcc();
        }
        p.wait_for_builds(1);
        p.write(&format!("inc/conf/{file}"), "");
        p.body("int k() { return HAS_IT; }");
        p.warmcc();
        p.assert_same_object();
    }
}
