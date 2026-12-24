//! Symbol names that a precompiled header can change.
//!
//! A template's name can contain an expression as somebody wrote it: `is<T>` or `detail::is<T>`. If headers write the
//! same one both ways, clang uses whichever it met first, and a precompiled header is not read in order. Another file
//! may then ask the linker for the other name. A normal compile shows the right ones, so those are remembered.

use std::collections::BTreeSet;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

pub type Names = BTreeSet<u64>;

/// The names at risk in an object file, hashed. `None` if there is no such file.
pub fn in_object(path: &Path) -> Option<Names> {
    // Reading a pipe would never end.
    fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    Some(at_risk(&fs::read(path).ok()?).map(hashed).collect())
}

fn hashed(name: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish()
}

/// Reads any object format: a mangled name runs from `_Z` to the first byte that cannot be part of one.
fn at_risk(object: &[u8]) -> impl Iterator<Item = &[u8]> {
    let in_name = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$');
    let runs = object.split(move |b| !in_name(b));
    runs.filter_map(|run| Some(&run[run.windows(2).position(|w| w == b"_Z")?..])).filter(|n| has_written_scope(n))
}

/// `sr` starts a name that is qualified by something that depends on a template parameter.
fn has_written_scope(name: &[u8]) -> bool {
    name.windows(3).any(|w| w.starts_with(b"sr") && (w[2].is_ascii_digit() || w[2].is_ascii_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names_with_a_written_scope() {
        let object = b"\x7fELF\0main\0_Z3addii\0.text._Z1fIiTnN2onIXsr2isIT_EE5valueE\0__Z1gIXsr6detail2isIT_EE\0";
        let found: Vec<_> = at_risk(object).map(|n| String::from_utf8_lossy(n).into_owned()).collect();
        assert_eq!(found, ["_Z1fIiTnN2onIXsr2isIT_EE5valueE", "_Z1gIXsr6detail2isIT_EE"]);
    }
}
