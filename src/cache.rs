//! On-disk cache: `entries/<key>` describes a preamble, `pch/<key>.<pid>/` holds its files, `last/<file key>`
//! remembers the source text most recently compiled, and `names/<file key>` the `names` in its last normal compile.

use crate::deps;
use crate::names::Names;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const RECENT: Duration = Duration::from_secs(4 * 3600);
const ABANDONED: Duration = Duration::from_secs(30 * 24 * 3600);
const END: &str = "end\n";
const PARTS: [&str; 7] = ["entries", "pch", "last", "names", "slots", "compilers", "discarded"];

fn older_than(path: &Path, age: Duration) -> bool {
    let modified = fs::metadata(path).and_then(|m| m.modified());
    modified.is_ok_and(|t| t.elapsed().is_ok_and(|e| e > age))
}

pub struct Cache {
    pub root: PathBuf,
}

/// A preamble that was built, or one that must not be used (`dir` is `None`) until its headers change.
pub struct Entry {
    pub dir: Option<PathBuf>,
    /// How much of the source the PCH in `dir` replaces.
    pub preamble_len: usize,
    /// Identifies the command that clang's driver ran; see `plan`.
    pub plan: String,
    pub headers: Vec<Header>,
}

/// Stands in for the stamp of a file that must exist but may change.
pub const ANY: &str = "any";

/// Stands in for the stamp of a folder that has the name of a header.
pub const FOLDER: &str = "folder";

/// A file the preamble depends on. `stamp` is `None` for one that must stay absent.
pub struct Header {
    pub path: String,
    pub stamp: Option<String>,
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    User,
    System,
    /// Not for the depfile: a compiler configuration file, or a path that must stay absent.
    Unlisted,
}

const KINDS: [(Kind, &str); 3] = [(Kind::User, "user"), (Kind::System, "system"), (Kind::Unlisted, "unlisted")];

impl Header {
    /// Whether the file is still as it was.
    pub fn is_fresh(&self) -> bool {
        let path = Path::new(&self.path);
        match self.stamp.as_deref() {
            Some(ANY) => path.exists(),
            Some(FOLDER) => path.is_dir(),
            stamp => deps::stamp(path).as_deref() == stamp,
        }
    }
}

impl Entry {
    pub fn is_fresh(&self) -> bool {
        self.headers.iter().all(Header::is_fresh)
    }

    pub fn header_paths(&self, with_system: bool) -> Vec<String> {
        let listed = self.headers.iter().filter(|h| h.kind == Kind::User || (with_system && h.kind == Kind::System));
        listed.map(|h| h.path.clone()).collect()
    }
}

impl Cache {
    pub fn open() -> io::Result<Self> {
        let from =
            |var: &str, sub: &str| std::env::var_os(var).filter(|v| !v.is_empty()).map(|v| Path::new(&v).join(sub));
        let root = from("WARMCC_DIR", "")
            .or_else(|| from("XDG_CACHE_HOME", "warmcc"))
            .or_else(|| from("HOME", ".cache/warmcc"))
            .ok_or_else(|| io::Error::other("no cache directory"))?;
        for sub in PARTS {
            fs::create_dir_all(root.join(sub))?;
        }
        Ok(Self { root: root.canonicalize()? })
    }

    pub fn load(&self, key: &str) -> Option<Entry> {
        let text = fs::read_to_string(self.root.join("entries").join(key)).ok()?;
        let mut lines = text.strip_suffix(END)?.lines();
        let mut first = lines.next()?.splitn(3, '\t');
        let (len, plan, dir) = (first.next()?, first.next()?.to_owned(), first.next()?);
        let (preamble_len, dir) = (len.parse().ok()?, Some(dir).filter(|d| !d.is_empty()).map(PathBuf::from));
        let header = |line: &str| {
            let mut fields = line.splitn(3, '\t');
            let (name, stamp, path) = (fields.next()?, fields.next()?, fields.next()?.to_owned());
            let kind = KINDS.iter().find(|(_, n)| *n == name)?.0;
            Some(Header { path, stamp: Some(stamp.to_owned()).filter(|s| !s.is_empty()), kind })
        };
        let headers = lines.map(header).collect::<Option<_>>()?;
        Some(Entry { dir, preamble_len, plan, headers })
    }

    pub fn store(&self, key: &str, entry: &Entry) -> io::Result<()> {
        let old = self.load(key).and_then(|e| e.dir);
        let dir = entry.dir.as_deref().unwrap_or(Path::new(""));
        let mut text = format!("{}\t{}\t{}\n", entry.preamble_len, entry.plan, dir.display());
        for h in &entry.headers {
            let kind = KINDS.iter().find(|(k, _)| *k == h.kind).map_or("", |(_, name)| name);
            text += &format!("{kind}\t{}\t{}\n", h.stamp.as_deref().unwrap_or(""), h.path);
        }
        self.write("entries", key, &(text + END))?;
        if let Some(old) = old.filter(|o| entry.dir.as_ref() != Some(o)) {
            let _ = fs::remove_dir_all(old);
        }
        self.evict(key)
    }

    /// Marks an entry as recently used, for eviction.
    pub fn touch(&self, key: &str) {
        if let Ok(f) = File::options().append(true).open(self.root.join("entries").join(key)) {
            let _ = f.set_modified(SystemTime::now());
        }
    }

    pub fn pch_root(&self) -> PathBuf {
        self.root.join("pch")
    }

    /// Stops using the preamble in `failed` until its headers change. One whose files have gone is just forgotten.
    pub fn refuse(&self, key: &str, failed: &Path) {
        let Some(entry) = self.load(key).filter(|e| e.dir.as_deref() == Some(failed)) else { return };
        if failed.join("p.pch").exists() {
            let _ = self.store(key, &Entry { dir: None, ..entry });
        } else {
            let _ = fs::remove_file(self.root.join("entries").join(key));
        }
    }

    /// Number of warm files and the bytes they take.
    pub fn usage(&self) -> (usize, u64) {
        let dirs = self.names("entries").into_iter().filter_map(|k| self.load(&k)?.dir);
        let sizes = dirs.map(|d| fs::metadata(d.join("p.pch")).map_or(0, |m| m.len()));
        sizes.fold((0, 0), |(n, total), size| (n + 1, total + size))
    }

    /// Deletes everything warmcc made, and nothing else that may be in the directory.
    pub fn clear(&self) -> io::Result<()> {
        for part in PARTS {
            // A waiting build may put a file back meanwhile.
            fs::remove_dir_all(self.root.join(part)).or_else(|_| fs::remove_dir_all(self.root.join(part)))?;
        }
        for file in ["history", "history.old"] {
            let _ = fs::remove_file(self.root.join(file));
        }
        Ok(())
    }

    fn names(&self, part: &str) -> Vec<String> {
        let files = fs::read_dir(self.root.join(part)).into_iter().flatten().flatten();
        files.filter_map(|e| e.file_name().into_string().ok()).filter(|n| !n.starts_with('.')).collect()
    }

    pub fn new_pch_dir(&self, key: &str) -> io::Result<PathBuf> {
        let dir = self.root.join("pch").join(format!("{key}.{}", deps::unique()));
        fs::create_dir(&dir)?;
        Ok(dir)
    }

    /// A name for a file that this process removes again.
    pub fn temporary(&self) -> PathBuf {
        self.root.join("last").join(format!(".{}", deps::unique()))
    }

    /// Records the text now being compiled; true if this file was last compiled with different text.
    pub fn source_was_edited(&self, file_key: &str, source_hash: &str) -> bool {
        let last = fs::read_to_string(self.root.join("last").join(file_key)).ok();
        if last.as_deref() != Some(source_hash) {
            let _ = self.write("last", file_key, source_hash);
        }
        last.is_some_and(|l| l != source_hash)
    }

    pub fn remember_names(&self, file_key: &str, names: &Names) {
        let text: String = names.iter().map(|n| format!("{n:x}\n")).collect();
        let _ = self.write("names", file_key, &text);
    }

    pub fn knows_names(&self, file_key: &str, names: &Names) -> bool {
        names.is_subset(&self.known_names(file_key))
    }

    pub fn known_names(&self, key: &str) -> Names {
        let known = fs::read_to_string(self.root.join("names").join(key)).unwrap_or_default();
        known.lines().filter_map(|l| u64::from_str_radix(l, 16).ok()).collect()
    }

    pub fn is_clang(&self, compiler_key: &str, ask: impl FnOnce() -> Option<bool>) -> bool {
        let known = fs::read_to_string(self.root.join("compilers").join(compiler_key)).ok();
        known.map(|k| k == "clang").unwrap_or_else(|| {
            let Some(answer) = ask() else { return false };
            let _ = self.write("compilers", compiler_key, if answer { "clang" } else { "other" });
            answer
        })
    }

    /// Number of warm compiles in a row that were in vain.
    pub fn discarded(&self, key: &str) -> u32 {
        fs::read_to_string(self.root.join("discarded").join(key)).ok().and_then(|n| n.parse().ok()).unwrap_or(0)
    }

    pub fn set_discarded(&self, key: &str, count: u32) {
        if self.discarded(key) != count {
            let _ = self.write("discarded", key, &count.to_string());
        }
    }

    /// The libraries beside a compiler that hold most of it, found once for each compiler.
    pub fn compiler_libraries(&self, compiler_key: &str, compiler: &Path) -> Vec<PathBuf> {
        let name = format!("{compiler_key}.libraries");
        let known = fs::read_to_string(self.root.join("compilers").join(&name)).ok();
        let known = known.unwrap_or_else(|| {
            let folder = compiler.parent().and_then(Path::parent).map(|p| p.join("lib")).unwrap_or_default();
            let files = fs::read_dir(&folder).into_iter().flatten().flatten();
            let files = files.filter_map(|e| e.file_name().into_string().ok());
            let mut ours: Vec<_> =
                files.filter(|n| n.starts_with("libclang-cpp") || n.starts_with("libLLVM")).collect();
            ours.sort();
            let text =
                ours.iter().filter_map(|n| folder.join(n).to_str().map(|p| format!("{p}\n"))).collect::<String>();
            let _ = self.write("compilers", &name, &text);
            text
        });
        known.lines().map(PathBuf::from).collect()
    }

    /// True if a warm compile used or built this entry in the last few hours.
    pub fn used_recently(&self, key: &str) -> bool {
        !older_than(&self.root.join("entries").join(key), RECENT)
    }

    /// Locks one of `count` files that all processes share. Released when the file is dropped.
    pub fn lock_one_of(&self, name: &str, count: usize) -> Option<File> {
        (0..count).find_map(|i| {
            let f = File::create(self.root.join("slots").join(format!("{name}{i}"))).ok()?;
            f.try_lock().ok().map(|_| f)
        })
    }

    fn write(&self, sub: &str, name: &str, text: &str) -> io::Result<()> {
        let tmp = self.root.join(sub).join(format!(".{name}.{}", deps::unique()));
        fs::write(&tmp, text).inspect_err(|_| drop(fs::remove_file(&tmp)))?;
        fs::rename(tmp, self.root.join(sub).join(name))
    }

    /// Removes records nobody has used for a month, and preambles whose build or replacement was interrupted.
    fn sweep(&self) {
        for part in ["entries", "last", "names", "discarded"] {
            let old = self.names(part).into_iter().map(|n| self.root.join(part).join(n));
            old.filter(|p| older_than(p, ABANDONED)).for_each(|p| drop(fs::remove_file(p)));
        }
        // Left by a write that a full disk or a signal cut short.
        for part in PARTS {
            let files = fs::read_dir(self.root.join(part)).into_iter().flatten().flatten().map(|e| e.path());
            let hidden = files.filter(|p| p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b".")));
            hidden.filter(|p| older_than(p, RECENT)).for_each(|p| drop(fs::remove_file(p)));
        }
        let used: HashSet<_> = self.names("entries").iter().filter_map(|k| self.load(k)?.dir).collect();
        let dirs = self.names("pch").into_iter().map(|n| self.root.join("pch").join(n));
        dirs.filter(|d| !used.contains(d) && older_than(d, RECENT)).for_each(|d| drop(fs::remove_dir_all(d)));
    }

    /// Drops the least recently used preambles until the cache fits `WARMCC_MAX_GB` (default 10).
    fn evict(&self, keep: &str) -> io::Result<()> {
        let max_gb = std::env::var("WARMCC_MAX_GB").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(10.0);
        let mut left = (max_gb * 1e9) as u64;
        self.sweep();
        let used = |name: &str| fs::metadata(self.root.join("entries").join(name)).and_then(|m| m.modified()).ok();
        let mut entries: Vec<_> = self.names("entries").into_iter().filter_map(|n| Some((used(&n)?, n))).collect();
        entries.sort_by_key(|e| std::cmp::Reverse((e.1 == keep, e.0)));
        for (_, name) in entries {
            let Some(dir) = self.load(&name).and_then(|e| e.dir) else { continue };
            let size = fs::metadata(dir.join("p.pch")).map_or(0, |m| m.len());
            if name != keep && size > left {
                fs::remove_file(self.root.join("entries").join(&name))?;
                fs::remove_dir_all(dir)?;
            }
            left = left.saturating_sub(size);
        }
        Ok(())
    }
}
