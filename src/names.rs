//! Symbol names that a precompiled header can change.
//!
//! Clang works some names out from what it has read so far, and a precompiled header is not read in order.
//!
//! A template's name can contain an expression as somebody wrote it: `is<T>` or `detail::is<T>`. If headers write the
//! same one both ways, clang uses whichever it met first. The name of a lambda in an inline function may or may not get
//! that function's ABI tag, as in `split[abi:cxx11]`. Another file may then ask the linker for the other name. A normal
//! compile shows the right ones, so those are remembered.

use crate::{bitcode, symbols};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

pub type Names = BTreeSet<u64>;

/// The names at risk in an object file, hashed. `None` if there is no such file. With them go the symbols it lacks: all
/// of them, or for a warm compile the `expected` ones; see `emitted`.
pub fn in_object(path: &Path, expected: Option<&HashSet<Vec<u8>>>) -> Option<Names> {
    // Reading a pipe would never end.
    fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let object = fs::read(path).ok()?;
    let is_expected = |s: &[u8]| expected.is_none_or(|e| e.contains(s));
    if let Some(all) = bitcode::symbols(&object) {
        let names =
            all.iter().flat_map(|s| at_risk(s.name).chain((s.is_undefined && is_expected(s.name)).then_some(s.name)));
        return Some(names.map(hashed).collect());
    }
    // In a format that is not understood, take every name in it for one that is missing.
    let lacks = symbols::undefined(&object).unwrap_or_else(|| object.split(|b| !in_name(b)).collect());
    let lacks = lacks.into_iter().filter(|s| is_expected(s));
    Some(at_risk(&object).chain(lacks).map(hashed).collect())
}

fn hashed(name: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish()
}

fn in_name(b: &u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$')
}

/// Reads any object format: a mangled name runs from `_Z` to the first byte that cannot be part of one.
fn at_risk(object: &[u8]) -> impl Iterator<Item = &[u8]> {
    let runs = object.split(|b| !in_name(b));
    runs.filter_map(|run| Some(&run[run.windows(2).position(|w| w == b"_Z")?..])).filter(|n| depends_on_order(n))
}

/// True for a written scope (`sr`), a lambda that other files can see (`EUl`), and anything else declared inside a
/// function (`Z` after another capital) if there is an ABI tag (`B` and a length). A tag alone is common and harmless.
pub fn depends_on_order(name: &[u8]) -> bool {
    let has = |test: fn(&[u8]) -> bool| name.windows(3).any(test);
    let scope = |w: &[u8]| w.starts_with(b"sr") && (w[2].is_ascii_digit() || w[2].is_ascii_uppercase());
    let tag = |w: &[u8]| w[0] == b'B' && w[1].is_ascii_digit();
    let local = |w: &[u8]| w[0].is_ascii_uppercase() && w[1] == b'Z';
    has(scope) || has(|w| w == b"EUl") || (has(tag) && has(local)) || has_bare_expression(name)
}

/// An expression (`X`) that starts with a template written without its scope, such as `X4is_vI`, perhaps after an
/// operator, as in `Xnt4is_vI`.
fn has_bare_expression(name: &[u8]) -> bool {
    let mut starts = name.iter().enumerate().filter(|(_, b)| **b == b'X').map(|(i, _)| &name[i + 1..]);
    starts.any(|rest| {
        let operators = rest.iter().take_while(|b| b.is_ascii_lowercase()).count();
        let rest = &rest[operators..];
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let len = std::str::from_utf8(&rest[..digits]).ok().and_then(|n| n.parse::<usize>().ok());
        len.is_some_and(|len| len > 0 && rest.get(digits.saturating_add(len)) == Some(&b'I'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_lambdas_and_tags() {
        let object = b"_ZZ4mainENK3$_0clEv\0_ZNK1AIZ5splitvEUlT_E_E3getEv\0_ZNK1AIZ5splitB5cxx11vEUlvE_E\0_Z1fB3tagv\0_ZZ1fB3tagvE1x\0";
        assert_eq!(at_risk(object).count(), 3);
    }

    #[test]
    fn finds_names_with_a_written_scope() {
        let object = b"\x7fELF\0main\0_Z3addii\0.text._Z1fIiTnN2onIXsr2isIT_EE5valueE\0__Z1gIXsr6detail2isIT_EE\0";
        let found: Vec<_> = at_risk(object).map(|n| String::from_utf8_lossy(n).into_owned()).collect();
        assert_eq!(at_risk(b"_Z3onIX4is_vIT_EE\0_Z3onIXnt4is_vIT_EE\0_Z6SSEX86v\0_Z3MAX4abcdv\0").count(), 2);
        assert_eq!(found, ["_Z1fIiTnN2onIXsr2isIT_EE5valueE", "_Z1gIXsr6detail2isIT_EE"]);
    }
}
