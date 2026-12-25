//! Ways to break warmcc that a fifth review found.

#[allow(dead_code)]
mod common;

use common::project;

#[cfg(target_os = "linux")]
mod linux {
    use super::common::{assert_plain_and_same, project};

    /// Compiles to a call of `strlen` that clang makes by itself.
    const CALLS_STRLEN: &str = "unsigned long g(const char* s) { return __builtin_strlen(s); }";

    #[test]
    fn a_function_that_clang_calls_is_found_however_it_is_defined() {
        let body = "(const char*) { return 77; }";
        let headers = [
            format!("const int mask = 0xFF'FF'FF; extern \"C\" inline unsigned long strlen{body}\n"),
            format!(
                "namespace n __attribute__((visibility(\"default\"))) {{ extern \"C\" inline unsigned long strlen{body} }}\n"
            ),
            format!("extern \"C\" inline unsigned long (strlen){body}\n"),
            format!("unsigned long mine(const char*) __asm__(\"strlen\"); inline unsigned long mine{body}\n"),
        ];
        for (i, header) in headers.iter().enumerate() {
            let p = project(&format!("defined-{i}"), &[], header);
            p.warm_up();
            assert_plain_and_same(&p, CALLS_STRLEN, "new symbol names");
            assert_plain_and_same(&p, &format!("{CALLS_STRLEN} int more;"), "headers refused");
        }
    }

    #[test]
    fn missing_symbols_are_seen_in_32_bit_objects() {
        let header = "extern \"C\" inline unsigned strlen(const char*) { return 77; }\n";
        let p = project("32-bit", &["-target", "armv7-linux-gnueabi", "-ffreestanding"], header);
        p.warm_up();
        assert_plain_and_same(&p, "unsigned g(const char* s) { return __builtin_strlen(s); }", "new symbol names");
    }

    #[test]
    fn a_header_macro_can_name_a_symbol() {
        let header = "#define SAME_AS(sym) __asm__(sym)\ninline int impl() { return 3; }\n";
        let p = project("macro-label", &[], header);
        p.warm_up();
        let body = "int other() SAME_AS(\"_Z4implv\"); int g() { return other(); }";
        assert_plain_and_same(&p, body, "new symbol names");
    }
}

#[test]
fn a_header_name_that_starts_with_another_is_kept() {
    let mut p = project("name-prefix", &["-iquote", "inc"], "");
    p.write("inc/log.h", "template <class T> const char* a(T) { return __builtin_FILE(); }\n");
    let second = "template <class T> const char* b(T) { return __builtin_FILE(); }\n";
    p.write("inc/log.hpp", second);
    let absolute = p.dir.join("inc/log.hpp").to_str().unwrap().to_owned();
    p.includes = Box::leak(format!("#include \"log.h\"\n#include \"{absolute}\"").into_boxed_str());
    p.warm_up();
    p.assert_warm_and_same("const char* g() { return a(1) + (b(1) - a(2)); }");
}

#[test]
fn a_header_from_the_future_is_reused() {
    let p = project("future", &[], "inline int f() { return 1; }\n");
    let header = std::fs::File::options().append(true).open(p.dir.join("sub dir/h.h"));
    let header = header.or_else(|_| std::fs::File::options().append(true).open(p.dir.join("h.h"))).unwrap();
    header.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(1_000_000)).unwrap();
    p.warm_up();
    p.assert_warm_and_same("int g() { return f(); }");
}
