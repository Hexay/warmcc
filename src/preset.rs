//! Variables that an object shares with others and whose value it already holds.
//!
//! Clang may only find out from a precompiled header what `static const int n = limit();` is. An object with that value
//! does not fit together with one that sets `n` when the program runs: see `codegen`. No reading of the headers finds
//! every such constant. So here a warm object may only hold values that a normal compile with the same headers has
//! shown to be there from the start.

use crate::cache::Cache;
use crate::check::if_ok;
use crate::codegen::{symbol, unescaped};
use crate::names::Names;
use crate::symbols::Place;
use crate::warm::Job;
use crate::{bitcode, globals, symbols};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::{fs, io};

const FILE: &str = "preset";

/// Why a warm compile was thrown away although it worked.
pub const NEW_VALUES: &str = "new variables with a value";

/// `None` if there is no such file, or its format is not understood.
pub fn in_object(path: &Path) -> Option<Names> {
    // Reading a pipe would never end.
    fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let object = fs::read(path).ok()?;
    let found: Vec<(&[u8], Option<Place>)> = match bitcode::unwrapped(&object) {
        Some(bitcode) => globals::shared(bitcode)?.into_iter().map(|(name, place)| (name, Some(place))).collect(),
        None => symbols::all(&object)?.into_iter().map(|s| (s.name, s.shared)).collect(),
    };
    // On macOS each name starts with one more `_`.
    let extra: &[u8] = if object.starts_with(&symbols::MACH_O) { b"_" } else { b"" };
    let found: Vec<_> =
        found.into_iter().map(|(name, place)| (name.strip_prefix(extra).unwrap_or(name), place)).collect();
    Some(values(&found))
}

fn values(found: &[(&[u8], Option<Place>)]) -> Names {
    // The program sets a variable that has a guard.
    let guards: HashSet<_> = found.iter().filter_map(|(name, _)| name.strip_prefix(b"_ZGV")).collect();
    let has_guard = |name: &[u8]| match name.strip_prefix(b"_Z") {
        Some(rest) => guards.contains(rest),
        None => guards.contains([name.len().to_string().as_bytes(), name].concat().as_slice()),
    };
    let shared = found.iter().filter_map(|(name, place)| Some((*name, (*place)?)));
    shared.filter(|(name, _)| !is_made_by_clang(name) && !has_guard(name)).map(hashed).collect()
}

/// Guards, and what goes with a class or exceptions.
fn is_made_by_clang(name: &[u8]) -> bool {
    ["_ZGV", "_ZTV", "_ZTI", "_ZTS", "_ZTT", "_ZTC", "DW.ref."].iter().any(|t| name.starts_with(t.as_bytes()))
}

fn hashed(variable: (&[u8], Place)) -> u64 {
    let mut h = DefaultHasher::new();
    variable.hash(&mut h);
    h.finish()
}

/// The name of a preamble that was built. It gets another one when a header changes.
fn key(dir: &Path) -> Option<&str> {
    dir.file_name()?.to_str()
}

pub fn check(cache: &Cache, dir: &Path, object: &Path) -> Result<(), &'static str> {
    let found = in_object(object).ok_or("unknown kind of object")?;
    let first = read(dir);
    let more = key(dir).map(|key| cache.known_names(key)).unwrap_or_default();
    let are_known = found.iter().all(|v| first.contains(v) || more.contains(v));
    are_known.then_some(()).ok_or(NEW_VALUES)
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
        let place = if kind == "constant" { Place::ReadOnly } else { Place::Writable };
        Some((unescaped(symbol(line)?), is_shared.then_some(place)))
    };
    let found: Vec<_> = variables.filter_map(read).collect();
    let found: Vec<_> = found.iter().map(|(name, place)| (name.as_bytes(), *place)).collect();
    write(dir, &values(&found))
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
        let late = "constexpr int lim(); inline const int& a() { static const int n = LIM; return n; }\n\
            inline int& b() { static int m = LIM; return m; } inline const int top = LIM; inline int other = LIM;\n\
            struct V { virtual ~V() {} }; constexpr int lim() { return 100; }\n\
            const void* all[] = {&a(), &b(), &top, &other, new V};";
        for (name, value) in [("late", "lim()"), ("early", "100")] {
            fs::write(dir.join(format!("{name}.cc")), late.replace("LIM", value)).unwrap();
        }
        for target in ["x86_64-linux-gnu", "i386-linux-gnu", "arm64-apple-macosx11"] {
            for more in ["-fPIC", "-O2", "-fdata-sections", "-flto", "-flto=thin"] {
                let found = |name: &str| {
                    let (source, object) = (dir.join(format!("{name}.cc")), dir.join("a.o"));
                    let mut clang = Command::new("clang++");
                    clang.args(["-target", target, "-std=c++17", more, "-c"]).arg(source).arg("-o").arg(&object);
                    assert!(clang.status().unwrap().success());
                    in_object(&object).unwrap()
                };
                let (late, early) = (found("late"), found("early"));
                assert_eq!((early.len(), (&early - &late).len()), (4, 2), "{target} {more}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
