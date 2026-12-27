//! Whether clang writes every variable of a preamble that the program sets when it starts.
//!
//! Clang leaves out one that nothing uses if setting it has no other effect, as in `static float scale = dpi / 96;`. A
//! normal compile keeps its place in the order all the same. From a precompiled header it gets a place once something
//! names it, which can be after variables that are computed from it.
//!
//! Those of templates may also move in front of the source's own variables, so `FOLLOWERS` stands for these.

use crate::cache::{Cache, Entry};
use crate::check::if_ok;
use crate::codegen::{FLAGS, symbol};
use crate::deps;
use crate::names::Names;
use crate::preset::hashed;
use crate::skeleton::outline;
use crate::warm::{Job, hash};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::{fs, io};

/// Why a warm compile was thrown away although it worked.
pub const STARTED: &str = "sets a template's variable at startup";

const INITIALIZER: &str = "__cxx_global_var_init";

/// Variables as a source can have them after its headers.
pub const FOLLOWERS: &str = "
int warmcc_start();
inline int warmcc_last = warmcc_start();
template <class WarmccT> struct WarmccLast { static int warmcc_value; };
template <class WarmccT> int WarmccLast<WarmccT>::warmcc_value = warmcc_start();
int warmcc_use() { return WarmccLast<int>::warmcc_value; }
";

/// Whether the followers are all that the program sets when it starts.
pub fn only_followers(code: &str) -> bool {
    code.contains("@llvm.global_ctors = appending global [2 x ") && !code.contains("@__tls_init")
}

/// Counts them in the preamble's code as a normal compile writes it.
pub fn save(dir: &Path, code: &str) -> io::Result<()> {
    fs::write(dir.join("startup"), in_order(&initializers(code)).to_string())
}

/// `all` is the code with everything that a normal compile leaves out.
pub fn are_written(dir: &Path, all: &str) -> io::Result<bool> {
    let all = initializers(all);
    let is_lost = |i: &Initializer| i.is_of_template() && !i.has_effect;
    Ok(!all.iter().any(is_lost) && fs::read_to_string(dir.join("startup"))? == in_order(&all).to_string())
}

/// The variables of templates that clang does not set late in `code`: they are constant, or setting them has an effect.
fn safe(code: &str) -> Names {
    let all = initializers(code);
    // Clang does not say which one it sets if no other object sees it, but one without an effect has code that names it.
    let late: HashSet<_> = all.iter().filter(|i| !i.has_effect).flat_map(|i| &i.names).copied().collect();
    let defined = code.lines().filter(|l| l.starts_with('@') && !l.contains(" external ")).filter_map(symbol);
    defined.filter(|name| is_of_template(name) && !late.contains(name)).map(|name| hashed(&name.as_bytes())).collect()
}

/// Takes the code of all that the headers define.
pub fn save_safe(dir: &Path, code: &str) -> io::Result<()> {
    fs::write(dir.join("safe"), safe(code).iter().map(|n| format!("{n}\n")).collect::<String>())
}

/// Finds the variables that a warm object may set late, among those that `may_start`. A source can be the first to use
/// one of a template, so no look at the headers finds these. `known` is what a look at the source found.
pub fn check<'a>(
    dir: &Path,
    may_start: impl Iterator<Item = &'a [u8]>,
    known: impl FnOnce() -> Names,
) -> Result<(), &'static str> {
    let is_local = |name: &[u8]| name.starts_with(b"_ZZ") || name.starts_with(b"_ZGV");
    let is_ours = |name: &&[u8]| !is_local(name) && str::from_utf8(name).is_ok_and(is_of_template);
    let mut unknown: Names = may_start.filter(is_ours).map(|name| hashed(&name)).collect();
    if !unknown.is_empty() {
        let safe = fs::read_to_string(dir.join("safe")).unwrap_or_default();
        let safe: Names = safe.lines().filter_map(|l| l.parse().ok()).collect();
        unknown.retain(|name| !safe.contains(name));
    }
    if unknown.is_empty() || unknown.is_subset(&known()) { Ok(()) } else { Err(STARTED) }
}

impl Job {
    /// Where the safe variables of the source are kept. It changes with all that can decide how they are set.
    pub fn safe_key(&self, dir: &Path, text: &str) -> String {
        hash(&[dir.as_os_str().as_encoded_bytes(), outline(text).as_bytes()])
    }

    /// Looks for safe variables in the source itself.
    pub fn learn_safe(&self, cache: &Cache, entry: &Entry, dir: &Path) -> io::Result<()> {
        let own = dir.join(format!("learn-{}", std::process::id()));
        fs::create_dir_all(&own)?;
        let (source, depfile) = (own.join("a.cc"), own.join("a.d"));
        fs::write(&source, &self.source)?;
        let mut clang = self.clang();
        clang.args(self.forced_includes()).args(["-x", "c++"]).args(self.in_place_of_source(&source));
        // The same files as a warm compile lists, or the key would never match.
        let list = if self.compile.depfile.is_some() && self.compile.system_deps { "-MD" } else { "-MMD" };
        clang.args(FLAGS).args(["-w", list, "-MT", "x", "-MF"]).arg(&depfile).args(["-o", "-"]);
        let code = clang.output().and_then(if_ok);
        let others = deps::others(&depfile, entry.read_headers().map(|h| h.path.as_str()));
        fs::remove_dir_all(own)?;
        if let (Some(code), Some(others)) = (code?, others) {
            let key = self.safe_key(dir, &self.text_after(entry, &others));
            cache.remember_names(&key, &safe(&String::from_utf8_lossy(&code.stdout)));
        }
        Ok(())
    }
}

struct Initializer<'a> {
    /// Empty if clang does not name it, as for one that no other object sees.
    variable: &'a str,
    has_effect: bool,
    /// What belongs to a template in its code, and the variable.
    names: Vec<&'a str>,
}

impl Initializer<'_> {
    fn is_of_template(&self) -> bool {
        is_of_template(self.variable)
    }
}

/// How many there are that clang sets in the order of the text.
fn in_order(all: &[Initializer]) -> usize {
    all.iter().filter(|i| !i.is_of_template() && !i.variable.ends_with("warmcc_last")).count()
}

fn initializers(code: &str) -> Vec<Initializer<'_>> {
    let variables = variables(code);
    let pure = pure_attributes(code);
    let (mut found, mut function, mut guard) = (Vec::new(), None, None);
    for line in code.lines() {
        if line.starts_with("define ") {
            function = symbol(line).filter(|name| name.starts_with(INITIALIZER)).map(|name| (name, false, Vec::new()));
        } else if let Some((name, has_effect, names)) = &mut function {
            let words = line.split([' ', ',', '(', ')']).filter_map(|word| word.strip_prefix('@'));
            let words: Vec<_> = words.map(|w| w.trim_matches('"')).collect();
            // For macOS, clang names the variable only here.
            guard = guard.or(words.iter().find(|w| w.starts_with("_ZGV")).copied());
            names.extend(words.into_iter().filter(|w| is_of_template(w)));
            *has_effect |= is_call(line) && !line.split([' ', ',']).any(|word| pure.contains(word));
            if line == "}" {
                let variable = variables.get(name).copied().or(guard.take()).unwrap_or_default();
                names.extend(Some(variable).filter(|v| is_of_template(v)));
                found.push(Initializer { variable, has_effect: *has_effect, names: std::mem::take(names) });
                function = None;
            }
        }
    }
    found
}

/// Names such as `#4`, which calls of functions have that only read, as `strlen`. Clang does not count these as effects.
fn pure_attributes(code: &str) -> HashSet<&str> {
    let groups = code.lines().filter_map(|l| l.strip_prefix("attributes ")?.split_once(" = "));
    groups
        .filter(|(_, what)| ["memory(read)", "memory(none)"].iter().any(|m| what.contains(m)))
        .map(|(n, _)| n)
        .collect()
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
        let look =
            |code: &str| initializers(code).iter().map(|i| (i.is_of_template(), i.has_effect)).collect::<Vec<_>>();
        assert_eq!(look(&code("@_ZN1AIiE1nE", call)), [(true, true)]);
        assert_eq!(look(&code("@_ZN1A1nE", call)), [(false, true)]);
        assert_eq!(look(&code("null", call)), [(false, true)]);
        for body in
            ["  %1 = load i32, ptr @x, align 4", "  %1 = call ptr @llvm.invariant.start.p0(i64 4, ptr @_ZN1AIiE1nE)"]
        {
            assert_eq!(look(&code("@_ZN1AIiE1nE", body)), [(true, false)], "{body}");
        }
        let pure = code("@_ZN1AIiE1nE", "  %1 = call noundef i64 @strlen(ptr %0) #4")
            + "attributes #4 = { nounwind memory(read) }\n";
        assert_eq!(look(&pure), [(true, false)]);
        assert_eq!(look(&pure.replace("#4\n}", "#4\n  call void @g() #5\n}")), [(true, true)]);
        assert_eq!(in_order(&initializers(&code("@warmcc_last", call))), 0);
        let mac = "  store i8 1, ptr @_ZGVN1AIiE1nE, align 8";
        assert_eq!(look(&code("null", mac).replace("ptr @null", "ptr null")), [(true, false)]);
        assert!(look("define void @f() {\n  call void @g()\n}\n").is_empty());
    }

    #[test]
    fn finds_template_arguments() {
        assert!(is_of_template("_ZN1AIiE1nE") && is_of_template("_ZTHN2IdIiE1nE"));
        assert!(!is_of_template("_ZN2Id1IE") && !is_of_template("kScale") && !is_of_template("_ZN1a5queueE"));
    }
}
