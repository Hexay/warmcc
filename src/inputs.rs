//! Everything on disk that decides what a preamble means.

use crate::cache::{ANY, Entry, FOLDER, Header, Kind};
use crate::search::{Consulted, Search, shadows};
use crate::text::normalised;
use crate::warm::Job;
use crate::{args, deps};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{fs, io};

pub struct Inputs {
    pub headers: Vec<Header>,
    /// Whether a header asks for a file in a way that could not be followed.
    pub unclear: bool,
}

impl Entry {
    /// Without the files that a header only asked about.
    pub fn read_headers(&self) -> impl Iterator<Item = &Header> {
        self.headers.iter().filter(|h| h.kind != Kind::Unlisted)
    }
}

impl Job {
    /// Takes the headers that clang read.
    pub fn inputs(&self, read: &[String], preamble: &[u8], search: &Search, started: SystemTime) -> io::Result<Inputs> {
        let mut headers = Vec::new();
        for path in read {
            let stamp = deps::stamp(Path::new(path)).filter(|_| deps::is_older(Path::new(path), started));
            let stamp = Some(stamp.ok_or_else(|| io::Error::other("header changed during build"))?);
            headers.push(Header { kind: Kind::System, path: path.clone(), stamp });
        }
        let mut texts = vec![(self.source_dir().to_owned(), normalised(preamble))];
        for path in read.iter().map(Path::new) {
            texts.push((path.parent().unwrap_or(Path::new("")).to_owned(), normalised(&fs::read(path)?)));
        }
        let configured = search.config_files.iter().filter_map(|f| fs::read_to_string(f).ok());
        let configured: Vec<_> =
            configured.flat_map(|t| t.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).collect();
        let macros = args::defined_macros(&self.compile.shared) + &args::defined_macros(&configured);
        let mut consulted = Consulted::new(&texts, &macros, read, &search.directories);
        consulted.absent.extend(shadows(read.iter().map(String::as_str), &search.directories));
        consulted.absent.extend(search.missing.iter().cloned());
        headers.extend(consulted.absent.into_iter().map(|path| {
            let stamp = Path::new(&path).is_dir().then(|| FOLDER.to_owned());
            Header { path, stamp, kind: Kind::Unlisted }
        }));
        let included: HashSet<_> = headers.iter().map(|h| h.path.clone()).collect();
        let present = consulted.present.into_iter().filter(|p| !included.contains(p));
        headers.extend(present.map(|path| Header { path, stamp: Some(ANY.into()), kind: Kind::Unlisted }));
        // A new or changed configuration file shows in the plan.
        let configured = search.config_files.iter().any(|f| !args::is_plain_config(Path::new(f)));
        Ok(Inputs { headers, unclear: consulted.unclear || configured || search.has_header_map })
    }

    pub fn source_dir(&self) -> &Path {
        self.compile.source.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
    }
}

/// Where the directories that flags or the environment name really are, if a symlink leads there, because it can change unnoticed.
pub fn linked_directories(flags: &[String]) -> Vec<Option<PathBuf>> {
    let here = std::env::current_dir().unwrap_or_default();
    let real = |d: PathBuf| d.canonicalize().ok().filter(|r| *r != here.join(&d).components().collect::<PathBuf>());
    let named: Vec<_> = ["CPATH", "CPLUS_INCLUDE_PATH"].iter().filter_map(std::env::var_os).collect();
    let named = named.iter().flat_map(std::env::split_paths);
    args::directories(flags).into_iter().map(PathBuf::from).chain(named).map(real).collect()
}
