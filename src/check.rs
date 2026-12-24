//! Precompiling a preamble and proving that using it changes nothing. See docs/design.md.

use crate::cache::{ANY, Entry, Header, Kind};
use crate::preamble::BYTE_ORDER_MARK;
use crate::text::normalised;
use crate::warm::{Job, find_compiler, instantiates_early, warm_flags};
use crate::{args, deps, pragmas, search};
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::SystemTime;

const TIME_MARK: &str = "warmcc-build-time";

fn contains(text: &[u8], needle: &str) -> bool {
    text.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn if_ok(out: Output) -> Option<Output> {
    out.status.success().then_some(out)
}

/// As C++ and as YAML.
fn quoted(path: &str) -> String {
    format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The one compiler command in the output of `clang -###`.
fn driver_command(plan: &str) -> Option<Vec<String>> {
    let mut commands = plan.lines().filter(|l| l.contains("\"-cc1\""));
    let line = commands.next().filter(|_| commands.next().is_none())?;
    let (mut words, mut quoted, mut chars) = (Vec::new(), false, line.chars());
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                if quoted {
                    words.push(String::new());
                }
            }
            '\\' if quoted => words.last_mut()?.push(chars.next()?),
            c if quoted => words.last_mut()?.push(c),
            _ => {}
        }
    }
    Some(words)
}

impl Job {
    /// Precompiles the first `len` bytes into `dir`. The entry has no `dir` if the result must not be used.
    pub fn build_in(&self, dir: &Path, len: usize, started: SystemTime) -> io::Result<Entry> {
        let preamble = &self.source[..len];
        let text = self.preprocess(dir, preamble)?.ok_or_else(|| io::Error::other("headers do not compile"))?;
        let mut paths = deps::read(&dir.join("p.d")).ok_or_else(|| io::Error::other("no dependency list"))?;
        let source = deps::name_of(&self.compile.source);
        paths.retain(|p| Some(p.as_str()) != source);
        let usable = !contains(&text.stdout, TIME_MARK)
            && pragmas::unsafe_one(&String::from_utf8_lossy(&text.stdout)).is_none()
            && self.precompile(dir, preamble)?
            && self.behaves_the_same(dir, len)?
            && self.macros_are_kept(dir, preamble, &paths)?;
        let user = deps::read(&dir.join("user.d")).unwrap_or_default();
        let user: HashSet<_> = user.into_iter().collect();
        let mut headers = Vec::new();
        for path in paths {
            let changed = fs::metadata(&path)?.modified()?;
            let stamp = deps::stamp(Path::new(&path)).filter(|_| changed < started);
            let stamp = Some(stamp.ok_or_else(|| io::Error::other("header changed during build"))?);
            headers.push(Header { kind: if user.contains(&path) { Kind::User } else { Kind::System }, path, stamp });
        }
        let search = search::Search::ask(self.clang(), self.source_dir())?;
        let mut texts = vec![(self.source_dir().to_owned(), normalised(preamble))];
        for path in headers.iter().map(|h| Path::new(&h.path)) {
            texts.push((path.parent().unwrap_or(Path::new("")).to_owned(), normalised(&fs::read(path)?)));
        }
        let mut consulted = search::Consulted::new(&texts, &search.directories);
        consulted.absent.extend(search::shadows(headers.iter().map(|h| h.path.as_str()), &search.directories));
        consulted.absent.extend(search.missing);
        headers.extend(consulted.absent.into_iter().map(|path| Header { path, stamp: None, kind: Kind::Unlisted }));
        let included: HashSet<_> = headers.iter().map(|h| h.path.clone()).collect();
        consulted.present.retain(|p| !included.contains(p));
        // A new configuration file beside the compiler changes the directory.
        let beside = find_compiler(&self.compile.compiler).and_then(|c| Some(c.parent()?.to_str()?.to_owned()));
        let configured = search.config_files.iter().any(|f| !args::is_plain_config(Path::new(f)));
        let usable = usable && !configured;
        let present = consulted.present.into_iter();
        headers.extend(present.map(|path| Header { path, stamp: Some(ANY.into()), kind: Kind::Unlisted }));
        let gcc = search::gcc_versions(&search.directories);
        for path in search.config_files.into_iter().chain(beside).chain(gcc) {
            let stamp = deps::stamp(Path::new(&path));
            headers.push(Header { path, stamp, kind: Kind::Unlisted });
        }
        Ok(Entry { dir: usable.then(|| dir.to_owned()), preamble_len: len, headers })
    }

    /// Clang must believe the preamble lies beside the source, or it would look for headers in the wrong place, and
    /// that it is the source, for `__BASE_FILE__` and messages. An overlay does the first and `#line` the second.
    fn precompile(&self, dir: &Path, preamble: &[u8]) -> io::Result<bool> {
        let source = self.compile.source.to_str().ok_or_else(|| io::Error::other("non-UTF-8 path"))?;
        let text = dir.join("p.hpp");
        let preamble = preamble.strip_prefix(BYTE_ORDER_MARK).unwrap_or(preamble);
        fs::write(&text, [format!("#line 1 {}\n", quoted(source)).as_bytes(), preamble].concat())?;
        let name = self.compile.source.with_file_name(deps::PREAMBLE_NAME);
        let file = |here: &PathBuf| {
            let [name, text] = [&here.join(&name), &text].map(|p| quoted(&p.to_string_lossy()));
            format!("{{\"type\": \"file\", \"name\": {name}, \"external-contents\": {text}}}")
        };
        let mut files: Vec<_> = deps::working_directories().iter().map(file).collect();
        files.dedup();
        let overlay = dir.join("overlay.yaml");
        let roots = files.join(", ");
        fs::write(&overlay, format!("{{\"version\": 0, \"use-external-names\": false, \"roots\": [{roots}]}}"))?;
        let mut c = self.clang();
        c.args(self.forced_includes()).args(["-Qunused-arguments", "-fcolor-diagnostics"]);
        c.args(instantiates_early().then_some("-fpch-instantiate-templates"));
        c.arg("-ivfsoverlay").arg(overlay);
        c.args(["-###", "-x", "c++-header", "-o"]).arg(dir.join("p.pch")).arg(&self.compile.source);
        // The driver rejects an input that only the overlay has, so take its command and change the input.
        let plan = c.output()?;
        let mut command = driver_command(&String::from_utf8_lossy(&plan.stderr)).unwrap_or_default();
        if command.pop().as_deref() != Some(source) {
            return Err(io::Error::other("compiler command not understood"));
        }
        let out = Command::new(&command[0]).args(&command[1..]).arg(name).stdin(Stdio::null()).output()?;
        fs::write(dir.join("warnings"), &out.stderr)?;
        // A byte order mark would move the columns that these warnings name.
        let moved = self.source.starts_with(BYTE_ORDER_MARK) && !out.stderr.is_empty();
        Ok(out.status.success() && !moved)
    }

    /// The text after preprocessing, with a mark wherever the date or time is used. Leaves every header in `p.d`.
    fn preprocess(&self, dir: &Path, text: &[u8]) -> io::Result<Option<Output>> {
        let probe = dir.join("probe.cc");
        fs::write(&probe, text)?;
        let mut c = self.clang();
        c.args(["__DATE__", "__TIME__", "__TIMESTAMP__"].map(|m| format!("-D{m}=\"{TIME_MARK}\"")));
        c.args(self.forced_includes()).args(["-w", "-E", "-o", "-", "-MD", "-MT", "x", "-MF"]).arg(dir.join("p.d"));
        c.args(["-x", "c++"]).args(self.in_place_of_source(&probe));
        Ok(if_ok(c.output()?))
    }

    /// Compiles the preamble as a file of its own, with and without the PCH, and compares the unoptimised IR.
    /// This catches clang running initialisers from a PCH in the wrong order: see docs/clang-init-order.md.
    /// Leaves the non-system headers in `user.d`.
    fn behaves_the_same(&self, dir: &Path, len: usize) -> io::Result<bool> {
        let run = |c: &mut Command| {
            c.args(["-w", "-g0", "-Xclang", "-disable-llvm-passes", "-S", "-emit-llvm", "-o", "-", "-x", "c++"]);
            c.args(self.in_place_of_source(&dir.join("probe.cc"))).output().map(if_ok)
        };
        let mut cold = self.clang();
        cold.args(self.forced_includes()).args(["-MMD", "-MT", "x", "-MF"]).arg(dir.join("user.d"));
        let warm = run(self.clang().args(warm_flags(dir, len)))?;
        let (Some(cold), Some(warm)) = (run(&mut cold)?, warm) else { return Ok(false) };
        let starts_nothing = !contains(&warm.stdout, "@llvm.global_ctors") && !contains(&warm.stdout, "@__tls_init");
        Ok(warm.stdout == cold.stdout || (instantiates_early() && starts_nothing))
    }

    /// Looks for the macro pragmas that neither preprocessed text nor a PCH shows. Leaves the macros that clang warns
    /// about when they are used in `marked`.
    fn macros_are_kept(&self, dir: &Path, preamble: &[u8], headers: &[String]) -> io::Result<bool> {
        let (mut pushed, mut marked) = (BTreeSet::new(), BTreeSet::new());
        for path in headers {
            let text = normalised(&fs::read(path)?);
            if !pragmas::marked_macros(&text, &mut marked) || !pragmas::pushed_macros(&text, &mut pushed) {
                return Ok(false);
            }
        }
        fs::write(dir.join("marked"), marked.into_iter().collect::<Vec<_>>().join("\n"))?;
        if pushed.is_empty() {
            return Ok(true);
        }
        // Popping each name once more must find nothing left to pop.
        let mut text = preamble.to_vec();
        text.extend(pushed.iter().flat_map(|m| format!("#pragma pop_macro(\"{m}\")\n").into_bytes()));
        let probe = dir.join("probe.cc");
        fs::write(&probe, text)?;
        // -w would silence the answer.
        let mut c = self.clang_with(self.compile.shared.iter().filter(|a| *a != "-w"));
        c.args(self.forced_includes()).args(["-Wno-everything", "-Wignored-pragmas", "-Wno-error"]);
        c.args(["-fno-caret-diagnostics", "-ferror-limit=0", "-E", "-o", "/dev/null", "-x", "c++"]);
        let out = c.args(self.in_place_of_source(&probe)).output()?;
        let said = String::from_utf8_lossy(&out.stderr);
        Ok(pushed.iter().all(|m| said.contains(&format!("could not pop '{m}'"))))
    }

    fn clang(&self) -> Command {
        self.clang_with(self.compile.shared.iter())
    }

    fn clang_with<'a>(&self, flags: impl Iterator<Item = &'a String>) -> Command {
        let mut c = Command::new(&self.compile.compiler);
        c.args(flags).stdin(Stdio::null());
        c
    }

    fn forced_includes(&self) -> impl Iterator<Item = &str> {
        self.compile.forced_includes.iter().flat_map(|f| ["-include", f])
    }

    fn source_dir(&self) -> &Path {
        self.compile.source.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
    }

    /// Names the source as input but has clang read `text` instead, so includes and locations come out right.
    fn in_place_of_source(&self, text: &Path) -> [OsString; 5] {
        let mut remap = self.compile.source.clone().into_os_string();
        remap.push(";");
        remap.push(text);
        let source = self.compile.source.clone().into();
        ["-Xclang".into(), "-remap-file".into(), "-Xclang".into(), remap, source]
    }
}

#[cfg(test)]
mod tests {
    use super::driver_command;

    #[test]
    fn reads_the_drivers_command() {
        let plan = "clang version 21\n \"/b/clang\" \"-cc1\" \"-D\" \"A=\\\"x y\\\"\" \"\" \"my dir/a.cc\"\n";
        assert_eq!(driver_command(plan).unwrap(), ["/b/clang", "-cc1", "-D", "A=\"x y\"", "", "my dir/a.cc"]);
        assert!(driver_command(&format!("{plan}{plan}")).is_none());
    }
}
