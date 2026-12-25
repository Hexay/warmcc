//! Whether a source completes a class from its headers and leaves a private field unused; see `fields`.
//!
//! Text only shows some uses for certain. For the rest, a second clang prints the classes after it has read the source.

use crate::cache::Cache;
use crate::check::if_ok;
use crate::declarations::classes;
use crate::defined::Defined;
use crate::questions::Macro;
use crate::risks::{Risk, used_in};
use crate::uses::surely_used;
use crate::warm::{Job, warm_flags};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Output};
use std::{fs, io};

const MACROS: &str = "macros";

/// Each class that is hard to print takes a clang of its own.
const MOST_CLANGS: usize = 6;
const FEW: usize = 2;

/// Clangs that print the classes of some fields.
pub struct Asked {
    clangs: Vec<Printer>,
    fields: Vec<(String, String)>,
}

struct Printer {
    clang: Child,
    source: PathBuf,
    printed: [PathBuf; 2],
}

impl Asked {
    pub fn all_used(mut self) -> io::Result<bool> {
        let mut all = Vec::new();
        for printer in &mut self.clangs {
            let status = printer.clang.wait()?;
            let [stdout, stderr] = [fs::read(&printer.printed[0])?, fs::read(&printer.printed[1])?];
            let Some(out) = if_ok(Output { status, stdout, stderr })? else { return Ok(false) };
            all.extend([out.stderr, b"\n".to_vec(), out.stdout].concat());
        }
        let used = used_in(&String::from_utf8_lossy(&all));
        Ok(self.fields.iter().all(|field| used.get(field) == Some(&true)))
    }
}

impl Drop for Printer {
    fn drop(&mut self) {
        let _ = self.clang.kill();
        let _ = self.clang.wait();
        let _ = fs::remove_file(&self.source);
        for file in &self.printed {
            let _ = fs::remove_file(file);
        }
    }
}

impl Job {
    /// Takes the `text` that follows the first `len` bytes. `None` if it surely leaves no field unused.
    pub fn ask_about_fields(
        &self,
        cache: &Cache,
        dir: &Path,
        len: usize,
        at_risk: &str,
        text: &str,
    ) -> io::Result<Option<Asked>> {
        let risks: Vec<_> = at_risk.lines().filter_map(Risk::read).collect();
        let wanted: BTreeSet<_> = risks.iter().flat_map(|r| r.missing.split(' ')).collect();
        let defined = Defined::read(text, &wanted.into_iter().collect::<Vec<_>>());
        let risks: Vec<_> = risks.into_iter().filter(|r| r.missing.split(' ').all(|part| defined.has(part))).collect();
        if risks.is_empty() {
            return Ok(None);
        }
        let known = fs::read_to_string(dir.join(MACROS))?;
        let before = crate::text::normalised(&self.source[..len]);
        let macros = known.lines().chain(names_of_macros(&before)).chain(names_of_macros(text)).collect();
        let used = surely_used(text, &macros);
        let unsure: Vec<_> = risks.iter().filter(|r| r.is_shared || !used.contains(r.field)).collect();
        if unsure.is_empty() {
            return Ok(None);
        }
        // The source may declare it again too, for example as a friend.
        let named: HashSet<_> = classes(text).map(|(name, _)| name).collect();
        // The filter costs a clang for each class. But only it shows functions that are `= default` in the source.
        let all: BTreeSet<_> = unsure.iter().map(|r| r.filter()).collect();
        let is_filtered = all.len() <= FEW || defaults_functions(text);
        let is_hidden = |r: &&&Risk| is_filtered || r.is_hidden || named.contains(r.class);
        let shown: BTreeSet<_> = unsure.iter().filter(|r| !is_hidden(r)).map(|r| r.path).collect();
        let hidden: BTreeSet<_> = unsure.iter().filter(is_hidden).map(|r| r.filter()).collect();
        let hidden: Vec<_> = hidden.into_iter().collect();
        let print: String = shown.into_iter().map(printing).collect();
        let clangs = match &hidden[..] {
            [] => vec![self.print_classes(cache, dir, len, &print, None)?],
            [first, rest @ ..] if hidden.len() <= MOST_CLANGS => {
                let first = self.print_classes(cache, dir, len, &print, Some(first));
                let rest = rest.iter().map(|class| self.print_classes(cache, dir, len, "", Some(class)));
                std::iter::once(first).chain(rest).collect::<io::Result<_>>()?
            }
            // The fields then count as unused.
            _ => Vec::new(),
        };
        let fields = unsure.iter().map(|r| (r.class.to_owned(), r.field.to_owned())).collect();
        Ok(Some(Asked { clangs, fields }))
    }

    /// Starts a clang that reads the source with `print` after it, and prints what has `class` in its name.
    fn print_classes(
        &self,
        cache: &Cache,
        dir: &Path,
        len: usize,
        print: &str,
        class: Option<&str>,
    ) -> io::Result<Printer> {
        let source = cache.temporary();
        let printed = ["ast", "said"].map(|kind| source.with_extension(kind));
        fs::write(&source, [&self.source[..], b"\n", print.as_bytes()].concat())?;
        let mut c = self.clang();
        c.args(warm_flags(dir, len)?).args(["-w", "-fsyntax-only", "-fno-color-diagnostics", "-x", "c++"]);
        if let Some(class) = class {
            c.args(["-Xclang", "-ast-dump", "-Xclang", &format!("-ast-dump-filter={class}")]);
        }
        c.args(self.in_place_of_source(&source));
        c.stdout(fs::File::create(&printed[0])?).stderr(fs::File::create(&printed[1])?);
        Ok(Printer { clang: c.spawn()?, source, printed })
    }
}

fn defaults_functions(text: &str) -> bool {
    text.match_indices("default").any(|(at, word)| text[at + word.len()..].trim_start().starts_with(';'))
}

/// Has clang print the class `a::b::C`. A namespace without a name is empty here. Clang leaves out fields that it has
/// not loaded yet, which it does for the size.
fn printing(path: &str) -> String {
    let (namespaces, class) = path.rsplit_once("::").map_or((None, path), |(n, c)| (Some(n), c));
    let names: Vec<_> = namespaces.into_iter().flat_map(|n| n.split("::")).collect();
    let open: String = names.iter().map(|n| format!("namespace {n} {{ ")).collect();
    let load = format!("_Static_assert(sizeof({class}) > 0, \"\");");
    format!("{open}{load}\n#pragma clang __debug dump {class}\n{}\n", "}".repeat(names.len()))
}

fn names_of_macros(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(Macro::read).map(|m| m.name)
}

pub fn save_macros(dir: &Path, headers: &[String]) -> io::Result<()> {
    let names: BTreeSet<_> = headers.iter().flat_map(|h| names_of_macros(h)).collect();
    fs::write(dir.join(MACROS), names.into_iter().collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_every_namespace() {
        let print = "_Static_assert(sizeof(C) > 0, \"\");\n#pragma clang __debug dump C\n";
        assert_eq!(printing("a::::C"), format!("namespace a {{ namespace  {{ {print}}}}}\n"));
        assert_eq!(printing("C"), format!("{print}\n"));
    }
}
