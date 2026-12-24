//! Building a warm preamble and compiling against it.

use crate::args::Compile;
use crate::cache::{Cache, Entry, Header};
use crate::{deps, search};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::SystemTime;

/// One compile whose preamble is known.
pub struct Job {
    pub compile: Compile,
    pub source: Vec<u8>,
    /// Where the preamble may end; see `preamble::scan`.
    pub cuts: Vec<usize>,
    /// Identifies compiler, flags, directory, source path and preamble text.
    pub key: String,
    /// The same without the preamble text.
    pub file_key: String,
}

const KEYED_ENV: &[&str] =
    &["CPATH", "CPLUS_INCLUDE_PATH", "C_INCLUDE_PATH", "SDKROOT", "CCC_OVERRIDE_OPTIONS", "SOURCE_DATE_EPOCH"];

/// Opt-in: faster, but Clang then emits templates in another order, so objects are no longer byte-identical.
fn instantiates_early() -> bool {
    std::env::var_os("WARMCC_FAST").is_some()
}

fn warm_flags(dir: &Path, len: usize) -> [OsString; 4] {
    let skip = format!("-preamble-bytes={len},1").into();
    ["-include-pch".into(), dir.join("p.pch").into(), "-Xclang".into(), skip]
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
        let source = fs::read(&compile.source).map_err(|e| e.to_string())?;
        // Otherwise it is found through the search path, which clang_elsewhere changes.
        if !compile.forced_includes.iter().all(|f| Path::new(f).is_file()) {
            return Err("-include header not in the build directory".into());
        }
        let cuts = crate::preamble::scan(&source);
        let full_len = *cuts.last().ok_or("no usable preamble")?;
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let env: Vec<_> = KEYED_ENV.iter().map(|v| format!("{v}={:?}", std::env::var_os(v))).collect();
        let context = format!(
            "{}\n{compiler_id}\n{:?}\n{cwd:?}\n{:?}\n{:?}\n{env:?}\n{}",
            env!("CARGO_PKG_VERSION"),
            compile.compiler,
            compile.shared,
            compile.forced_includes,
            instantiates_early()
        );
        let file_key = hash(&[context.as_bytes(), compile.source.as_os_str().as_encoded_bytes()]);
        let key = hash(&[file_key.as_bytes(), &source[..full_len]]);
        Ok(Self { compile, source, cuts, key, file_key })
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

    fn full_len(&self) -> usize {
        self.cuts.last().copied().unwrap_or(0)
    }

    /// Bisects `cuts`, assuming that once a header spoils the preamble every longer one is spoiled too. The result
    /// has itself been checked, so a wrong assumption only costs speed. Also names the line that spoils the rest.
    fn longest_usable(&self, dir: &Path, started: SystemTime) -> io::Result<(Entry, String)> {
        let full = self.build_in(dir, self.full_len(), started)?;
        if full.dir.is_some() {
            return Ok((full, String::new()));
        }
        let (mut good, mut bad, mut best) = (0, self.cuts.len() - 1, None);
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

    fn build_in(&self, dir: &Path, len: usize, started: SystemTime) -> io::Result<Entry> {
        let (header, pch, depfile) = (dir.join("p.hpp"), dir.join("p.pch"), dir.join("p.d"));
        fs::write(&header, &self.source[..len])?;
        let built = self
            .clang_elsewhere()
            .args(self.forced_includes())
            .args(instantiates_early().then_some("-fpch-instantiate-templates"))
            .args(["-x", "c++-header", "-MD", "-MF"])
            .args([&depfile, &header])
            .arg("-o")
            .arg(&pch)
            .output()?;
        if !built.status.success() {
            return Err(io::Error::other("preamble does not compile alone"));
        }
        fs::write(dir.join("warnings"), &built.stderr)?;
        let paths = deps::read(&depfile).ok_or_else(|| io::Error::other("no dependency list"))?;
        let usable = self.behaves_the_same(dir, len)?;
        let user = deps::read(&dir.join("user.d")).ok_or_else(|| io::Error::other("no dependency list"))?;
        let user: HashSet<_> = user.into_iter().collect();
        let mut headers = Vec::new();
        for path in paths.into_iter().filter(|p| !Path::new(p).starts_with(dir)) {
            let changed = fs::metadata(&path)?.modified()?;
            let stamp = deps::stamp(Path::new(&path)).filter(|_| changed < started);
            let stamp = Some(stamp.ok_or_else(|| io::Error::other("header changed during build"))?);
            headers.push(Header { system: !user.contains(&path), path, stamp });
        }
        let directories = search::directories(self.clang_elsewhere())?;
        let shadows = search::shadows(headers.iter().map(|h| h.path.as_str()), &directories);
        headers.extend(shadows.into_iter().map(|path| Header { path, stamp: None, system: false }));
        Ok(Entry { dir: usable.then(|| dir.to_owned()), preamble_len: len, headers })
    }

    /// Compiles the preamble as a file of its own, with and without the PCH, and compares the unoptimised IR.
    /// This catches clang running initialisers from a PCH in the wrong order: see docs/clang-init-order.md.
    /// Headers that expand `__DATE__` or `__TIME__` are refused too. Leaves the non-system headers in `user.d`.
    fn behaves_the_same(&self, dir: &Path, len: usize) -> io::Result<bool> {
        let probe = dir.join("probe.cc");
        fs::write(&probe, &self.source[..len])?;
        let run = |c: &mut Command| -> io::Result<Output> {
            c.args(["-g0", "-Xclang", "-disable-llvm-passes", "-S", "-emit-llvm", "-o", "-"]);
            let out = c.arg(&probe).output()?;
            if out.status.success() { Ok(out) } else { Err(io::Error::other("probe failed")) }
        };
        let contains = |text: &[u8], needle: &[u8]| text.windows(needle.len()).any(|w| w == needle);
        // -w would silence -Wdate-time whatever the order.
        let mut cold = self.clang_with(self.compile.shared.iter().filter(|a| *a != "-w"));
        cold.args(self.forced_includes()).args([
            "-Wno-everything",
            "-Wno-error",
            "-Wsystem-headers",
            "-Wdate-time",
            "-MMD",
            "-MF",
        ]);
        let cold = run(cold.arg(dir.join("user.d")))?;
        let warm = run(self.clang_elsewhere().args(warm_flags(dir, len)).arg("-w"))?.stdout;
        let starts_nothing = || !contains(&warm, b"@llvm.global_ctors") && !contains(&warm, b"@__tls_init");
        let same = warm == cold.stdout || (instantiates_early() && starts_nothing());
        Ok(same && !contains(&cold.stderr, b"-Wdate-time"))
    }

    /// The compiler with this job's flags, for a file that lives in the cache but includes as if beside the source.
    fn clang_elsewhere(&self) -> Command {
        self.clang_with(self.compile.shared.iter())
    }

    fn forced_includes(&self) -> impl Iterator<Item = &str> {
        self.compile.forced_includes.iter().flat_map(|f| ["-include", f])
    }

    fn clang_with<'a>(&self, flags: impl Iterator<Item = &'a String>) -> Command {
        let source_dir = self.compile.source.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut c = Command::new(&self.compile.compiler);
        // Before any -iquote in the flags, as the includer's own directory is.
        c.arg("-iquote").arg(source_dir).args(flags).stdin(Stdio::null());
        c
    }

    /// Compiles using a warm preamble. False means the caller must run the original command.
    pub fn compile_warm(&self, cache: &Cache, entry: &Entry, dir: &Path) -> io::Result<bool> {
        let mut c = Command::new(&self.compile.compiler);
        // Ours go first: the original may end in `-- file`.
        c.args(warm_flags(dir, entry.preamble_len));
        if io::stderr().is_terminal() {
            c.arg("-fcolor-diagnostics");
        }
        let out = c.args(&self.compile.without_forced).output()?;
        if !out.status.success() {
            return Ok(false);
        }
        if let Some(d) = &self.compile.depfile {
            deps::rewrite(d, &cache.root, &entry.header_paths(self.compile.system_deps), self.compile.phony_deps)?;
        }
        let mut err = io::stderr().lock();
        err.write_all(&fs::read(dir.join("warnings")).unwrap_or_default())?;
        err.write_all(&out.stderr)?;
        Ok(true)
    }
}
