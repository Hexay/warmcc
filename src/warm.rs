//! Choosing, building and using the precompiled preamble of one source file.

use crate::args::Compile;
use crate::cache::{Cache, Entry};
use crate::friends::{check_text, is_system};
use crate::inputs::linked_directories;
use crate::paths::Paths;
use crate::text::{normalised, without_comments};
use crate::{child, deps, emitted, messages, names, preamble, preset, whole};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

/// One compile whose preamble is known.
pub struct Job {
    pub compile: Compile,
    pub source: Vec<u8>,
    source_stamp: Option<String>,
    /// Where the preamble may end; see `preamble::scan`.
    cuts: Vec<usize>,
    /// Identifies compiler, flags, directory, source path and preamble text.
    pub key: String,
    /// The same without the preamble text.
    pub file_key: String,
}

/// Change this when cached files from an older warmcc must not be used.
const FORMAT: u32 = 40;

const KEYED_ENV: &[&str] = &[
    "CPATH",
    "CPLUS_INCLUDE_PATH",
    "C_INCLUDE_PATH",
    "SDKROOT",
    "CLANG_NO_DEFAULT_CONFIG",
    "COMPILER_PATH",
    "GCC_EXEC_PREFIX",
    "SOURCE_DATE_EPOCH",
];

/// Why a warm compile was thrown away: clang then forgets the include guard, and the first name.
pub const SECOND_NAME: &str = "reaches a header by a second name";
const CHANGES_ANSWER: &str = "changes the answer of a concept";
const MARKED_NAME: &str = "uses a name that a header marks";
const UNUSED_FIELD: &str = "a private field may be unused";

/// See `names`.
pub const NEW_NAMES: &str = "new symbol names";

/// Opt-in: faster, but Clang then emits templates in another order, so objects are no longer byte-identical.
pub fn instantiates_early() -> bool {
    std::env::var_os("WARMCC_FAST").is_some()
}

pub fn warm_flags(dir: &Path, len: usize) -> io::Result<Vec<OsString>> {
    let skip = format!("-preamble-bytes={len},1").into();
    let [pch, overlay] = ["p.pch", "overlay.yaml"].map(|f| dir.join(f).into());
    let flags = ["-include-pch".into(), pch, "-Xclang".into(), skip, "-ivfsoverlay".into(), overlay];
    Ok(flags.into_iter().chain(Paths::load(dir)?.flags()).collect())
}

pub fn hash(parts: &[&[u8]]) -> String {
    let mut h = blake3::Hasher::new();
    for p in parts {
        h.update(&(p.len() as u64).to_le_bytes()).update(p);
    }
    h.finalize().to_hex()[..32].to_owned()
}

impl Job {
    pub fn new(compile: Compile, compiler_id: &str) -> Result<Self, String> {
        let source_stamp = deps::stamp(&compile.source);
        let source = fs::read(&compile.source).map_err(|e| e.to_string())?;
        // Otherwise clang would find it through the search path, which is not tracked for it.
        if !compile.forced_includes.iter().all(|f| Path::new(f).is_file()) {
            return Err("-include header not in the build directory".into());
        }
        let precompiled = |f: &String| ["pch", "gch"].iter().any(|e| Path::new(&format!("{f}.{e}")).exists());
        if compile.forced_includes.iter().any(precompiled) {
            return Err("-include header is precompiled".into());
        }
        // Clang gives these a meaning of its own, or spells them another way in messages.
        let path = compile.source.to_string_lossy();
        if [";", "??", "/./"].iter().any(|odd| path.contains(odd)) {
            return Err("unusual source path".into());
        }
        let mut cuts = crate::preamble::scan(&source);
        if compile.warns_about_macros() {
            cuts.retain(|cut| !crate::preamble::defines_macros(&source[..*cut]));
        }
        let full_len = *cuts.last().ok_or("no usable preamble")?;
        // Reading back a pipe would never end.
        if compile.depfile.as_ref().is_some_and(|d| fs::metadata(d).is_ok_and(|m| !m.is_file())) {
            return Err("dependency file is not a file".into());
        }
        let cwd = &deps::working_directories()[0];
        // Not escaped in dependency files, which makes them ambiguous.
        if cwd.as_os_str().as_encoded_bytes().contains(&b'\\') {
            return Err("backslash in the build directory".into());
        }
        let env: Vec<_> = KEYED_ENV.iter().map(|v| format!("{v}={:?}", std::env::var_os(v))).collect();
        let context = format!(
            "{FORMAT}\n{compiler_id}\n{:?}\n{cwd:?}\n{:?}\n{:?}\n{env:?}\n{:?}\n{}",
            compile.compiler,
            compile.shared,
            compile.forced_includes,
            linked_directories(&compile.shared),
            instantiates_early()
        );
        let file_key = hash(&[context.as_bytes(), compile.source.as_os_str().as_encoded_bytes()]);
        let key = hash(&[file_key.as_bytes(), &source[..full_len]]);
        Ok(Self { compile, source, source_stamp, cuts, key, file_key })
    }

    /// Precompiles the longest usable part of the preamble, or records that none is, and says what happened.
    pub fn build(&self, cache: &Cache) -> io::Result<String> {
        let started = SystemTime::now();
        let dir = cache.new_pch_dir(&self.key)?;
        let result = self.longest_usable(&dir, started);
        if !matches!(&result, Ok((Entry { dir: Some(_), .. }, _))) {
            fs::remove_dir_all(&dir)?;
        }
        let (entry, culprit) = result?;
        if entry.dir.is_some() {
            whole::seal(&dir)?;
        }
        cache.store(&self.key, &entry)?;
        Ok(match &entry.dir {
            _ if culprit.is_empty() => "done".into(),
            None => format!("refused at {culprit}"),
            Some(_) => format!("partial, up to {culprit}"),
        })
    }

    /// The line that ends at a cut.
    fn line_before(&self, cut: usize) -> String {
        let text = String::from_utf8_lossy(&self.source[..cut]);
        text.lines().next_back().unwrap_or_default().trim().replace('\t', " ")
    }

    /// Bisects `cuts`, assuming that once a header spoils the preamble every longer one is spoiled too. The result
    /// has itself been checked, so a wrong assumption only costs speed. Also names the line that spoils the rest.
    fn longest_usable(&self, dir: &Path, started: SystemTime) -> io::Result<(Entry, String)> {
        let mut bad = self.cuts.len() - 1;
        let full = self.build_in(dir, self.cuts[bad], started)?;
        if full.dir.is_some() {
            return Ok((full, String::new()));
        }
        let (mut good, mut best) = (0, None);
        while good < bad {
            let mid = (good + bad) / 2;
            let entry = self.build_in(dir, self.cuts[mid], started)?;
            if entry.dir.is_some() {
                (good, best) = (mid + 1, Some(entry.preamble_len));
            } else {
                bad = mid;
            }
        }
        let entry = best.map_or(Ok(full), |len| self.build_in(dir, len, started))?;
        Ok((entry, self.line_before(self.cuts[bad])))
    }

    /// Compiles using a warm preamble. On an error the caller must run the original command.
    pub fn compile_warm(&self, cache: &Cache, entry: &Entry, dir: &Path) -> Result<(), &'static str> {
        // Read first: another process may clear the cache while clang runs.
        let saved_warnings = fs::read(dir.join("warnings")).map_err(|_| "cache cleared")?;
        let [marked, at_risk] = ["marked", "fields"].map(|f| fs::read_to_string(dir.join(f)));
        let (marked, at_risk) = (marked.map_err(|_| "cache cleared")?, at_risk.map_err(|_| "cache cleared")?);
        let body = String::from_utf8_lossy(&self.source[entry.preamble_len..]);
        if marked.lines().any(|name| body.contains(name)) {
            return Err(MARKED_NAME);
        }
        let ask_fields = |others: &[String]| {
            self.ask_about_fields(cache, dir, entry.preamble_len, &at_risk, &self.text_after(entry, others))
                .map_err(|_| "cache cleared")
        };
        // Clang can be asked while the other one compiles, if this reads the same further files as the last time.
        let includes_more = crate::questions::includes(&self.text_after(entry, &[]));
        let guess = if includes_more { fs::read_to_string(dir.join("further")).ok() } else { Some(String::new()) };
        let ask_with = |files: &str| ask_fields(&files.lines().map(str::to_owned).collect::<Vec<_>>());
        let mut fields = guess.as_deref().map(ask_with).transpose()?.flatten();
        let befriended = fs::read_to_string(dir.join("friends")).map_err(|_| "cache cleared")?;
        check_text(&self.text_after(entry, &[]), &befriended)?;
        let columns = messages::columns(&self.compile.shared);
        if columns.is_some_and(|c| messages::reach(&saved_warnings, c)) {
            return Err("header warnings need wrapping");
        }
        let mut c = Command::new(&self.compile.compiler);
        // Ours go first: the original may end in `-- file`.
        c.args(warm_flags(dir, entry.preamble_len).map_err(|_| "cache cleared")?);
        let paths = Paths::load(dir).map_err(|_| "cache cleared")?;
        let coloured = messages::coloured(&self.compile.shared);
        c.args((coloured == Some(true)).then_some("-fcolor-diagnostics"));
        c.args(columns.map(|c| format!("-fmessage-length={c}")));
        let (started, len) = (SystemTime::now(), entry.preamble_len);
        let asked_before = self.asked_before(dir, len);
        let ask = || self.ask(cache, dir, len).map_err(|_| "cache cleared");
        let mut asking = if asked_before.is_none() { ask()? } else { None };
        let own_deps = cache.temporary();
        if self.compile.depfile.is_none() {
            c.args(["-Xclang", "-dependency-file", "-Xclang"]).arg(&own_deps).args(["-Xclang", "-MT", "-Xclang", "x"]);
        }
        let out = child::output(c.args(&self.compile.without_forced), &self.compile.object)
            .map_err(|_| "compiler did not start")?;
        if deps::stamp(&self.compile.source) != self.source_stamp {
            return Err("source changed while compiling");
        }
        if !out.status.success() {
            return Err(crate::WARM_FAILED);
        }
        let depfile = self.compile.depfile.as_ref().unwrap_or(&own_deps);
        let others = deps::others(depfile, entry.read_headers().map(|h| h.path.as_str()));
        let _ = fs::remove_file(own_deps);
        let others = others.ok_or("dependency file not understood")?;
        if deps::reopens(&others, &entry.read_headers().map(|h| h.stamp.as_deref()).collect()) {
            return Err(SECOND_NAME);
        }
        if !others.is_empty() {
            let text = self.text_after(entry, &others);
            let project: Vec<_> = others.iter().filter(|p| !is_system(p)).cloned().collect();
            check_text(&self.text_after(entry, &project), &befriended)?;
            if marked.lines().any(|name| text.contains(name)) {
                return Err(MARKED_NAME);
            }
        }
        let further = self.further(&others).map(|f| format!("{f}\n")).collect::<String>();
        if guess.as_ref() != Some(&further) {
            fields = ask_with(&further)?;
            let _ = fs::write(dir.join("further"), further);
        }
        if fields.is_some_and(|asked| !asked.all_used().unwrap_or(false)) {
            return Err(UNUSED_FIELD);
        }
        crate::constants::check(dir, &self.text_after(entry, &others), &self.compile.object)?;
        crate::places::check(&self.compile, dir, &self.text_after(entry, &[]), &self.text_after(entry, &others))?;
        if paths.mistake_any(&others) {
            return Err("a header name starts with another");
        }
        let expected = emitted::expected(dir, &self.text_after(entry, &others)).map_err(|_| "cache cleared")?;
        let names = names::in_object(&self.compile.object, expected.as_ref()).ok_or("no object file")?;
        let sanitized = self.compile.shared.iter().any(|f| f.starts_with("-fsanitize="));
        if sanitized && fs::read(&self.compile.object).is_ok_and(|object| paths.remain_in(&object)) {
            return Err("a sanitizer names a header differently");
        }
        if !cache.knows_names(&self.file_key, &names) {
            return Err(NEW_NAMES);
        }
        preset::check(cache, dir, &self.compile.object, || self.safe_key(dir, &self.text_after(entry, &others)))?;
        let (source, own) = (deps::name_of(&self.compile.source), [".pch", deps::PREAMBLE_NAME]);
        let is_header = |p: &&String| Some(p.as_str()) != source && !own.iter().any(|o| p.ends_with(o));
        let later: Vec<_> = others.iter().filter(is_header).cloned().collect();
        if asked_before.is_some_and(|before| before != later) {
            asking = ask()?;
        }
        if let Some(asking) = asking {
            if !asking.all_as_before() {
                return Err(CHANGES_ANSWER);
            }
            self.remember_answers(dir, len, &later, &self.text_after(entry, &others), started);
        }
        if let Some(d) = &self.compile.depfile {
            let headers = entry.header_paths(self.compile.system_deps);
            deps::rewrite(d, &cache.pch_root(), &self.compile.source, &headers, self.compile.phony_deps)
                .map_err(|_| "dependency file not understood")?;
        }
        let restored = paths.restore(out.stderr.clone());
        if columns.is_some() && restored != out.stderr {
            return Err("header warnings need wrapping");
        }
        let (name, end) = (self.compile.source.to_string_lossy(), preamble::first_word_end(&self.source, len));
        let fresh = messages::without_preamble(&restored, &name);
        let early = messages::begin_early(&saved_warnings, &fresh, &name, end);
        let unclear = coloured.is_none() && !(saved_warnings.is_empty() && fresh.is_empty());
        if early || unclear || messages::differ(&saved_warnings, &fresh) || messages::can_be_wrong(&fresh, &name) {
            return Err("warnings would read differently");
        }
        let shown = io::stdout()
            .write_all(&out.stdout)
            .and_then(|()| io::stdout().flush())
            .and_then(|()| io::stderr().write_all(&messages::join(&saved_warnings, &fresh, coloured == Some(true))));
        shown.map_err(|_| "output closed")
    }

    /// The `others` without the source itself and the files of warmcc.
    fn further<'a>(&self, others: &'a [String]) -> impl Iterator<Item = &'a String> {
        let source = deps::name_of(&self.compile.source);
        let is_own = |p: &str| p.ends_with(".pch") || p.ends_with(deps::PREAMBLE_NAME);
        others.iter().filter(move |p| Some(p.as_str()) != source && !is_own(p))
    }

    /// The rest of the source and the `others` that clang read for it, without comments.
    pub fn text_after(&self, entry: &Entry, others: &[String]) -> String {
        let more = self.further(others).filter_map(|p| fs::read(p).ok()).flat_map(|text| [b"\n".to_vec(), text]);
        let text: Vec<_> = std::iter::once(self.source[entry.preamble_len..].to_vec()).chain(more).collect();
        without_comments(&normalised(&text.concat()))
    }
}
