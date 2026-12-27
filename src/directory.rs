//! A place where clang looks for headers. In a framework folder, `<Audio/a.h>` is `Audio.framework/Headers/a.h`.

use crate::deps;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

const PARTS: [&str; 2] = ["Headers", "PrivateHeaders"];

pub struct Directory {
    path: PathBuf,
    has_frameworks: bool,
}

impl From<PathBuf> for Directory {
    fn from(path: PathBuf) -> Self {
        Self { path, has_frameworks: false }
    }
}

impl Directory {
    /// Takes a line of clang's list.
    pub fn read(line: &str) -> Self {
        let framework = line.strip_suffix(" (framework directory)");
        Self { path: framework.unwrap_or(line).into(), has_frameworks: framework.is_some() }
    }

    /// The files that `#include <name>` can mean here.
    pub fn places(&self, name: &Path) -> Vec<PathBuf> {
        if !self.has_frameworks {
            return vec![self.path.join(name)];
        }
        let mut parts = name.components();
        let (Some(Component::Normal(first)), rest) = (parts.next(), parts.as_path()) else { return Vec::new() };
        if rest == Path::new("") {
            return Vec::new();
        }
        let mut framework = first.to_owned();
        framework.push(".framework");
        PARTS.map(|part| self.path.join(&framework).join(part).join(rest)).into()
    }

    /// How an `#include` names a header that lies here.
    pub fn name_of(&self, header: &Path) -> Option<PathBuf> {
        // Clang lists `./inc/x.h` as `inc/x.h`.
        let inside = plain(header).strip_prefix(plain(&self.path)).ok()?;
        if !self.has_frameworks {
            return Some(inside.to_owned());
        }
        let parts: Vec<_> = inside.components().map(Component::as_os_str).collect();
        let is_framework = |p: &&OsStr| Path::new(p).extension().is_some_and(|e| e == "framework");
        let at = parts.iter().rposition(is_framework)?;
        let headers = at + parts[at..].iter().position(|p| PARTS.iter().any(|name| p == name))?;
        let first = Path::new(parts[at]).file_stem()?;
        Some(std::iter::once(&first).chain(&parts[headers + 1..]).collect())
    }
}

fn plain(path: &Path) -> &Path {
    if path == Path::new(".") { Path::new("") } else { deps::name_of(path).map_or(path, Path::new) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_headers_of_frameworks() {
        let dir = Directory::read("/F (framework directory)");
        let place = |part: &str| PathBuf::from(format!("/F/Audio.framework/{part}/sub/a.h"));
        assert_eq!(dir.places(Path::new("Audio/sub/a.h")), [place("Headers"), place("PrivateHeaders")]);
        assert!(dir.places(Path::new("vector")).is_empty());
        for path in [
            "Audio.framework/Headers",
            "Audio.framework/Versions/A/Headers",
            "B.framework/Frameworks/Audio.framework/PrivateHeaders",
        ] {
            assert_eq!(dir.name_of(Path::new(&format!("/F/{path}/sub/a.h"))), Some("Audio/sub/a.h".into()), "{path}");
        }
        assert_eq!(dir.name_of(Path::new("/F/other/a.h")), None);
        assert_eq!(Directory::read("/F").places(Path::new("a/b.h")), [Path::new("/F/a/b.h")]);
    }
}
