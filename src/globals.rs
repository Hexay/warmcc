//! The variables of an LLVM bitcode file, which its table of symbols says too little about.
//!
//! See LLVM's `docs/BitCodeFormat.rst` and `llvm/Bitcode/LLVMBitCodes.h`.

use crate::bitcode::{blocks, strings};
use crate::symbols::{Content, Symbol, part};
use std::collections::HashMap;

const MODULE: usize = 8;
const CONSTANTS: usize = 11;

/// All variables that it defines. `None` if this is not understood.
pub fn all(bitcode: &[u8]) -> Option<Vec<Symbol<'_>>> {
    let names = strings(bitcode)?;
    let mut found = Vec::new();
    for (_, width, block) in blocks(bitcode)?.into_iter().filter(|(kind, ..)| *kind == MODULE) {
        found.extend(in_module(block, width, names)?);
    }
    Some(found)
}

fn in_module<'a>(block: &[u8], width: usize, names: &'a [u8]) -> Option<Vec<Symbol<'a>>> {
    const VERSION: u64 = 1;
    const VARIABLE: u64 = 7;
    /// Functions, and other names for something.
    const OTHERS: [u64; 4] = [8, 9, 14, 15];
    const NAMES_ARE_STRINGS: u64 = 2;
    const IS_CONSTANT: u64 = 1;
    /// Weak or link-once, now and as they were written long ago.
    const SHARED: [u64; 8] = [1, 4, 10, 11, 16, 17, 18, 19];
    const OWN: [u64; 2] = [3, 9];
    const TYPE: u64 = 1;
    const NULL: u64 = 2;
    let (mut has_version, mut values, mut found) = (false, 0, Vec::new());
    let inner = read(block, width, &[], |record| match *record {
        [VERSION, version, ..] => {
            has_version = version == NAMES_ARE_STRINGS;
            Some(())
        }
        [VARIABLE, at, len, _, flags, value, linkage, ..] if has_version => {
            values += 1;
            let name = part(names, usize::try_from(at).ok()?, usize::try_from(len).ok()?)?;
            if value != 0 && (SHARED.contains(&linkage) || OWN.contains(&linkage)) {
                found.push((name, SHARED.contains(&linkage), flags & IS_CONSTANT != 0, value - 1));
            }
            Some(())
        }
        [VARIABLE, ..] => None,
        [code, ..] => {
            values += u64::from(OTHERS.contains(&code));
            Some(())
        }
        [] => None,
    })?;
    // Each constant is known by its number, which goes on from those above.
    let mut zeroes = Vec::new();
    for (_, width, block) in inner.blocks.iter().filter(|(kind, ..)| *kind == CONSTANTS) {
        let shapes = inner.shapes.get(&(CONSTANTS as u64)).map_or(&[][..], |s| s);
        read(block, *width, shapes, |record| {
            if *record.first()? == NULL {
                zeroes.push(values);
            }
            values += u64::from(record[0] != TYPE);
            Some(())
        })?;
    }
    let content = |is_constant: bool, value: u64| match is_constant {
        true => Content::Fixed,
        false if zeroes.binary_search(&value).is_ok() => Content::Zero,
        false => Content::Value,
    };
    let read = |(name, is_shared, is_constant, value): (_, bool, _, _)| {
        let content = content(is_constant, value);
        Symbol {
            name,
            is_undefined: false,
            shared: is_shared.then_some(content),
            is_own_zero: !is_shared && content == Content::Zero,
        }
    };
    Some(found.into_iter().map(read).collect())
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

#[derive(Default)]
struct Inner<'a> {
    /// As from `blocks`.
    blocks: Vec<(usize, usize, &'a [u8])>,
    /// What a block says about the records in others, by their kind.
    shapes: HashMap<u64, Vec<Vec<Field>>>,
}

/// Shows each record of a block to `each`, with its code first, and returns the blocks in it.
fn read<'a>(
    block: &'a [u8],
    width: usize,
    shapes: &[Vec<Field>],
    mut each: impl FnMut(&[u64]) -> Option<()>,
) -> Option<Inner<'a>> {
    const END: u64 = 0;
    const ENTER_BLOCK: u64 = 1;
    const DEFINE: u64 = 2;
    const PLAIN: u64 = 3;
    const ABOUT_OTHERS: usize = 0;
    if !(2..=32).contains(&width) {
        return None;
    }
    let (mut bits, mut shapes, mut inner) = (Bits { bytes: block, at: 0 }, shapes.to_vec(), Inner::default());
    loop {
        let record = match bits.fixed(width)? {
            END => return Some(inner),
            ENTER_BLOCK => {
                let (kind, width) =
                    (usize::try_from(bits.variable(8)?).ok()?, usize::try_from(bits.variable(4)?).ok()?);
                bits.align();
                let len = usize::try_from(bits.fixed(32)?).ok()?.checked_mul(4)?;
                let block = part(block, bits.at / 8, len)?;
                bits.at += 8 * len;
                if kind == ABOUT_OTHERS {
                    inner.shapes = shapes_of_others(block, width)?;
                } else {
                    inner.blocks.push((kind, width, block));
                }
                continue;
            }
            DEFINE => {
                shapes.push(shape(&mut bits)?);
                continue;
            }
            PLAIN => unshaped(&mut bits)?,
            id => shaped(&mut bits, shapes.get(usize::try_from(id).ok()? - 4)?)?,
        };
        each(&record)?;
    }
}

fn shapes_of_others(block: &[u8], width: usize) -> Option<HashMap<u64, Vec<Vec<Field>>>> {
    const KIND: u64 = 1;
    let (mut bits, mut kind, mut found) = (Bits { bytes: block, at: 0 }, None, HashMap::<_, Vec<_>>::new());
    loop {
        match bits.fixed(width)? {
            0 => return Some(found),
            2 => found.entry(kind?).or_default().push(shape(&mut bits)?),
            3 => {
                if let [KIND, id, ..] = unshaped(&mut bits)?[..] {
                    kind = Some(id);
                }
            }
            _ => return None,
        }
    }
}

fn unshaped(bits: &mut Bits) -> Option<Vec<u64>> {
    let mut record = vec![bits.variable(6)?];
    for _ in 0..bits.variable(6)? {
        record.push(bits.variable(6)?);
    }
    Some(record)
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
        let source = "int most(); inline const int fixed = 4; inline int set = 5; inline int zero; inline int* address = &set; inline const int late = most();\n\
            const int own = 6; const void* all[] = {&fixed, &set, &late, &zero, &address, &own};\n\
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
                all(&bitcode[..cut]);
            }
            let found: Vec<_> = all(bitcode).unwrap().into_iter().filter_map(|s| Some((s.name, s.shared?))).collect();
            let find = |name: &str| found.iter().find(|(n, _)| n.ends_with(name.as_bytes())).map(|(_, p)| *p);
            assert_eq!(["fixed", "5inner"].map(find), [Some(Content::Fixed); 2], "{flags:?}");
            assert_eq!(["set", "address"].map(find), [Some(Content::Value); 2], "{flags:?}");
            assert_eq!(["late", "4slow", "zero"].map(find), [Some(Content::Zero); 3], "{flags:?}");
            assert_eq!(["own", "herev"].map(find), [None; 2], "{flags:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
