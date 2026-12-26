//! The symbols of an LLVM bitcode file, which clang writes instead of an object file with `-flto`.
//!
//! See LLVM's `docs/BitCodeFormat.rst` and `llvm/Object/IRSymtab.h`.

use crate::symbols::{number, part};
use std::ops::RangeInclusive;

const MAGIC: [u8; 4] = [b'B', b'C', 0xc0, 0xde];
/// Clang puts this in front for macOS.
const WRAPPER: [u8; 4] = [0xde, 0xc0, 0x17, 0x0b];
const SYMBOLS: usize = 25;
const STRINGS: usize = 23;
/// Of the table of symbols. What is read here is the same in all of them.
const VERSIONS: RangeInclusive<usize> = 3..=5;
const SYMBOL: usize = 24;
const IS_UNDEFINED: usize = 1 << 3;

pub struct Symbol<'a> {
    pub name: &'a [u8],
    pub is_undefined: bool,
}

/// `None` for any other format, and if there is debug info, as that names more than the symbols.
pub fn symbols(object: &[u8]) -> Option<Vec<Symbol<'_>>> {
    let bitcode = unwrapped(object)?;
    let marker = b"Debug Info Version";
    if bitcode.windows(marker.len()).any(|w| w == marker) {
        return None;
    }
    let (table, strings) = (blob(bitcode, SYMBOLS)?, blob(bitcode, STRINGS)?);
    let field = |i: usize| number(table, 4 * i, 4);
    if !VERSIONS.contains(&field(0)?) {
        return None;
    }
    let symbols = part(table, field(7)?, field(8)?.checked_mul(SYMBOL)?)?.as_chunks::<SYMBOL>().0;
    symbols
        .iter()
        .map(|s| {
            let name = part(strings, number(s, 0, 4)?, number(s, 4, 4)?)?;
            Some(Symbol { name, is_undefined: number(s, 20, 4)? & IS_UNDEFINED != 0 })
        })
        .collect()
}

/// `None` if it is not bitcode.
pub fn unwrapped(object: &[u8]) -> Option<&[u8]> {
    let bitcode = if object.starts_with(&WRAPPER) {
        part(object, number(object, 8, 4)?, number(object, 12, 4)?)?
    } else {
        object
    };
    bitcode.starts_with(&MAGIC).then_some(bitcode)
}

/// The top-level blocks, each with its kind and the width of its abbreviations.
pub fn blocks(bitcode: &[u8]) -> Option<Vec<(usize, usize, &[u8])>> {
    const ENTER_BLOCK: usize = 1;
    let (mut at, mut found) = (MAGIC.len(), Vec::new());
    while at < bitcode.len() {
        let head = number(bitcode, at, 4)?;
        let block = part(bitcode, at + 8, number(bitcode, at + 4, 4)?.checked_mul(4)?)?;
        if head & 3 != ENTER_BLOCK {
            return None;
        }
        found.push((head >> 2 & 0xff, head >> 10 & 0xf, block));
        at += 8 + block.len();
    }
    Some(found)
}

pub fn strings(bitcode: &[u8]) -> Option<&[u8]> {
    blob(bitcode, STRINGS)
}

/// The contents of the only top-level block of a kind, if it holds one blob.
fn blob(bitcode: &[u8], kind: usize) -> Option<&[u8]> {
    /// Defines an abbreviation for a record that is one blob, and starts such a record.
    const ONE_BLOB: [u8; 3] = [0x12, 0x03, 0x94];
    let mut found = blocks(bitcode)?.into_iter().filter(|(k, ..)| *k == kind);
    let block = found.next()?.2.strip_prefix(&ONE_BLOB)?;
    if found.next().is_some() {
        return None;
    }
    // Six bits at a time, of which the highest says that more follow.
    let (mut len, mut bits) = (0, 0);
    loop {
        let six = number(block, bits / 8, 1)? >> (bits % 8) | number(block, bits / 8 + 1, 1)? << (8 - bits % 8);
        len |= (six & 31) << (bits / 6 * 5);
        bits += 6;
        if six & 32 == 0 {
            break;
        }
        if bits > 36 {
            return None;
        }
    }
    let start = (ONE_BLOB.len() + bits.div_ceil(8)).next_multiple_of(4) - ONE_BLOB.len();
    part(block, start, len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn compiled(name: &str, flags: &[&str], source: &str) -> Option<Vec<(String, bool)>> {
        let dir = std::env::temp_dir().join(format!("warmcc-bitcode-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.cc"), source).unwrap();
        let run = Command::new("clang++").args(flags).args(["-c", "a.cc", "-o", "a.o"]).current_dir(&dir).status();
        assert!(run.unwrap().success());
        let object = std::fs::read(dir.join("a.o")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        for cut in 0..object.len().min(5000) {
            symbols(&object[..cut]);
        }
        let read = symbols(&object)?.into_iter();
        Some(read.map(|s| (String::from_utf8_lossy(s.name).into_owned(), s.is_undefined)).collect())
    }

    #[test]
    fn reads_every_symbol() {
        let source = "void gone(); void here() { gone(); }";
        for (i, flags) in [["-flto", "-O0"], ["-flto=thin", "-O2"]].iter().enumerate() {
            let found = compiled(&format!("few-{i}"), flags, source).unwrap();
            for (name, is_undefined) in [("_Z4gonev", true), ("_Z4herev", false)] {
                assert!(found.iter().any(|(n, u)| n.ends_with(name) && *u == is_undefined), "{found:?}");
            }
        }
        let many: String = (0..3000).map(|i| format!("void f{i}() {{}}\n")).collect();
        assert_eq!(compiled("many", &["-flto"], &many).unwrap().len(), 3000);
    }

    #[test]
    fn leaves_other_files_alone() {
        assert!(compiled("debug", &["-flto", "-g"], "void here() {}").is_none());
        assert!(compiled("object", &["-O0"], "void here() {}").is_none());
    }
}
