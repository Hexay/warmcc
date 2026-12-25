//! Precompiling a preamble and proving that using it changes nothing. See docs/design.md.

use crate::cache::{Entry, Header, Kind};
use crate::friends;
use crate::paths::{Paths, system_files};
use crate::plan::Plan;
use crate::preamble::BYTE_ORDER_MARK;
use crate::text::{is_word, normalised};
use crate::warm::{Job, instantiates_early, warm_flags};
use crate::{args, attributes, child, completes, deps, emitted, fields, pragmas, search};
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::SystemTime;

const TIME_MARK: &str = "warmcc-build-time";

pub fn contains(text: &[u8], needle: &str) -> bool {
    text.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// What clang says if it cannot write.
const OUTSIDE: [&str; 5] =
    ["No space left on device", "Disk quota exceeded", "File too large", "Input/output error", "Read-only file system"];

/// `None` if clang rejects the input. A failure for any other reason must not be held against a header.
pub fn if_ok(out: Output) -> io::Result<Option<Output>> {
    if child::was_stopped(out.status) || OUTSIDE.iter().any(|e| contains(&out.stderr, e)) {
        return Err(io::Error::other("clang was stopped, or could not write"));
    }
    Ok(out.status.success().then_some(out))
}

/// As C++ and as YAML.
fn quoted(path: &str) -> String {
    format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Job {
    /// Precompiles the first `len` bytes into `dir`. The entry has no `dir` if the result must not be used.
    pub fn build_in(&self, dir: &Path, len: usize, started: SystemTime) -> io::Result<Entry> {
        let preamble = &self.source[..len];
        let text = self.preprocess(dir, preamble)?.ok_or_else(|| io::Error::other("headers do not compile"))?;
        let mut paths = deps::read(&dir.join("p.d")).ok_or_else(|| io::Error::other("no dependency list"))?;
        let source = deps::name_of(&self.compile.source);
        paths.retain(|p| Some(p.as_str()) != source);
        let search = search::Search::ask(self.clang(), self.source_dir())?;
        let mut inputs = self.inputs(&paths, preamble, &search, started)?;
        let text = String::from_utf8_lossy(&text.stdout);
        let usable = !contains(text.as_bytes(), TIME_MARK)
            && !inputs.unclear
            && pragmas::unsafe_one(&text).is_none()
            && !pragmas::allocates_by_type(&text)
            && !friends::are_defined_later(&text)
            && self.names_can_be_kept(dir, &text)?
            && self.precompile(dir, preamble)?
            && self.behaves_the_same(dir, len)?
            && self.consteval_is_kept(dir, preamble, &text)?
            && self.answers_are_kept(dir, len, &text)?
            && self.sections_are_kept(dir, &text)?
            && self.marks_are_kept(dir, preamble, &text, &paths)?
            && self.fields_are_kept(dir, preamble, &text, &paths)?;
        emitted::save(dir, &text)?;
        let plan = self.plan().filter(|p| !p.hides_flags(&self.compile.shared));
        // A file that came or went meanwhile may have been seen by some of these steps only.
        if !inputs.headers.iter().all(Header::is_fresh) {
            return Err(io::Error::other("header changed during build"));
        }
        let user: HashSet<_> = deps::read(&dir.join("user.d")).unwrap_or_default().into_iter().collect();
        // It appeared after clang listed the headers, in front of one of them.
        if user.iter().any(|h| Some(h.as_str()) != source && !paths.contains(h)) {
            return Err(io::Error::other("header appeared during build"));
        }
        for h in inputs.headers.iter_mut().filter(|h| h.kind == Kind::System && user.contains(&h.path)) {
            h.kind = Kind::User;
        }
        let usable = usable && plan.is_some();
        let plan = plan.map(|p| p.id()).unwrap_or_default();
        Ok(Entry { dir: usable.then(|| dir.to_owned()), preamble_len: len, plan, headers: inputs.headers })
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
        c.args(self.forced_includes()).args(["-Qunused-arguments", "-fcolor-diagnostics", "-fmessage-length=0"]);
        c.args(instantiates_early().then_some("-fpch-instantiate-templates"));
        c.arg("-ivfsoverlay").arg(overlay);
        c.args(["-x", "c++-header", "-o"]).arg(dir.join("p.pch")).arg(&self.compile.source);
        // The driver rejects an input that only the overlay has, so take its command and change the input.
        let command = Plan::ask(&mut c).and_then(|p| p.with_input(source, &name));
        let mut command = command.ok_or_else(|| io::Error::other("compiler command not understood"))?;
        let out = command.stdin(Stdio::null()).output()?;
        fs::write(dir.join("warnings"), &out.stderr)?;
        // A byte order mark would move the columns that these warnings name.
        let moved = self.source.starts_with(BYTE_ORDER_MARK) && !out.stderr.is_empty();
        Ok(if_ok(out)?.is_some() && !moved)
    }

    /// Saves the header names that a PCH changes. False if the original ones cannot be put back.
    fn names_can_be_kept(&self, dir: &Path, preprocessed: &str) -> io::Result<bool> {
        let Some(paths) = Paths::changed(preprocessed, &deps::working_directories()) else { return Ok(false) };
        paths.save(dir)?;
        // Clang looks for the stored names in these lists, and bitcode hides the names that sanitizers put there.
        let by_path = |f: &String| {
            let lists = [
                "-fsanitize-ignorelist=",
                "-fsanitize-blacklist=",
                "-fsanitize-system-",
                "-fsanitize-coverage-",
                "-fsanitize-undefined-strip",
            ];
            lists.iter().chain(&["-fprofile-list=", "-fxray-"]).any(|l| f.starts_with(l))
        };
        let flags = || self.compile.shared.iter();
        let hidden = flags().any(|f| f.starts_with("-flto")) && flags().any(|f| f.starts_with("-fsanitize="));
        if !paths.is_empty() && (hidden || flags().any(by_path)) {
            return Ok(false);
        }
        // Clang applies only one mapping to a name, so ours would replace the user's.
        let mapped = |f: &String| f.starts_with("-fmacro-prefix-map") || f.starts_with("-ffile-prefix-map");
        // An attribute that puts the header name where neither a mapping nor `Paths::remain_in` reaches.
        let annotated = preprocessed.split(|c| !is_word(c)).any(|w| matches!(w, "annotate" | "__annotate__"));
        Ok(paths.is_empty() || !(annotated || self.compile.shared.iter().any(mapped)))
    }

    /// The text after preprocessing, with a mark wherever the date or time is used. Leaves every header in `p.d`.
    fn preprocess(&self, dir: &Path, text: &[u8]) -> io::Result<Option<Output>> {
        let probe = dir.join("probe.cc");
        fs::write(&probe, text)?;
        let mut c = self.clang();
        c.args(["__DATE__", "__TIME__", "__TIMESTAMP__"].map(|m| format!("-D{m}=\"{TIME_MARK}\"")));
        c.args(self.forced_includes()).args(["-w", "-E", "-o", "-", "-MD", "-MT", "x", "-MF"]).arg(dir.join("p.d"));
        c.args(["-x", "c++"]).args(self.in_place_of_source(&probe));
        if_ok(c.output()?)
    }

    /// Compiles the preamble as a file of its own, with and without the PCH, and compares the unoptimised IR.
    /// This catches clang running initialisers from a PCH in the wrong order: see docs/clang-init-order.md.
    /// Leaves the non-system headers in `user.d`.
    fn behaves_the_same(&self, dir: &Path, len: usize) -> io::Result<bool> {
        let run = |c: &mut Command| {
            c.args(["-w", "-g0", "-Xclang", "-disable-llvm-passes", "-S", "-emit-llvm", "-o", "-", "-x", "c++"]);
            c.args(self.in_place_of_source(&dir.join("probe.cc"))).output().and_then(if_ok)
        };
        let mut cold = self.clang();
        cold.args(self.forced_includes()).args(["-MMD", "-MT", "x", "-MF"]).arg(dir.join("user.d"));
        let warm = run(self.clang().args(warm_flags(dir, len)?))?;
        let (Some(cold), Some(warm)) = (run(&mut cold)?, warm) else { return Ok(false) };
        let starts_nothing = !contains(&warm.stdout, "@llvm.global_ctors") && !contains(&warm.stdout, "@__tls_init");
        Ok(warm.stdout == cold.stdout || (instantiates_early() && starts_nothing))
    }

    /// Looks for the macro pragmas that neither preprocessed text nor a PCH shows. Leaves the macros that clang warns
    /// about when they are used in `marked`, with the sections of functions.
    fn marks_are_kept(&self, dir: &Path, preamble: &[u8], preprocessed: &str, headers: &[String]) -> io::Result<bool> {
        let Some(sections) = attributes::function_sections(preprocessed) else { return Ok(false) };
        let (mut pushed, mut marked, mut texts) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
        for path in headers {
            let text = normalised(&fs::read(path)?);
            texts.push(text);
            let text = &texts[texts.len() - 1];
            let readable = pragmas::marked_macros(text, &mut marked) && pragmas::pushed_macros(text, &mut pushed);
            if !readable || pragmas::sets_state(text) {
                return Ok(false);
            }
        }
        marked.extend(sections);
        pragmas::add_users(&texts, &mut marked);
        texts.push(args::defined_macros(&self.compile.shared));
        emitted::save_naming_macros(dir, &texts)?;
        completes::save_macros(dir, &texts)?;
        let mut befriended = friends::befriended(preprocessed);
        pragmas::add_users(&texts, &mut befriended);
        fs::write(dir.join("friends"), befriended.into_iter().collect::<Vec<_>>().join("\n"))?;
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

    /// Lists the private fields that a source might leave unused in `fields`. False if clang already warns about one.
    fn fields_are_kept(&self, dir: &Path, preamble: &[u8], preprocessed: &str, headers: &[String]) -> io::Result<bool> {
        let mut wanted = args::warns_about_fields(self.compile.shared.iter());
        for path in headers {
            wanted = wanted || normalised(&fs::read(path)?).lines().any(args::turns_on_field_warnings);
        }
        let list = dir.join("fields");
        if !wanted {
            return fs::write(list, "").map(|()| true);
        }
        let probe = dir.join("probe.cc");
        fs::write(&probe, preamble)?;
        let mut c = self.clang();
        c.args(self.forced_includes()).args(["-Wno-everything", "-Wunused-private-field", "-Wno-error"]);
        c.args(["-fno-color-diagnostics", "-fsyntax-only", "-Xclang", "-ast-dump", "-x", "c++"]);
        // Far too long to keep in memory.
        let said = fs::File::create(dir.join("field-warnings"))?;
        let mut dump = c.args(self.in_place_of_source(&probe)).stdout(Stdio::piped()).stderr(said).spawn()?;
        let output =
            io::BufReader::with_capacity(1 << 18, dump.stdout.take().ok_or_else(|| io::Error::other("no output"))?);
        let at_risk = fields::at_risk(output, &system_files(preprocessed));
        let finished = dump.wait()?;
        if child::was_stopped(finished) {
            return Err(io::Error::other("clang was stopped"));
        }
        fs::write(list, at_risk?)?;
        Ok(finished.success() && !contains(&fs::read(dir.join("field-warnings"))?, "[-Wunused-private-field]"))
    }

    fn plan(&self) -> Option<Plan> {
        Plan::ask(self.clang().args(["-x", "c++", "-c", "-o", "/dev/null"]).arg(&self.compile.source))
    }

    pub fn plan_id(&self) -> String {
        self.plan().filter(|p| !p.hides_flags(&self.compile.shared)).map(|p| p.id()).unwrap_or_default()
    }

    pub fn clang(&self) -> Command {
        self.clang_with(self.compile.shared.iter())
    }

    fn clang_with<'a>(&self, flags: impl Iterator<Item = &'a String>) -> Command {
        let mut c = Command::new(&self.compile.compiler);
        c.args(flags).stdin(Stdio::null());
        c
    }

    pub fn forced_includes(&self) -> impl Iterator<Item = &str> {
        self.compile.forced_includes.iter().flat_map(|f| ["-include", f])
    }

    /// Names the source as input but has clang read `text` instead, so includes and locations come out right.
    pub fn in_place_of_source(&self, text: &Path) -> [OsString; 5] {
        let mut remap = self.compile.source.clone().into_os_string();
        remap.push(";");
        remap.push(text);
        let source = self.compile.source.clone().into();
        ["-Xclang".into(), "-remap-file".into(), "-Xclang".into(), remap, source]
    }
}
