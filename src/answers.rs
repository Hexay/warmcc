//! Concepts whose answer changes after a header asked.
//!
//! Clang remembers the first answer for the rest of a file, as in "can a `Point` be printed?", but forgets it in a
//! precompiled header. So warmcc lists the questions that the headers ask, with their answers, and asks them again after
//! the source. If an answer is another one by then, the source is compiled normally.

use crate::cache::Cache;
use crate::check::if_ok;
use crate::declarations::words;
use crate::deps;
use crate::instrument::instrument;
use crate::question::{PLACE, complaints, has_lambda, is_about_local_type, names_other_type, ways_to_ask};
use crate::skeleton::skeleton;
use crate::text::{normalised, without_comments};
use crate::warm::{Job, hash, warm_flags};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};
use std::{fs, io};

const FILE: &str = "questions";
const REMEMBERED: &str = "answers";
/// Real headers take a few seconds.
const PATIENCE: Duration = Duration::from_secs(60);
/// Exists if clang cannot leave out the bodies of functions, as before version 20.
const BODIES: &str = "with-bodies";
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

/// What clang dumps. `None` if it fails, or takes too long: each question can multiply those that others ask.
fn list_questions(clang: &mut Command, file: &Path) -> io::Result<Option<String>> {
    let said = file.with_extension("said");
    let mut child = clang.stdout(fs::File::create(file)?).stderr(fs::File::create(&said)?).spawn()?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > PATIENCE {
            child.kill()?;
            child.wait()?;
            return Ok(None);
        }
        sleep(Duration::from_millis(5));
    };
    let dump = String::from_utf8_lossy(&fs::read(file)?).into_owned();
    fs::remove_file(file)?;
    if_ok(Output { status, stdout: Vec::new(), stderr: fs::read(said)? }).map(|ok| ok.map(|_| dump))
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
        let Some(rewritten) = instrument(preprocessed) else { return fs::write(list, "").map(|()| true) };
        if rewritten.unclear {
            return Ok(false);
        }
        let constraints = rewritten.constraints;
        let probe = dir.join("probe.cc");
        fs::write(&probe, rewritten.text + "\n" + KNOWN)?;
        let mut c = self.clang();
        c.args(["-w", "-fsyntax-only", "-fno-color-diagnostics", "-Xclang", "-ast-dump"]);
        c.args(["-Xclang", "-ast-dump-filter=__wcc_", "-x", "c++"]).arg(&probe);
        let Some(dump) = list_questions(&mut c, &dir.join("dump"))? else { return Ok(false) };
        let mut questions = read(&dump);
        if questions.remove(&(-1, vec!["__wcc_t<int>".to_owned()])).is_none() {
            return Ok(false);
        }
        // For each question the lines that ask it. If clang takes none, nobody knows whether the answer still holds.
        let (mut definitions, mut lines) = (BTreeMap::new(), Vec::new());
        for (id, ((n, arguments), yes)) in questions.iter().enumerate() {
            let Some(constraint) = usize::try_from(*n).ok().and_then(|n| constraints.get(n)) else { return Ok(false) };
            if has_lambda(arguments) || (constraint.in_std && !arguments.iter().any(|a| names_other_type(a))) {
                continue;
            }
            if !constraint.can_be_asked {
                return Ok(false);
            }
            if !constraint.definition.is_empty() {
                definitions.insert(n, vec![constraint.definition.clone()]);
            }
            lines.push(ways_to_ask(id, constraint, arguments, *yes));
        }
        let groups: Vec<_> = definitions.into_values().chain(lines).collect();
        let local: Vec<_> = groups.iter().map(|ways| is_about_local_type(ways)).collect();
        let mut dropped = vec![false; groups.len()];
        let numbered = |(group, ways): (usize, Vec<String>)| ways.into_iter().map(move |way| (group, way));
        let mut alive: Vec<_> = groups.iter().map(Vec::len).collect();
        let mut lines: Vec<_> = groups.into_iter().enumerate().flat_map(numbered).collect();
        for _ in 0..6 {
            if alive.iter().zip(&dropped).any(|(ways, dropped)| *ways == 0 && !dropped) {
                return Ok(false);
            }
            let questions = lines.iter().map(|(_, line)| line.as_str()).collect::<Vec<_>>().join("\n");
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
            let said = complaints(&messages);
            if said.changed || said.rejected.is_empty() {
                return Ok(false);
            }
            for number in said.rejected {
                let Some((group, line)) = lines.get_mut(number.wrapping_sub(1)).filter(|(_, l)| !l.is_empty()) else {
                    continue;
                };
                line.clear();
                alive[*group] -= 1;
                dropped[*group] = local[*group] && said.unknown.contains(&number);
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
}
