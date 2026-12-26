//! Whether clang writes every variable of a preamble that the program sets when it starts.
//!
//! Clang leaves out one that nothing uses if setting it has no other effect, as in `static float scale = dpi / 96;`. A
//! normal compile keeps its place in the order all the same. From a precompiled header it gets a place once something
//! names it, which can be after variables that are computed from it.

use crate::codegen::symbol;
use std::collections::HashMap;
use std::path::Path;
use std::{fs, io};

const INITIALIZER: &str = "__cxx_global_var_init";

/// Counts them in the preamble's code as a normal compile writes it.
pub fn save(dir: &Path, code: &str) -> io::Result<()> {
    fs::write(dir.join("startup"), count(code).to_string())
}

/// `all` is the code with everything that a normal compile leaves out.
pub fn are_written(dir: &Path, all: &str) -> io::Result<bool> {
    Ok(fs::read_to_string(dir.join("startup"))? == count(all).to_string())
}

/// C++ leaves the order of a template's variables open, so those that call something do not count: many headers have one.
fn count(code: &str) -> usize {
    let variables = variables(code);
    let (mut count, mut function) = (0, None);
    for line in code.lines() {
        if line.starts_with("define ") {
            function = symbol(line).filter(|name| name.starts_with(INITIALIZER)).map(|name| (name, false));
        } else if let Some((name, calls)) = &mut function {
            *calls |= is_call(line);
            if line == "}" {
                let is_open = *calls && variables.get(name).is_some_and(|v| is_of_template(v));
                count += usize::from(!is_open);
                function = None;
            }
        }
    }
    count
}

/// The variable that each initializer sets, where clang names it: `{ i32 65535, ptr @initializer, ptr @variable }`.
fn variables(code: &str) -> HashMap<&str, &str> {
    let mut found = HashMap::new();
    for line in code.lines().filter(|l| l.starts_with('@')) {
        if line.starts_with("@llvm.global_ctors ") {
            let pairs = line.split("{ i32 ").filter_map(|entry| entry.split_once(", ptr @")?.1.split_once(", ptr @"));
            found.extend(pairs.filter_map(|(function, rest)| {
                let end = rest.find(" }")?;
                Some((function, rest[..end].trim_matches('"')))
            }));
        } else if let Some((variable, function)) = line.split_once(" alias ").filter(|_| line.starts_with("@_ZTH")) {
            found.extend(symbol(function).zip(symbol(variable)));
        }
    }
    found
}

fn is_call(line: &str) -> bool {
    let mut words = line.split(' ');
    let quiet = ["@llvm.", "@__", "@_ZTW"];
    words.any(|w| matches!(w, "call" | "invoke")) && !words.any(|w| quiet.iter().any(|q| w.starts_with(q)))
}

/// Whether a mangled name such as `_ZN1AIiE1nE` has template arguments. Only those are written with a capital `I`.
fn is_of_template(name: &str) -> bool {
    let mut rest = name;
    while let Some(at) = rest.find(|c: char| c == 'I' || c.is_ascii_digit()) {
        if rest[at..].starts_with('I') {
            return true;
        }
        let digits = rest[at..].bytes().take_while(u8::is_ascii_digit).count();
        let length: usize = rest[at..at + digits].parse().unwrap_or(0);
        rest = rest.get(at + digits + length..).unwrap_or_default();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_variables_with_an_order() {
        let code = |variable: &str, body: &str| {
            format!(
                "@llvm.global_ctors = appending global [1 x {{ i32, ptr, ptr }}] [{{ i32, ptr, ptr }} {{ i32 65535, ptr @__cxx_global_var_init.1, ptr {variable} }}]\n\
                define internal void @__cxx_global_var_init.1() #0 {{\n{body}\n}}\ndefine void @f() {{\n  call void @g()\n}}\n"
            )
        };
        let call = "  %1 = call noundef i32 @_Z4nextv()";
        assert_eq!(count(&code("@_ZN1AIiE1nE", call)), 0);
        for (variable, body) in [
            ("@_ZN1A1nE", call),
            ("null", call),
            ("@_ZN1AIiE1nE", "  %1 = load i32, ptr @x, align 4"),
            ("@_ZN1AIiE1nE", "  %1 = call ptr @llvm.invariant.start.p0(i64 4, ptr @_ZN1AIiE1nE)"),
        ] {
            assert_eq!(count(&code(variable, body)), 1, "{variable} {body}");
        }
        assert_eq!(count("define void @f() {\n  call void @g()\n}\n"), 0);
    }

    #[test]
    fn finds_template_arguments() {
        assert!(is_of_template("_ZN1AIiE1nE") && is_of_template("_ZTHN2IdIiE1nE"));
        assert!(!is_of_template("_ZN2Id1IE") && !is_of_template("kScale") && !is_of_template("_ZN1a5queueE"));
    }
}
