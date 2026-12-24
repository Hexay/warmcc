//! Cases where a precompiled header is known to give a different result, found by trying to break warmcc.

#[allow(dead_code)]
mod common;

use common::{HEADER, Project};
use std::process::Command;

#[test]
fn headers_are_found_where_clang_finds_them() {
    let mut p = Project::new("lookup", &["-Ilib", "-Iinc"], "");
    p.includes = "#include <x.h>";
    p.write("sub dir/config.h", "#define V 1\n");
    p.write("inc/config.h", "#define V 2\n");
    p.write("lib/x.h", "#include \"config.h\"\ninline int f() { return V; }\n");
    p.warm_up();
    p.assert_warm_and_same("int g() { return f(); }");
}

#[test]
fn debug_info_and_paths_match() {
    // No standard headers: clang leaves their unused declarations out of the debug info, see docs/design.md.
    let header = "inline const char* base() { return __BASE_FILE__; }\nstruct T { int x; };\n";
    // Debian's Clang 18 records its command line, where warmcc's own arguments would show.
    for level in ["-g", "-g3"] {
        let mut p = Project::new(&format!("paths{level}"), &[level, "-gno-record-command-line"], header);
        p.includes = "#include \"h.h\"";
        p.warm_up();
        p.assert_warm_and_same("T t; const char* g() { return base(); }");
    }
}

#[test]
fn pragmas_that_reach_past_the_header_are_refused() {
    let cases = [
        ("extname", "#pragma redefine_extname foo bar\n"),
        ("push-macro", "#define X 1\n#pragma push_macro(\"X\")\n#undef X\n#define X 2\n"),
        ("eval", "#pragma clang fp eval_method(double)\n"),
        ("pushed-by-macro", "#define DO(x) _Pragma(#x)\n#define SAVE(n) DO(push_macro(#n))\n#define X 1\nSAVE(X)\n"),
        ("state", "#pragma clang __set_pp_state __GLIBCXX__ 20250101\n"),
        ("pack", "#pragma pack(push, 1)\n"),
        ("diagnostic", "#pragma GCC diagnostic push\n"),
        ("section", "#pragma clang section bss=\"mybss\"\n"),
        ("time", "#pragma clang diagnostic ignored \"-Wdate-time\"\ninline const char* t() { return __TIME__; }\n"),
    ];
    std::thread::scope(|s| {
        for (name, text) in cases {
            s.spawn(move || Project::new(name, &[], text).warm_up_expecting("refused at #include \"h.h\""));
        }
    });
}

#[test]
fn pragmas_clang_remembers_stay_warm() {
    let header = "#define X 1\n#pragma push_macro(\"X\")\n#undef X\n#define X 2\n#pragma pop_macro(\"X\")\n\
        #pragma GCC diagnostic ignored \"-Wunused-variable\"\n#pragma pack(2)\n#pragma GCC poison never_say_this\n\
        #pragma STDC FP_CONTRACT OFF\n";
    for (name, flags) in [("kept", ["-Wall", "-O2"]), ("kept-quiet", ["-w", "-O2"])] {
        let p = Project::new(name, &flags, header);
        p.warm_up();
        p.assert_warm_and_same(
            "struct S { char c; int i; }; int size = sizeof(S) + X;\n\
         int g() { int unused; return 0; } double m(double a, double b, double c) { return a * b + c; }",
        );
    }
}

#[test]
fn a_comment_that_swallows_the_next_line_does_so_in_both() {
    let mut p = Project::new("comment", &["-Wno-comment"], HEADER);
    p.includes = "#include \"h.h\"\n#include <vector> // see C:\\ \nint swallowed = 5;";
    p.warm_up();
    p.assert_warm_and_same("int g() { return 1; }");
}

#[test]
fn header_warnings_read_the_same() {
    let p = Project::new("wording", &["-Wall"], &format!("{HEADER}inline int w() {{ int unused; return 0; }}\n"));
    p.warm_up();
    p.assert_warm_and_same("int g;");
    p.assert_warm_and_same("int h() { int also_unused; return 0; }");
}

#[test]
fn depfiles_are_identical() {
    let deps: [&[&str]; 6] =
        [&["-MD"], &["-MMD"], &["-MD", "-MP"], &["-MMD", "-MP"], &["-MD", "-MMD"], &["-MMD", "-MD"]];
    for (i, flags) in deps.into_iter().enumerate() {
        let mut p = Project::new(&format!("deps{i}"), &["-Igen dir", "-fsanitize=address"], HEADER);
        p.deps = flags;
        p.write("gen dir/only in body.h", "");
        p.warm_up();
        p.assert_warm_and_same("int g;\n#include \"only in body.h\"\n#include <map>");
    }
}

#[test]
fn a_joined_output_name_is_never_overwritten() {
    let p = Project::new("joined", &[], HEADER);
    let run = |body: &str| {
        p.body(body);
        let mut c = Command::new(env!("CARGO_BIN_EXE_warmcc"));
        c.args(["clang++", "-c", "sub dir/a.cc", "-oj.o"]).current_dir(&p.dir);
        c.env("WARMCC_DIR", p.dir.join("cache")).env("WARMCC_LOG", p.dir.join("log"));
        assert!(c.status().unwrap().success());
        p.read("j.o")
    };
    run("int a;");
    let object = run("int b;");
    assert_eq!(p.wait_for_builds(1), "done");
    assert!(p.read("j.o") == object);
}

#[test]
fn an_object_written_to_stdout_arrives() {
    let p = Project::new("stdout", &[], HEADER);
    p.warm_up();
    p.body("int g;");
    p.command(None, "p.o");
    let out = p.command(Some(env!("CARGO_BIN_EXE_warmcc")), "-");
    assert!(out.stdout == p.read("p.o"));
}

#[test]
fn a_header_that_does_not_compile_alone_is_left_out() {
    let mut p = Project::new("open", &[], HEADER);
    p.write("sub dir/open.h", "extern \"C\" {\n");
    p.includes = "#include \"h.h\"\n#include \"open.h\"";
    p.body("int a; }");
    p.warmcc();
    p.body("int b; }");
    p.warmcc();
    assert_eq!(p.wait_for_builds(1), "partial, up to #include \"open.h\"");
    p.assert_warm_and_same("int g() { return f(); } }");
}

#[test]
fn a_dependency_list_sent_to_a_pipe_does_not_hang() {
    let p = Project::new("pipe", &[], HEADER);
    p.warm_up();
    p.body("int g;");
    let mut c = Command::new(env!("CARGO_BIN_EXE_warmcc"));
    c.args(["clang++", "-c", "sub dir/a.cc", "-o", "w.o", "-MMD", "-MF", "/dev/stdout"]).current_dir(&p.dir);
    let out = c.env("WARMCC_DIR", p.dir.join("cache")).output().unwrap();
    assert!(String::from_utf8(out.stdout).unwrap().contains("h.h"));
}

#[test]
fn macros_deprecated_by_system_headers_still_warn() {
    let mut p = Project::new("system-marks", &["-isystem", "sys"], "");
    p.write("sys/s.h", "#define OLD 1\n#pragma clang deprecated(OLD)\n");
    p.includes = "#include <s.h>";
    p.warm_up();
    p.assert_warm_and_same("int g() { return 1; }");
    p.body("int g() { return OLD; }");
    let (what, _, out) = p.warmcc();
    assert_eq!((what.as_str(), out.stderr), ("plain", p.command(None, "p.o").stderr));
}

#[test]
fn a_byte_order_mark_is_no_obstacle() {
    let mut p = Project::new("bom", &[], HEADER);
    p.includes = "\u{feff}#include \"h.h\"\n#include <vector>";
    p.warm_up();
    p.assert_warm_and_same("int g() { return f() + __LINE__; }");
}

#[test]
fn a_new_file_that_changes_what_a_header_finds_is_noticed() {
    let asks =
        "#if __has_include(\"opt.h\")\ninline int v() { return 1; }\n#else\ninline int v() { return 2; }\n#endif\n";
    let includes = "#pragma once\n#include \"v.h\"\n";
    let v = "inline int v() { return 2; }\n";
    let new_v = "inline int v() { return 1; }\n";
    for (name, header, new_file, text) in [
        ("has-include", asks, "sub dir/opt.h", ""),
        ("beside-header", includes, "lib/v.h", new_v),
        ("beside-comment", "#pragma once\n#include /* why */ \"v.h\"\n", "lib/v.h", new_v),
        ("dotted-path", "#include <v.h>\n", "first/v.h", new_v),
        ("new-directory", "#include <v.h>\n", "later/v.h", new_v),
    ] {
        let mut p = Project::new(name, &["-Ilater", "-I./first", "-I./lib", "-I./inc"], "");
        p.includes = "#include <x.h>";
        p.write("lib/x.h", header);
        p.write("inc/v.h", v);
        p.write("first/other.h", "");
        p.warm_up();
        p.assert_warm_and_same("int g() { return v(); }");
        p.write(new_file, text);
        assert_eq!(p.warmcc().1, "cold, warming", "{name}");
        p.assert_same_object();
    }
}

#[test]
fn flags_hidden_in_a_compiled_wrapper_are_noticed() {
    let p = Project::new("wrapper", &[], "#ifndef V\n#define V 3\n#endif\ninline int v() { return V; }\n");
    // Passes everything on to clang++, with one more argument that it reads from a file.
    p.write(
        "wrap.cc",
        "#include <fstream>\n#include <string>\n#include <unistd.h>\n#include <vector>\n\
         int main(int, char** v) { std::ifstream f(\"flag\"); std::string s; f >> s; std::vector<char*> a;\n\
         a.push_back((char*)\"clang++\"); a.push_back(&s[0]); while (*++v) a.push_back(*v); a.push_back(nullptr);\n\
         return execvp(\"clang++\", a.data()); }\n",
    );
    let clang =
        |args: &[&str]| assert!(Command::new("clang++").args(args).current_dir(&p.dir).status().unwrap().success());
    clang(&["wrap.cc", "-o", "wrap"]);
    let compile = |body: &str| {
        p.body(body);
        let mut c = Command::new(env!("CARGO_BIN_EXE_warmcc"));
        c.args(["./wrap", "-c", "sub dir/a.cc", "-o", "w.o"]).current_dir(&p.dir);
        c.env("WARMCC_DIR", p.dir.join("cache")).env("WARMCC_LOG", p.dir.join("log"));
        assert!(c.status().unwrap().success());
        String::from_utf8(p.read("log")).unwrap().lines().last().unwrap().split('\t').next().unwrap().to_owned()
    };
    p.write("flag", "-DV=1");
    compile("int a;");
    compile("int b;");
    assert_eq!(p.wait_for_builds(1), "done");
    assert_eq!(compile("int g() { return v(); }"), "warm");
    p.write("flag", "-DV=2");
    compile("int g() { return v(); }");
    clang(&["-DV=2", "-c", "sub dir/a.cc", "-o", "p.o"]);
    assert!(p.read("w.o") == p.read("p.o"));

    // Records the macros, which clang does not do for those in a precompiled header.
    p.write("flag", "-fdebug-macro");
    compile("int c;");
    compile("int d;");
    assert_ne!(p.wait_for_builds(2), "done");
    assert_eq!(compile("int g() { return v(); }"), "plain");
}

#[test]
fn a_folder_replaced_by_a_header_is_noticed() {
    let mut p = Project::new("folder", &["-Ifirst", "-Isecond"], "");
    p.includes = "#include <x.h>";
    p.write("second/x.h", "inline int x() { return 2; }\n");
    p.write("first/x.h/other", "");
    p.warm_up();
    p.assert_warm_and_same("int g() { return x(); }");
    std::fs::remove_dir_all(p.dir.join("first/x.h")).unwrap();
    p.write("first/x.h", "inline int x() { return 1; }\n");
    assert_eq!(p.warmcc().1, "cold, warming");
    p.assert_same_object();
}

#[test]
fn template_names_are_spelled_as_in_a_normal_compile() {
    let header = "namespace n { namespace detail {\n\
        template <bool, class T> struct on {}; template <class T> struct on<true, T> { using type = T; };\n\
        template <bool B, class T> using on_t = typename on<B, T>::type;\n\
        template <class T> struct is { static constexpr bool value = true; };\n\
        template <class T> on_t<is<T>::value, int> one(const T&) { return 1; } }\n\
        template <class U> struct box {\n\
        template <class T> friend detail::on_t<detail::is<T>::value, int>\n\
        operator==(const box&, T) { return 1; } }; }\n";
    let p = Project::new("names", &[], header);
    p.warm_up();
    p.assert_warm_and_same("int f() { return 1; }");
    // A name that is new but right costs one normal compile.
    p.body("int f() { return n::detail::one(1); }");
    assert_eq!(p.warmcc().1, "new template names");
    p.assert_same_object();
    p.assert_warm_and_same("int f() { return n::detail::one(2); }");
    // Here a precompiled header makes clang write `detail::is` for `is`.
    p.body("int f() { n::box<int> b; return n::detail::one(b); }");
    assert_eq!(p.warmcc().1, "new template names");
    p.assert_same_object();
    p.body("int f() { n::box<int> b; return n::detail::one(b) + 1; }");
    assert_eq!(p.warmcc().1, "headers refused");
    p.assert_same_object();
}

#[test]
fn every_warning_is_kept() {
    let mut p = Project::new("everything", &["-Weverything"], "#define UNUSED 1\ninline int v(int x) { return x; }\n");
    let includes = p.includes;
    p.warm_up();
    p.assert_warm_and_same("int g(long x) { int y; return v(x); }");
    // Clang warns about an unused macro of the source file, but not from a precompiled header.
    p.includes = Box::leak(format!("#define MINE 1\n{includes}").into_boxed_str());
    p.body("int a;");
    assert_eq!(p.warmcc().1, "no usable preamble");
}

#[test]
fn header_names_inside_templates_are_kept() {
    let mut p = Project::new("header-names", &["-Iinc", "-I."], "#include \"./deep/d.h\"\n");
    p.includes = "#include \"h.h\"\n#include <r.h>\n#include <inc/s.h>";
    let header = |name: &str| {
        format!(
            "template <class T> const char* {name}(T) {{ return __builtin_FILE(); }}\n\
             template <class T> int bad_{name}(T t) {{ int unused_{name} = t; return 1; }}\n"
        )
    };
    p.write("sub dir/deep/d.h", &header("d"));
    p.write("inc/r.h", &header("r"));
    p.write("inc/s.h", &header("s"));
    p.flags.push("-Wall");
    p.warm_up();
    p.assert_warm_and_same("const char* g[] = {d(1), r(1), s(1), __FILE__}; int i = bad_d(1) + bad_r(1) + bad_s(1);");
}

#[test]
fn a_header_reached_by_a_second_name_is_noticed() {
    for deps in [&["-MD"][..], &[]] {
        let mut p = Project::new("second-name", &["-Isub dir"], "");
        p.deps = deps;
        p.includes = "#include \"t.h\"";
        let header =
            "#ifndef T\n#define T\ntemplate <class X> const char* where(X) { return __builtin_FILE(); }\n#endif\n";
        p.write("sub dir/t.h", header);
        p.write("sub dir/deep/late.h", "#include \"../t.h\"\n");
        p.warm_up();
        p.body("const char* a = where(1);");
        assert_eq!(p.warmcc().0, "warm");
        p.body("int b;\n#include \"deep/late.h\"\nconst char* a = where(1);");
        assert_eq!(p.warmcc().1, "reaches a header by a second name");
        p.assert_same_object();
    }
}

#[test]
fn a_guarded_header_may_have_two_names() {
    let guarded =
        "#ifndef T\n#define T\ntemplate <class X> const char* where(X) { return __builtin_FILE(); }\n#endif\n";
    // Clang opens the header again if anything follows the guard. Before Clang 23 it kept the first name.
    for (name, after) in [("skipped", "#define AFTER\n"), ("used", ";\n")] {
        let p = Project::new(name, &[], "#include \"./t.h\"\n#include \"t.h\"\ninline int f() { return 1; }\n");
        p.write("sub dir/t.h", &format!("{guarded}{after}"));
        for body in ["int a;", "int b;"] {
            p.body(body);
            p.warmcc();
        }
        assert!(p.wait_for_builds(1) == "done" || name == "used");
        p.body("const char* a = where(1);");
        p.warmcc();
        p.assert_same_object();
    }
}
