//! The variables of an LLVM bitcode file, which its table of symbols says too little about.
//!
//! See LLVM's `docs/BitCodeFormat.rst` and `llvm/Bitcode/LLVMBitCodes.h`.

use crate::bitcode::{blocks, strings};
use crate::symbols::{Place, part};
use std::ops::RangeInclusive;

const MODULE: usize = 8;

/// The variables that other objects may define too, also those that start as zero. `None` if this is not understood.
pub fn shared(bitcode: &[u8]) -> Option<Vec<(&[u8], Place)>> {
    const VERSION: u64 = 1;
    const VARIABLE: u64 = 7;
    const NAMES_ARE_STRINGS: u64 = 2;
    const IS_CONSTANT: u64 = 1;
    /// Weak or link-once, now and as they were written long ago.
    const SHARED: [u64; 8] = [1, 4, 10, 11, 16, 17, 18, 19];
    let names = strings(bitcode)?;
    let mut found = Vec::new();
    for (_, width, block) in blocks(bitcode)?.into_iter().filter(|(kind, ..)| *kind == MODULE) {
        let mut has_version = false;
        for record in records(block, width, VERSION..=VARIABLE)? {
            match record[..] {
                [VERSION, version, ..] => has_version = version == NAMES_ARE_STRINGS,
                [VARIABLE, at, len, _, flags, value, linkage, ..] if has_version => {
                    let name = part(names, usize::try_from(at).ok()?, usize::try_from(len).ok()?)?;
                    let place = if flags & IS_CONSTANT != 0 { Place::ReadOnly } else { Place::Writable };
                    if value != 0 && SHARED.contains(&linkage) {
                        found.push((name, place));
                    }
                }
                [VARIABLE, ..] => return None,
                _ => {}
            }
        }
    }
    Some(found)
}

struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn fixed(&mut self, width: usize) -> Option<u64> {
        let mut value = 0;
        for i in 0..width {
            let bit = self.bytes.get(self.at / 8)? >> (self.at % 8) & 1;
            value |= u64::from(bit).checked_shl(i as u32)?;
            self.at += 1;
        }
        Some(value)
    }

    /// In pieces of which the highest bit says that more follow.
    fn variable(&mut self, width: usize) -> Option<u64> {
        let (mut value, mut shift) = (0, 0);
        loop {
            let piece = self.fixed(width)?;
            let more = 1 << (width - 1);
            value |= (piece & (more - 1)).checked_shl(shift)?;
            shift += width as u32 - 1;
            if piece & more == 0 {
                return Some(value);
            }
        }
    }

    fn align(&mut self) {
        self.at = self.at.next_multiple_of(32);
    }
}

#[derive(Clone, Copy)]
enum Field {
    Literal(u64),
    Fixed(usize),
    Variable(usize),
    Array,
    Character,
    Blob,
}

/// The records of a block with these codes, but not those of the blocks in it. Each starts with its code.
fn records(block: &[u8], width: usize, wanted: RangeInclusive<u64>) -> Option<Vec<Vec<u64>>> {
    const END: u64 = 0;
    const ENTER_BLOCK: u64 = 1;
    const DEFINE: u64 = 2;
    const PLAIN: u64 = 3;
    if !(2..=32).contains(&width) {
        return None;
    }
    let (mut bits, mut shapes, mut found) = (Bits { bytes: block, at: 0 }, Vec::new(), Vec::new());
    loop {
        let record = match bits.fixed(width)? {
            END => return Some(found),
            ENTER_BLOCK => {
                bits.variable(8)?;
                bits.variable(4)?;
                bits.align();
                let words = usize::try_from(bits.fixed(32)?).ok()?;
                bits.at = bits.at.checked_add(words.checked_mul(32)?)?;
                continue;
            }
            DEFINE => {
                shapes.push(shape(&mut bits)?);
                continue;
            }
            PLAIN => {
                let code = bits.variable(6)?;
                let count = bits.variable(6)?;
                let mut record = vec![code];
                for _ in 0..count {
                    record.push(bits.variable(6)?);
                }
                record
            }
            id => shaped(&mut bits, shapes.get(usize::try_from(id).ok()? - 4)?)?,
        };
        if record.first().is_some_and(|code| wanted.contains(code)) {
            found.push(record);
        }
    }
}

fn shape(bits: &mut Bits) -> Option<Vec<Field>> {
    let count = bits.variable(5)?;
    let mut fields = Vec::new();
    for _ in 0..count {
        if bits.fixed(1)? == 1 {
            fields.push(Field::Literal(bits.variable(8)?));
            continue;
        }
        fields.push(match bits.fixed(3)? {
            kind @ (1 | 2) => match (kind, usize::try_from(bits.variable(5)?).ok()?) {
                (_, 0) => Field::Literal(0),
                (1, width @ 1..=64) => Field::Fixed(width),
                (2, width @ 2..=32) => Field::Variable(width),
                _ => return None,
            },
            3 => Field::Array,
            4 => Field::Character,
            5 => Field::Blob,
            _ => return None,
        });
    }
    Some(fields)
}

fn shaped(bits: &mut Bits, fields: &[Field]) -> Option<Vec<u64>> {
    let single = |bits: &mut Bits, field: Field| match field {
        Field::Literal(value) => Some(value),
        Field::Fixed(width) => bits.fixed(width),
        Field::Variable(width) => bits.variable(width),
        Field::Character => bits.fixed(6),
        Field::Array | Field::Blob => None,
    };
    let mut record = Vec::new();
    for (i, field) in fields.iter().enumerate() {
        match field {
            Field::Array => {
                let element = *fields.get(i + 1)?;
                for _ in 0..bits.variable(6)? {
                    record.push(single(bits, element)?);
                }
                break;
            }
            Field::Blob => {
                let len = usize::try_from(bits.variable(6)?).ok()?;
                bits.align();
                bits.at = bits.at.checked_add(len.checked_mul(8)?)?;
                bits.align();
            }
            _ => record.push(single(bits, *field)?),
        }
    }
    Some(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitcode::unwrapped;
    use std::process::Command;

    #[test]
    fn finds_where_variables_are() {
        let source = "int most(); inline const int fixed = 4; inline int set = 5; inline const int late = most();\n\
            const int own = 6; const void* all[] = {&fixed, &set, &late, &own};\n\
            inline const int& get() { static const int inner = 7; static const int slow = most(); return all[0] ? inner : slow; }\n\
            const int* here() { return &get(); }";
        let dir = std::env::temp_dir().join(format!("warmcc-globals-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.cc"), source).unwrap();
        for flags in [["-flto", "-O0"], ["-flto=thin", "-O2"], ["-flto", "-g"], ["-flto=thin", "-fsplit-lto-unit"]] {
            let mut clang = Command::new("clang++");
            clang.args(flags).args(["-std=c++17", "-c", "a.cc", "-o", "a.o"]).current_dir(&dir);
            assert!(clang.status().unwrap().success());
            let object = std::fs::read(dir.join("a.o")).unwrap();
            let bitcode = unwrapped(&object).unwrap();
            for cut in 0..bitcode.len().min(5000) {
                shared(&bitcode[..cut]);
            }
            let found = shared(bitcode).unwrap();
            let find = |name: &str| found.iter().find(|(n, _)| n.ends_with(name.as_bytes())).map(|(_, p)| *p);
            assert_eq!(["fixed", "5inner"].map(find), [Some(Place::ReadOnly); 2], "{flags:?}");
            assert_eq!(find("set"), Some(Place::Writable), "{flags:?}");
            assert_eq!(["late", "4slow"].map(find), [Some(Place::Writable); 2], "{flags:?}");
            assert_eq!(["own", "herev"].map(find), [None; 2], "{flags:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
