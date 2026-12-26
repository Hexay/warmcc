//! Variables that an object shares with others, and who sets them.
//!
//! Clang may only find out from a precompiled header what `static const int n = limit();` is. An object with that value
//! does not fit together with one that sets `n` when the program runs: see `codegen`. No reading of the headers finds
//! every such variable. So here a warm object may only hold what a normal compile with the same headers has shown: for
//! each variable the same kind of content, and a guard or none.

use crate::cache::Cache;
use crate::check::if_ok;
use crate::codegen::{symbol, unescaped};
use crate::names::Names;
use crate::symbols::Content;
use crate::warm::Job;
use crate::{bitcode, globals, symbols};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::{fs, io};

const FILE: &str = "preset";

/// Why a warm compile was thrown away although it worked.
pub const NEW_VARIABLES: &str = "new shared variables";

const SET_IN_LAMBDA: &str = "a lambda sets a shared variable";

/// A variable, what the object holds for it, and whether it has a guard.
type Variable<'a> = (&'a [u8], Content, bool);

/// `None` if there is no such file, or its format is not understood.
pub fn in_object(path: &Path) -> Option<Names> {
    Some(variables(&contents(path)?)?.iter().map(hashed).collect())
}

fn contents(path: &Path) -> Option<Vec<u8>> {
    // Reading a pipe would never end.
    fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    fs::read(path).ok()
}

fn variables(object: &[u8]) -> Option<Vec<Variable<'_>>> {
    let found: Vec<(&[u8], Option<Content>)> = match bitcode::unwrapped(object) {
        Some(bitcode) => globals::shared(bitcode)?.into_iter().map(|(name, content)| (name, Some(content))).collect(),
        None => symbols::all(object)?.into_iter().map(|s| (s.name, s.shared)).collect(),
    };
    // On macOS each name starts with one more `_`.
    let extra: &[u8] = if object.starts_with(&symbols::MACH_O) { b"_" } else { b"" };
    Some(with_guards(
        found.into_iter().map(|(name, content)| (name.strip_prefix(extra).unwrap_or(name), content)).collect(),
    ))
}

fn with_guards(found: Vec<(&[u8], Option<Content>)>) -> Vec<Variable<'_>> {
    // In its own storage, a thread-local variable and its guard have this in front.
    let inner = |name: &[u8]| name.strip_prefix(b"__emutls_v.").map_or(0, |_| b"__emutls_v.".len());
    let guards: HashSet<_> = found.iter().filter_map(|(name, _)| name[inner(name)..].strip_prefix(b"_ZGV")).collect();
    let has_guard = |name: &[u8]| match name.strip_prefix(b"_Z") {
        Some(rest) => guards.contains(rest),
        None => guards.contains([name.len().to_string().as_bytes(), name].concat().as_slice()),
    };
    let shared = found.iter().filter_map(|(name, content)| Some((*name, (*content)?)));
    let shared = shared.filter(|(name, _)| !is_made_by_clang(name));
    shared.map(|(name, content)| (name, content, has_guard(&name[inner(name)..]))).collect()
}

/// Clang writes a lambda only where it is called, so its code was never compared.
fn is_set_in_lambda((name, _, has_guard): &Variable) -> bool {
    let has = |part: &[u8]| name.windows(part.len()).any(|w| w == part);
    *has_guard && has(b"Ul") && has(b"_cl")
}

/// Guards, and what goes with a class or exceptions.
fn is_made_by_clang(name: &[u8]) -> bool {
    ["_ZGV", "_ZTV", "_ZTI", "_ZTS", "_ZTT", "_ZTC", "DW.ref."].iter().any(|t| name.starts_with(t.as_bytes()))
}

fn hashed(state: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    state.hash(&mut h);
    h.finish()
}

/// The name of a preamble that was built. It gets another one when a header changes.
fn key(dir: &Path) -> Option<&str> {
    dir.file_name()?.to_str()
}

pub fn check(cache: &Cache, dir: &Path, object: &Path) -> Result<(), &'static str> {
    let object = contents(object).ok_or("no object file")?;
    let found = variables(&object).ok_or("unknown kind of object")?;
    if found.iter().any(is_set_in_lambda) {
        return Err(SET_IN_LAMBDA);
    }
    let first = read(dir);
    let more = key(dir).map(|key| cache.known_names(key)).unwrap_or_default();
    let are_known = found.iter().map(hashed).all(|v| first.contains(&v) || more.contains(&v));
    are_known.then_some(()).ok_or(NEW_VARIABLES)
}

/// Takes what a normal compile with the headers of `dir` showed.
pub fn learn(cache: &Cache, dir: &Path, found: &Names) {
    if let Some(key) = key(dir) {
        cache.remember_names(key, &(&cache.known_names(key) | found));
    }
}

/// Takes the `code` that clang writes for all functions of the headers.
pub fn save(dir: &Path, code: &str) -> io::Result<()> {
    let variables = code.lines().filter(|l| l.starts_with('@'));
    let read = |line: &str| {
        let is_shared = line.contains(" linkonce_odr ") || line.contains(" weak_odr ");
        let kind = line.split(' ').find(|w| matches!(*w, "constant" | "global"))?;
        let value = line.split(", comdat").next()?.split(", align").next()?;
        let is_zero = [" zeroinitializer", " 0", " null", " false", " undef"].iter().any(|z| value.ends_with(z));
        let content = match kind {
            "constant" => Content::Fixed,
            _ if is_zero => Content::Zero,
            _ => Content::Value,
        };
        Some((unescaped(symbol(line)?), is_shared.then_some(content)))
    };
    let found: Vec<_> = variables.filter_map(read).collect();
    let found: Vec<_> = found.iter().map(|(name, content)| (name.as_bytes(), *content)).collect();
    write(dir, &with_guards(found).iter().map(hashed).collect())
}

fn read(dir: &Path) -> Names {
    let text = fs::read_to_string(dir.join(FILE)).unwrap_or_default();
    text.lines().filter_map(|l| l.parse().ok()).collect()
}

fn write(dir: &Path, values: &Names) -> io::Result<()> {
    fs::write(dir.join(FILE), values.iter().map(|v| format!("{v}\n")).collect::<String>())
}

impl Job {
    /// Compiles the source normally and adds what that shows, so that most warm compiles find all their variables known.
    pub fn add_preset(&self, dir: &Path) -> io::Result<()> {
        let own = dir.join("normal");
        fs::create_dir_all(&own)?;
        let (source, object) = (own.join("a.cc"), own.join("a.o"));
        fs::write(&source, &self.source)?;
        let mut clang = self.clang();
        clang.args(self.forced_includes()).args(["-w", "-c", "-o"]).arg(&object).args(["-x", "c++"]);
        // A source with a mistake in it is common while someone writes it.
        let is_ok = if_ok(clang.args(self.in_place_of_source(&source)).output()?)?.is_some();
        let found = if is_ok { in_object(&object) } else { None }.unwrap_or_default();
        fs::remove_dir_all(own)?;
        write(dir, &(&read(dir) | &found))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn tells_early_values_from_late_ones() {
        let dir = std::env::temp_dir().join(format!("warmcc-preset-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = |early: &str, late: &str| {
            format!(
                "constexpr int lim();\n\
                struct A {{ int v; constexpr A(int); constexpr ~A() {{}} }};\n\
                struct B {{ int v; constexpr B(int); constexpr ~B() {{ if (v) gone(v); }} static void gone(int); }};\n{early}\
                inline auto fixed = []() -> auto& {{ static const int n = lim(); return n; }};\n\
                inline auto value = []() -> auto& {{ static int n = lim(); return n; }};\n\
                inline auto zero = []() -> auto& {{ static A a{{0}}; return a; }};\n\
                inline auto guarded = []() -> auto& {{ static B b{{100}}; return b; }};\n{late}\
                const void* all[] = {{&fixed(), &value(), &zero(), &guarded()}};\n"
            )
        };
        let bodies =
            "constexpr int lim() { return 100; }\nconstexpr A::A(int v) : v(v) {}\nconstexpr B::B(int v) : v(v) {}\n";
        fs::write(dir.join("early.cc"), source(bodies, "")).unwrap();
        fs::write(dir.join("late.cc"), source("", bodies)).unwrap();
        for target in ["x86_64-linux-gnu", "i386-linux-gnu", "arm64-apple-macosx11"] {
            for more in ["-fPIC", "-O2", "-fdata-sections", "-flto", "-flto=thin"] {
                let found = |name: &str| {
                    let (source, object) = (dir.join(format!("{name}.cc")), dir.join("a.o"));
                    let mut clang = Command::new("clang++");
                    clang.args(["-target", target, "-std=c++20", more, "-c"]).arg(source).arg("-o").arg(&object);
                    assert!(clang.status().unwrap().success());
                    in_object(&object).unwrap()
                };
                let (late, early) = (found("late"), found("early"));
                // Only of the two classes does clang find out more if it comes early.
                assert_eq!((late.len(), (&early - &late).len()), (early.len(), 2), "{target} {more}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
