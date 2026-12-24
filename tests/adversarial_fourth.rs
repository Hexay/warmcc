//! Ways to break warmcc that a fourth review found.

#[allow(dead_code)]
mod common;

use common::{assert_plain_and_same, project};

#[test]
fn a_header_function_reached_by_its_symbol_is_there() {
    let underscore = if cfg!(target_os = "macos") { "_" } else { "" };
    let label = format!("int api() __asm__(\"{underscore}_Z4implv\"); int g() {{ return api(); }}");
    let variable = format!("extern int api __asm__(\"{underscore}impl\"); int g() {{ return api; }}");
    let pure = "struct A { A(); virtual int f() = 0; }; A::A() {}";
    let cases = [
        ("label", "inline int impl() { return 3; }\n", label.as_str()),
        ("variable", "inline int impl = 3;\n", variable.as_str()),
        ("pure", "extern \"C\" inline void __cxa_pure_virtual() { for (;;) {} }\n", pure),
    ];
    for (name, header, body) in cases {
        let p = project(&format!("symbol-{name}"), &["-std=c++20"], header);
        p.warm_up();
        assert_plain_and_same(&p, body, "new symbol names");
        assert_plain_and_same(&p, &format!("{body} int more;"), "headers refused");
    }
}

#[test]
fn a_variable_in_a_section_is_found_however_it_is_written() {
    let section = if cfg!(target_os = "macos") { "__DATA,mine" } else { "mine" };
    let attribute = format!("__attribute__((section(\"{section}\")))");
    let headers = [
        format!("static int (x) {attribute} = 4;\n"),
        format!("static __typeof(1) {attribute} x = 4;\n"),
        format!("static int x __attribute__((section(R\"({section})\"))) = 4;\n"),
        format!("template <class T> struct S {{ static int x; }}; template <class T> int (S<T>::x) {attribute} = 4;\n"),
    ];
    for (i, header) in headers.iter().enumerate() {
        project(&format!("section-{i}"), &["-std=c++20"], header).warm_up_expecting("refused at #include \"h.h\"");
    }
}

#[test]
fn a_section_named_by_a_macro_still_clashes() {
    let section = if cfg!(target_os = "macos") { "__TEXT,mine" } else { "mine" };
    let header = format!("#define FAST __attribute__((section(\"{section}\")))\nvoid f() FAST;\n");
    let p = project("section-macro", &[], &header);
    p.warm_up();
    assert_plain_and_same(&p, "int x FAST = 1;", "uses a name that a header marks");
}

#[test]
fn lists_of_header_names_mean_the_same() {
    let mut p = project("ignorelist", &["-Iinc", "-fsanitize=undefined", "-fsanitize-ignorelist=list.txt"], "");
    p.includes = "#include <n.h>";
    p.write("list.txt", "src:inc/n.h\n");
    p.write("inc/n.h", "inline int add(int a, int b) { return a + b; }\n");
    p.warm_up_expecting("refused at #include <n.h>");
}

#[test]
fn a_field_that_the_constructor_sets_itself_is_checked() {
    let header = "int f();\nclass A { int x = f(); public: A(); void m(); };\n";
    let p = project("field-set", &["-Wall"], header);
    p.warm_up();
    assert_plain_and_same(&p, "A::A() : x(1) {} void A::m() {}", "a private field may be unused");
}
