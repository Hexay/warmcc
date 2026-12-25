//! Concepts whose answer changes after a header asked.
//!
//! Clang remembers the first answer for the rest of a file, as in "can a `Point` be printed?", but forgets it in a
//! precompiled header. So warmcc lists the questions that the headers ask, with their answers, and asks them again after
//! the source. If an answer is another one by then, the source is compiled normally.

use crate::cache::Cache;
use crate::check::if_ok;
use crate::declarations::words;
use crate::deps;
use crate::instrument::{Constraint, instrument};
use crate::skeleton::skeleton;
use crate::text::{is_word, normalised, without_comments};
use crate::warm::{Job, hash, warm_flags};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::SystemTime;
use std::{fs, io};

const FILE: &str = "questions";
const REMEMBERED: &str = "answers";
/// Exists if clang cannot leave out the bodies of functions, as before version 20.
const BODIES: &str = "with-bodies";
/// Name of the text with the questions in clang's messages.
const PLACE: &str = "warmcc-question";
/// Always asked, to see that the list can be read.
const KNOWN: &str = "constexpr bool __wcc_known = ::__wcc_asked<-1, ::__wcc_t<int>>;\n";

/// Number of a constraint and its arguments, as in `__wcc_t<int>`.
type Question = (i32, Vec<String>);

/// Questions with their answers, from the dump of a rewritten text.
fn read(dump: &str) -> BTreeMap<Question, bool> {
    let mut out = BTreeMap::new();
    let mut current: Option<(bool, Vec<&str>)> = None;
    for line in dump.lines().chain(["VarTemplateSpecializationDecl"]) {
        if line.contains("VarTemplateSpecializationDecl") {
            if let Some((yes, list)) = current.take()
                && let Some((n, arguments)) = list.split_first()
                && let Ok(n) = n.parse()
            {
                *out.entry((n, arguments.iter().map(|a| (*a).to_owned()).collect())).or_insert(false) |= yes;
            }
            let mut names = words(line);
            current = names.find(|w| matches!(*w, "__wcc_asked" | "__wcc_yes")).map(|w| (w == "__wcc_yes", Vec::new()));
        } else if let Some((_, list)) = &mut current
            && let Some((_, argument)) = line.split_once("TemplateArgument ")
            && let Some(argument) = ["integral ", "type "].iter().find_map(|kind| argument.strip_prefix(kind))
        {
            // Clang 18 has no quotes around numbers. `'A':'n::A'` if it was not written with its full name.
            let full = argument.rsplit("':'").next().unwrap_or(argument);
            list.push(full.trim_matches('\''));
        }
    }
    out
}

/// Whether a type is, or contains, one that a project may complete or extend.
fn names_other_type(argument: &str) -> bool {
    const KEYWORDS: &str = " const volatile unsigned signed char short int long float double bool void wchar_t char8_t \
        char16_t char32_t __int128 nullptr_t noexcept true false __wcc_t __wcc_v restrict _Float16 __float128 ";
    let mut in_std = false;
    let mut at = 0;
    argument.split(|c| !is_word(c)).any(|word| {
        let after = &argument[(at + word.len()).min(argument.len())..];
        let qualified = argument[..at].ends_with("::");
        at += word.len() + after.chars().next().map_or(0, char::len_utf8);
        if word.is_empty() || word.starts_with(|c: char| c.is_ascii_digit()) {
            return false;
        }
        in_std = if qualified { in_std } else { matches!(word, "std" | "__gnu_cxx") };
        !in_std && !KEYWORDS.contains(&format!(" {word} "))
    })
}

/// One line of C++ that fails to compile if the answer has changed. Clang ignores access where it instantiates explicitly.
fn ask_again(id: usize, constraint: &Constraint, arguments: &[String], yes: bool) -> Option<String> {
    let (mut parameters, mut names, mut values) = (Vec::new(), Vec::new(), Vec::new());
    for (i, argument) in arguments.iter().enumerate() {
        let (kind, value) = argument.trim_start_matches("::").strip_prefix("__wcc_")?.split_once('<')?;
        parameters.push(format!("{} A{i}", if kind == "t" { "class" } else { "auto" }));
        names.push(format!("A{i}"));
        values.push(value.strip_suffix('>')?.trim().replace("(anonymous namespace)::", ""));
    }
    let (parameters, names, values) = (parameters.join(", "), names.join(", "), values.join(", "));
    // Nobody can name these, so nobody can declare anything for them alone.
    if values.contains("(lambda") || values.contains("(unnamed") {
        return None;
    }
    let name = &constraint.name;
    Some(format!(
        "template <{parameters}> struct __wcc_{id} {{ static_assert({name}<{names}> == {yes}); }}; template struct __wcc_{id}<{values}>;"
    ))
}

/// Lines that clang complains about, and whether an answer is another one.
fn complaints(messages: &str) -> (BTreeSet<usize>, bool) {
    let (mut lines, mut changed) = (BTreeSet::new(), false);
    for message in messages.lines().filter(|m| m.contains("error: ")) {
        changed |= message.contains("static assertion failed") && message.starts_with(PLACE);
        let place = message.strip_prefix(PLACE).and_then(|m| m.strip_prefix(':'));
        lines.extend(place.and_then(|p| p.split(':').next()?.parse::<usize>().ok()));
    }
    (lines, changed)
}

/// A second clang that asks the questions after a source, while the first one compiles it.
pub struct Asking {
    clang: Child,
    text: PathBuf,
}

impl Asking {
    pub fn all_as_before(mut self) -> bool {
        self.clang.wait().is_ok_and(|s| s.success())
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        let _ = self.clang.kill();
        let _ = self.clang.wait();
        let _ = fs::remove_file(&self.text);
    }
}

impl Job {
    /// Lists the questions about types of the project in `questions`. False if a header changes the answer of another.
    pub fn answers_are_kept(&self, dir: &Path, len: usize, preprocessed: &str) -> io::Result<bool> {
        let list = dir.join(FILE);
        let Some((text, constraints)) = instrument(preprocessed) else { return fs::write(list, "").map(|()| true) };
        let probe = dir.join("probe.cc");
        fs::write(&probe, text + "\n" + KNOWN)?;
        let mut c = self.clang();
        c.args(["-w", "-fsyntax-only", "-fno-color-diagnostics", "-Xclang", "-ast-dump"]);
        c.args(["-Xclang", "-ast-dump-filter=__wcc_", "-x", "c++"]).arg(&probe);
        let Some(dump) = if_ok(c.output()?)? else { return Ok(false) };
        let mut questions = read(&String::from_utf8_lossy(&dump.stdout));
        if questions.remove(&(-1, vec!["__wcc_t<int>".to_owned()])).is_none() {
            return Ok(false);
        }
        let defined = || constraints.iter().filter(|c| !c.definition.is_empty());
        let mut lines: Vec<String> = defined().map(|c| c.definition.clone()).collect();
        // Clauses of the project. If they cannot be asked again, nobody knows whether they still hold.
        let ours = defined().enumerate().filter(|(_, c)| !c.in_system_header).map(|(i, _)| i + 1);
        let ours: BTreeSet<_> = ours.collect();
        for (id, ((n, arguments), yes)) in questions.iter().enumerate() {
            let Some(constraint) = usize::try_from(*n).ok().and_then(|n| constraints.get(n)) else { continue };
            if !constraint.in_system_header || arguments.iter().any(|a| names_other_type(a)) {
                lines.extend(ask_again(id, constraint, arguments, *yes));
            }
        }
        // Clang can print types that have no name here, such as those inside functions. Leave out what it rejects.
        for _ in 0..4 {
            let questions = lines.join("\n");
            fs::write(&probe, [&self.source[..len], after_source(&questions).as_bytes()].concat())?;
            let mut c = self.asking(dir, len, &probe)?;
            let out: Output = c.output()?;
            let messages = String::from_utf8_lossy(&out.stderr).into_owned();
            if if_ok(out)?.is_some() {
                return fs::write(list, questions).map(|()| true);
            }
            if messages.contains("unknown argument") {
                fs::write(dir.join(BODIES), "")?;
                continue;
            }
            let (rejected, changed) = complaints(&messages);
            if changed || rejected.is_empty() || !rejected.is_disjoint(&ours) {
                return Ok(false);
            }
            for line in rejected {
                lines.get_mut(line.wrapping_sub(1)).map(String::clear);
            }
        }
        Ok(false)
    }

    /// Reads a text in place of the source, if possible without the bodies of its functions.
    fn asking(&self, dir: &Path, len: usize, text: &Path) -> io::Result<Command> {
        let mut c = self.clang();
        c.args(warm_flags(dir, len)?).args(["-w", "-fsyntax-only"]);
        if !dir.join(BODIES).exists() {
            c.args(["-Xclang", "-skip-function-bodies"]);
        }
        c.args([
            "-fno-color-diagnostics",
            "-fno-caret-diagnostics",
            "-ferror-limit=0",
            "-Wno-fatal-errors",
            "-x",
            "c++",
        ]);
        c.args(self.in_place_of_source(text));
        Ok(c)
    }

    /// Whether the answers were as before when everything but the bodies of functions was the same. Also returns the
    /// other headers read then; the caller must see that they are still the ones.
    pub fn asked_before(&self, dir: &Path, len: usize) -> Option<Vec<String>> {
        let known = fs::read_to_string(dir.join(REMEMBERED)).ok()?;
        let mut lines = known.lines();
        lines.next().filter(|first| *first == self.outline(len))?;
        let is_same = |line: &str| {
            let (path, stamp) = line.split_once('\t')?;
            (deps::stamp(Path::new(path)).as_deref() == Some(stamp)).then(|| path.to_owned())
        };
        lines.map(is_same).collect()
    }

    /// `text` is that of the source and the `others`, read after `started`.
    pub fn remember_answers(&self, dir: &Path, len: usize, others: &[String], text: &str, started: SystemTime) {
        // Either may read differently next time without a change to any of these files.
        let settled = others.iter().all(|p| deps::is_older(Path::new(p), started))
            && !["__has_include", "__has_embed"].iter().any(|q| text.contains(q));
        let stamps: Option<Vec<_>> =
            others.iter().map(|p| Some(format!("{p}\t{}", deps::stamp(Path::new(p))?))).collect();
        if let Some(stamps) = stamps.filter(|_| settled) {
            let lines: Vec<_> = std::iter::once(self.outline(len)).chain(stamps).collect();
            let _ = fs::write(dir.join(REMEMBERED), lines.join("\n"));
        }
    }

    fn outline(&self, len: usize) -> String {
        hash(&[skeleton(&without_comments(&normalised(&self.source[len..]))).as_bytes()])
    }

    /// Starts asking again. `None` if the headers asked nothing.
    pub fn ask(&self, cache: &Cache, dir: &Path, len: usize) -> io::Result<Option<Asking>> {
        let questions = fs::read_to_string(dir.join(FILE))?;
        if questions.trim().is_empty() {
            return Ok(None);
        }
        let text = cache.temporary();
        fs::write(&text, [&self.source[..], after_source(&questions).as_bytes()].concat())?;
        let mut c = self.asking(dir, len, &text)?;
        let clang = c.stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        Ok(Some(Asking { clang, text }))
    }
}

fn after_source(questions: &str) -> String {
    format!("\n#line 1 \"{PLACE}\"\n{questions}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_clang_dumps() {
        let dump = "| |-VarTemplateSpecializationDecl 0x1 <h:1:1> col:5 used __wcc_asked 'const bool' constexpr\n\
            | | |-TemplateArgument integral '3'\n| | |-TemplateArgument pack '<__wcc_t<n::P &>>'\n\
            | | | |-TemplateArgument type '__wcc_t<n::P &>'\n\
            | |-VarTemplateSpecializationDecl 0x2 <h:1:1> col:5 __wcc_yes 'const bool'\n\
            | | |-TemplateArgument integral '3'\n| | |-TemplateArgument type '__wcc_t<P &>':'__wcc_t<n::P &>'\n\
            | `-VarTemplateSpecializationDecl 0x2 <h:1:1> col:5 __wcc_asked 'const bool'\n\
            |   |-TemplateArgument integral 4\n";
        let expected = [((3, vec!["__wcc_t<n::P &>".to_owned()]), true), ((4, vec![]), false)];
        assert_eq!(read(dump), BTreeMap::from(expected));
    }

    #[test]
    fn knows_types_of_the_project() {
        for own in ["__wcc_t<n::P &>", "__wcc_t<std::vector<P>>", "__wcc_t<const P>", "__wcc_v<E::a>"] {
            assert!(names_other_type(own), "{own}");
        }
        for other in
            ["__wcc_t<const std::vector<unsigned int, std::allocator<int>> &>", "__wcc_v<3>", "__wcc_t<char *>"]
        {
            assert!(!names_other_type(other), "{other}");
        }
    }
}
