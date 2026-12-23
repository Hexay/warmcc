//! Where a new file would change which header an `#include` finds.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The include search path, in order, of a compiler command that has its flags but no input yet.
pub fn directories(mut clang: Command) -> io::Result<Vec<PathBuf>> {
    let out = clang.args(["-v", "-E", "-x", "c++", "/dev/null"]).env("LC_ALL", "C").output()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let listed =
        text.lines().skip_while(|l| !l.starts_with("#include \"...\"")).take_while(|l| *l != "End of search list.");
    let found: Vec<_> = listed.filter_map(|l| l.strip_prefix(' ')).map(PathBuf::from).collect();
    if found.is_empty() { Err(io::Error::other("no include search path")) } else { Ok(found) }
}

/// Paths that do not exist but would be found before one of `headers`. If a whole directory is missing, it stands
/// for the files in it.
pub fn shadows<'a>(headers: impl Iterator<Item = &'a str>, directories: &[PathBuf]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for header in headers.map(Path::new) {
        for (i, dir) in directories.iter().enumerate() {
            let Ok(name) = header.strip_prefix(dir) else { continue };
            for earlier in &directories[..i] {
                let candidate = earlier.join(name);
                let missing = candidate.ancestors().take_while(|p| !p.exists()).last();
                out.extend(missing.and_then(Path::to_str).map(str::to_owned));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_earlier_missing_places() {
        let root = std::env::temp_dir().join(format!("warmcc-search-{}", std::process::id()));
        for d in ["a", "b/sub", "c/sub"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let dirs = ["a", "b", "c"].map(|d| root.join(d));
        let header = root.join("c/sub/h.h");
        let found = shadows([header.to_str().unwrap()].into_iter(), &dirs);
        let expected = ["a/sub", "b/sub/h.h"].map(|p| root.join(p).to_str().unwrap().to_owned());
        assert_eq!(found.into_iter().collect::<Vec<_>>(), expected);
        std::fs::remove_dir_all(root).unwrap();
    }
}
