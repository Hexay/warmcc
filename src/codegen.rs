//! Whether clang writes the same code for the inline functions of a preamble once they come from a precompiled header.
//!
//! Clang remembers what it found out about an initializer when it read it, for example that `limit()` had no body yet in
//! `static const int n = limit();`. A precompiled header forgets that, and the other answer gives other code. If another
//! file then uses the same function, the two do not fit together. Few functions are used by a preamble alone, so here
//! clang writes all of them.

use crate::check::if_ok;
use crate::names::depends_on_order;
use crate::warm::{Job, warm_flags};
use crate::{constants, lambdas, preset, startup};
use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Output};
use std::{fs, io};

/// These look at how large a class is, which is not known yet where `-femit-all-decls` writes a function.
const NO_SIZES: &str = "-fno-sanitize=object-size,alignment";

/// Clang writes a function that must be inlined only where it is called, so it would not be compared.
const NOT_ONLY_INLINE: [&str; 2] = ["-Dalways_inline=noinline", "-D__always_inline__=__noinline__"];

/// Leaves out what depends on the order in which clang writes functions. Not `-w`: clang also reads initializers to find
/// something to warn about.
pub const FLAGS: [&str; 12] = [
    NO_SIZES,
    "-Wno-error",
    "-fno-color-diagnostics",
    "-g0",
    "-fno-lto",
    "-fignore-exceptions",
    "-Xclang",
    "-mno-constructor-aliases",
    "-Xclang",
    "-disable-llvm-passes",
    "-S",
    "-emit-llvm",
];

impl Job {
    pub fn functions_are_kept(&self, dir: &Path, preamble: &[u8], preprocessed: &str) -> io::Result<bool> {
        if lambdas::have_late_constants(preprocessed) || self.values_come_later(dir, preprocessed)? {
            return Ok(false);
        }
        let all = dir.join("all");
        fs::create_dir_all(&all)?;
        fs::copy(dir.join("paths"), all.join("paths"))?;
        let run = |c: &mut Command| c.args(FLAGS).args(["-o", "-"]).output().and_then(if_ok);
        let Some(cold) = self.all_functions(&dir.join("probe.cc"))? else { return Ok(false) };
        let flags = [
            NO_SIZES,
            "-Wno-error",
            "-g0",
            "-fno-lto",
            "-fignore-exceptions",
            "-Xclang",
            "-fmodules-codegen",
            "-Xclang",
            "-fpch-instantiate-templates",
        ];
        let flags: Vec<_> = flags.into_iter().chain(NOT_ONLY_INLINE).collect();
        if !self.precompile(&all, preamble, &flags)? {
            return Ok(false);
        }
        let mut warm = self.clang();
        let flags = warm_flags(&all, preamble.len())?;
        let overlay = flags.iter().skip_while(|f| *f != "-ivfsoverlay");
        let Some(warm) = run(warm.args(overlay).arg(all.join("p.pch")))? else { return Ok(false) };
        fs::remove_dir_all(&all)?;
        let [cold, warm] = [&cold, &warm].map(|out| String::from_utf8_lossy(&out.stdout));
        constants::save(dir, preprocessed, &cold)?;
        preset::save(dir, &cold)?;
        startup::save_safe(dir, &cold)?;
        Ok(startup::are_written(dir, &cold)? && are_same(&read(&cold), &read(&warm)))
    }

    /// Some of Clang's own headers have functions that do not compile unless they are left unused. Those are left out.
    fn all_functions(&self, probe: &Path) -> io::Result<Option<Output>> {
        let mut left_out = Vec::new();
        loop {
            let mut clang = self.clang();
            clang.args(self.forced_includes()).args(["-Xclang", "-femit-all-decls", "-x", "c++"]).args(&left_out);
            let out = clang
                .args(self.in_place_of_source(probe))
                .args(NOT_ONLY_INLINE)
                .args(FLAGS)
                .args(["-o", "-"])
                .output()?;
            let guard = broken_header(&String::from_utf8_lossy(&out.stderr)).and_then(|path| guard(&path));
            let guard = guard.map(|name| format!("-D{name}")).filter(|g| !left_out.contains(g));
            match guard {
                Some(guard) if !out.status.success() && left_out.len() < 8 => left_out.push(guard),
                _ => return if_ok(out),
            }
        }
    }
}

/// `amxintrin.h` of clang, if there is an error in it.
fn broken_header(messages: &str) -> Option<String> {
    let line = messages.lines().find(|l| l.contains("error: ") && l.contains("intrin.h:"))?;
    let path = &line[line.find('/')?..line.find("intrin.h:")? + "intrin.h".len()];
    path.contains("/lib/clang/").then(|| path.to_owned())
}

/// `__AMXINTRIN_H`, which the header defines to be read once.
fn guard(header: &str) -> Option<String> {
    let text = fs::read_to_string(header).ok()?;
    let mut names = text.lines().filter_map(|l| l.strip_prefix("#ifndef ")).map(str::trim);
    names.find(|name| text.contains(&format!("#ifndef {name}\n#define {name}\n"))).map(str::to_owned)
}

/// Each function with its code, and each variable with whether it is constant.
fn read(code: &str) -> HashMap<&str, Vec<String>> {
    let (mut all, mut function) = (HashMap::new(), None::<(&str, Vec<String>)>);
    for line in code.lines() {
        if line == "}" {
            // Clang counts types without a name.
            all.extend(function.take().filter(|(name, _)| !name.contains("$_")));
        } else if let Some((_, body)) = &mut function {
            body.push(normalised(line));
        } else if line.starts_with("define ") {
            let is_shared = !line.starts_with("define internal ");
            function = symbol(line).filter(|_| is_shared).map(|name| (name, Vec::new()));
        } else if let Some(name) = symbol(line).filter(|n| line.starts_with('@') && n.starts_with("_Z")) {
            all.insert(name, vec![line.contains(" constant ").to_string()]);
        }
    }
    all
}

/// The precompiled header does not write each function. That one lacks does not count, unless it has a static variable:
/// then both objects must agree on who sets it.
fn are_same(cold: &HashMap<&str, Vec<String>>, warm: &HashMap<&str, Vec<String>>) -> bool {
    let has_static = |code: &[String]| code.iter().any(|line| line.contains("@_ZZ"));
    cold.iter().all(|(name, code)| warm.get(name).map_or_else(|| !has_static(code), |other| code == other))
}

/// The first `@name` or `@"name"`, where another alphabet is written as `\C3\A4`.
pub fn symbol(line: &str) -> Option<&str> {
    let rest = line.split_once('@')?.1;
    if let Some(quoted) = rest.strip_prefix('"') {
        return quoted.split('"').next();
    }
    rest.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$'))).next()
}

/// `kä` for `k\C3\A4`.
pub fn unescaped(symbol: &str) -> String {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < symbol.len() {
        let code = symbol.get(at + 1..at + 3).filter(|_| symbol.as_bytes()[at] == b'\\');
        let byte = code.and_then(|c| u8::from_str_radix(c, 16).ok());
        out.push(byte.unwrap_or(symbol.as_bytes()[at]));
        at += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Without metadata, comments, and the numbers that make names unique. Names that can be spelled in two ways are left to
/// `names`.
fn normalised(line: &str) -> String {
    let line = line.split(" !").next().unwrap_or_default();
    let line = if line.contains('"') { line } else { line.split(" ;").next().unwrap_or_default() };
    let line = line.trim_end().trim_end_matches(',');
    let is_call = line.split(' ').any(|w| matches!(w, "call" | "invoke"));
    let line = if is_call { without_attributes(line) } else { line.to_owned() };
    let mut parts = line.split('@');
    let first = parts.next().unwrap_or_default().to_owned();
    let line = parts.fold(first, |out, part| {
        let quoted = part.strip_prefix('"').and_then(|rest| rest.split_once('"'));
        let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$');
        let (name, rest) = quoted.unwrap_or_else(|| part.split_at(part.find(|c| !is_plain(c)).unwrap_or(part.len())));
        let is_number = name.bytes().all(|b| b.is_ascii_digit());
        // Clang writes equal texts once, under the first name.
        let is_text = ["__FUNCTION__.", "__func__.", "__PRETTY_FUNCTION__."].iter().any(|t| name.starts_with(t));
        let is_unclear = is_number || is_text || name.contains("$_") || depends_on_order(name.as_bytes());
        out + "@" + if is_unclear { rest } else { part }
    });
    without_numbers(&without_folders(&line))
}

/// `(lambda at a.h:3:4)` for `(lambda at /src/a.h:3:4)`.
fn without_folders(text: &str) -> String {
    let mut parts = text.split(" at ");
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |out, part| {
        let end = part.find(')').unwrap_or(0);
        out + " at " + &part[part[..end].rfind('/').map_or(0, |i| i + 1)..]
    })
}

/// The result, the function and the arguments of a call. Attributes depend on what was written before.
fn without_attributes(call: &str) -> String {
    let call = call.rsplit_once(" #").map_or(call, |(call, _)| call);
    let mut kept = vec!["call"];
    for argument in call.split(", ") {
        let words: Vec<_> = argument.split(' ').collect();
        let is_value = |(i, w): &(usize, &&str)| w.starts_with(['%', '@']) || i + 1 == words.len();
        kept.extend(words.iter().enumerate().filter(is_value).map(|(_, w)| *w));
    }
    kept.join(" ")
}

/// `%struct.A` for `%struct.A.12`.
fn without_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('.') {
        let after = &rest[at + 1..];
        let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let ends = !after[digits..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        let is_number = digits > 0 && ends;
        out += &rest[..at + usize::from(!is_number)];
        rest = &after[if is_number { digits } else { 0 }..];
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_code_and_constants() {
        let code = |limit: &str, body: &str| {
            format!(
                "@_ZZ1fvE1n = linkonce_odr {limit} i32 0, align 4\n@.str = private constant [2 x i8] c\"a\"\n\ndefine linkonce_odr i32 @_Z1fv() #0 {{\n{body}\n}}\n"
            )
        };
        let same = |a: &str, b: &str| are_same(&read(a), &read(b));
        let one = code("global", "  %1 = load i32, ptr @x, align 4, !tbaa !5\n  call void @g(ptr noundef %1) #3");
        let two = code("global", "  %1 = load i32, ptr @x, align 4\n  call void @g(ptr %1) #4");
        assert!(same(&one, &two));
        assert!(!same(&one, &code("constant", "  %1 = load i32, ptr @x, align 4\n  call void @g(ptr %1)")));
        assert!(!same(&one, &code("global", "  call void @g(ptr %1)")));
        for other in ["@h(ptr %1)", "@g(ptr %2)", "@g(i32 5)"] {
            let call = |f: &str| code("global", &format!("  %3 = call noundef i32 {f} #3"));
            assert!(!same(&call("@g(ptr noundef align 8 %1)"), &call(other)), "{other}");
            assert!(same(&call("@g(ptr noundef align 8 %1)"), &call("@g(ptr %1)")));
            assert!(same(&call("@g(ptr @84, i64 %1)"), &call("@g(ptr @1122, i64 %1)")));
            assert!(same(&call("@g(ptr @__func__._Z1av)"), &call("@g(ptr @__func__._Z1bv)")));
        }
        assert!(same(&one, "") && same("", &one));
    }

    #[test]
    fn leaves_out_numbers_of_names() {
        assert_eq!(
            without_numbers("%1 = alloca %\"class.std::a.12\", %struct.B.3.4, 1.5e+00"),
            "%1 = alloca %\"class.std::a\", %struct.B, 1.5e+00"
        );
        assert_eq!(without_folders("A<(lambda at /b/a.h:1:2), 5/2>"), "A<(lambda at a.h:1:2), 5/2>");
        assert_eq!(symbol("define i32 @\"a b\"() {"), Some("a b"));
        assert_eq!(unescaped("k\\C3\\A4x"), "käx");
    }
}
