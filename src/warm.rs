//! Choosing, building and using the precompiled preamble of one source file.

use crate::args::Compile;
use crate::cache::{Cache, Entry, Kind};
use crate::paths::Paths;
use crate::{deps, messages, names};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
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
const FORMAT: u32 = 10;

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

/// Why a warm compile was thrown away although it worked; see `names`.
pub const NEW_NAMES: &str = "new template names";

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

pub fn find_compiler(name: &Path) -> Option<PathBuf> {
    if name.components().count() > 1 {
        return name.canonicalize().ok();
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .find_map(|d| d.join(name).canonicalize().ok().filter(|p| p.is_file()))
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
        let env: Vec<_> = KEYED_ENV.iter().map(|v| format!("{v}={:?}", std::env::var_os(v))).collect();
        let context = format!(
            "{FORMAT}\n{compiler_id}\n{:?}\n{cwd:?}\n{:?}\n{:?}\n{env:?}\n{}",
            compile.compiler,
            compile.shared,
            compile.forced_includes,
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
        let marked = fs::read_to_string(dir.join("marked")).map_err(|_| "cache cleared")?;
        let body = String::from_utf8_lossy(&self.source[entry.preamble_len..]);
        if marked.lines().any(|name| body.contains(name)) {
            return Err("uses a macro that a header deprecates");
        }
        let mut c = Command::new(&self.compile.compiler);
        // Ours go first: the original may end in `-- file`.
        c.args(warm_flags(dir, entry.preamble_len).map_err(|_| "cache cleared")?);
        let paths = Paths::load(dir).map_err(|_| "cache cleared")?;
        let coloured = messages::coloured(&self.compile.shared);
        if coloured {
            c.arg("-fcolor-diagnostics");
        }
        let own_deps = dir.join(format!("{}.d", std::process::id()));
        if self.compile.depfile.is_none() {
            c.args(["-Xclang", "-dependency-file", "-Xclang"]).arg(&own_deps).args(["-Xclang", "-MT", "-Xclang", "x"]);
        }
        let out = c.args(&self.compile.without_forced).output().map_err(|_| "compiler did not start")?;
        if deps::stamp(&self.compile.source) != self.source_stamp {
            return Err("source changed while compiling");
        }
        if !out.status.success() {
            return Err(crate::WARM_FAILED);
        }
        let headers = entry.headers.iter().filter(|h| h.kind != Kind::Unlisted);
        let headers = headers.map(|h| (h.path.as_str(), h.stamp.as_deref()));
        let reopened = deps::reopens_by_another_name(self.compile.depfile.as_ref().unwrap_or(&own_deps), headers);
        let _ = fs::remove_file(own_deps);
        if reopened.ok_or("dependency file not understood")? {
            return Err(SECOND_NAME);
        }
        let names = names::in_object(&self.compile.object).ok_or("no object file")?;
        if !cache.knows_names(&self.file_key, &names) {
            return Err(NEW_NAMES);
        }
        if let Some(d) = &self.compile.depfile {
            let headers = entry.header_paths(self.compile.system_deps);
            deps::rewrite(d, &cache.pch_root(), &self.compile.source, &headers, self.compile.phony_deps)
                .map_err(|_| "dependency file not understood")?;
        }
        let fresh = messages::without_preamble(&paths.restore(out.stderr), &self.compile.source.to_string_lossy());
        let shown = io::stdout()
            .write_all(&out.stdout)
            .and_then(|()| io::stdout().flush())
            .and_then(|()| io::stderr().write_all(&messages::join(&saved_warnings, &fresh, coloured)));
        shown.map_err(|_| "output closed")
    }
}
