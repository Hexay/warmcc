//! A way to break warmcc that a nineteenth review found: a header variable that is set at startup without calling
//! anything came after the variables that are computed from it.

#[allow(dead_code)]
mod common;

use common::project;
use std::process::Command;

const VALUES: &str = "extern \"C\" int printf(const char*, ...);\nextern int raw;\nint cores();\nstruct Canvas { int width; };\n\
    struct Window { Canvas* canvas; };\nstruct App { Window* window; };\nextern App* app;\n";
const OTHER: &str = "#include \"h.h\"\nint raw = 8;\nint cores() { return raw; }\nstatic Canvas canvas_{3};\n\
    static Window window_{&canvas_};\nstatic App app_{&window_};\nApp* app = &app_;\n";

/// Links what warmcc wrote for `body` with the values the headers start from, and compares with plain clang.
fn assert_starts_right(name: &str, flags: &[&'static str], header: &str, body: &str) {
    let header = format!("{VALUES}{header}");
    let p = project(&format!("startup-{name}"), &[&["-std=c++20", "-w"], flags].concat(), &header);
    for first in ["int first;", "int second;"] {
        p.body(first);
        p.warmcc();
    }
    p.wait_for_builds(1);
    p.write("sub dir/other.cc", OTHER);
    p.body(body);
    assert!(p.warmcc().2.status.success(), "{name}");
    p.assert_same_object();
    let run = |object: &str| {
        let mut link = Command::new("clang++");
        link.args(&p.flags).args([object, "sub dir/other.cc", "-o", "program"]).current_dir(&p.dir);
        assert!(link.status().unwrap().success(), "{name}");
        let out = Command::new(p.dir.join("program")).output().unwrap();
        assert!(out.status.success(), "{name} {object} {:?}", out.status);
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(run("w.o"), run("p.o"), "{name}");
}

#[test]
fn header_variables_are_set_in_order() {
    let members = "struct Limits {\n static inline const int threads = cores();\n\
        static inline const int queue = threads * 4;\n static inline const int bytes = queue * 1024;\n};\n";
    let statics = "static const float a = raw / 2.f;\nstatic const float b = a * 8;\nstatic const float c = b * 3;\n";
    let references = "inline Window& window = *app->window;\ninline Canvas& canvas = *window.canvas;\n";
    let one = "static const float scale = raw / 2.f;\ninline float inner() { return scale; }\n\
        inline float outer() { return inner(); }\nstruct W { float w; W(); };\ninline W::W() : w(inner()) {}\n";
    for flags in [&["-O0"][..], &["-O2"]] {
        for (name, header, body) in [
            ("members", members, "int main() { printf(\"%d\", Limits::bytes); }"),
            ("statics", statics, "int main() { printf(\"%g\", c); }"),
            ("references", references, "int main() { printf(\"%d\", canvas.width); }"),
            (
                "one",
                one,
                "static const float mine = outer() * 10;\nstatic W w;\nint main() { printf(\"%g %g\", mine, w.w); }",
            ),
        ] {
            assert_starts_right(&format!("{name}{}", flags[0]), flags, header, body);
        }
    }
}

/// Headers are still reused if their variables call something, or belong to a template.
#[test]
fn other_variables_are_reused() {
    let header = "struct Limits { static inline const int threads = cores(); static constexpr int two = 2; };\n\
        template <class T> struct Id { static inline const int n = cores(); };\ninline int id() { return Id<int>::n; }\n\
        static const int four = Limits::two * 2;\n";
    let p = project("startup-reused", &["-std=c++20", "-w"], &format!("{VALUES}{header}"));
    for body in ["int first;", "int second;"] {
        p.body(body);
        p.warmcc();
    }
    p.wait_for_builds(1);
    // The template's variable is new to warmcc the first time.
    p.body("int k() { return id() + four; }");
    p.warmcc();
    p.assert_warm_and_same("int k() { return id() + four; }\nint more;");
}
