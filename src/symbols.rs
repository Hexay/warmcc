//! The symbols that an object file has, or needs from elsewhere: little-endian ELF and 64-bit Mach-O.

/// `None` for any other format.
pub fn undefined(object: &[u8]) -> Option<Vec<&[u8]>> {
    names(object, true)
}

pub fn defined(object: &[u8]) -> Option<Vec<&[u8]>> {
    names(object, false)
}

fn names(object: &[u8], missing: bool) -> Option<Vec<&[u8]>> {
    match object.get(..6)? {
        [0x7f, b'E', b'L', b'F', 2, 1] => elf(object, &ELF64, missing),
        [0x7f, b'E', b'L', b'F', 1, 1] => elf(object, &ELF32, missing),
        [0xcf, 0xfa, 0xed, 0xfe, ..] => mach_o(object, missing),
        _ => None,
    }
}

/// Where the fields are that differ between the two kinds of ELF.
struct Elf {
    /// Size of an address or offset.
    word: usize,
    headers: usize,
    count: usize,
    header_size: usize,
    contents: usize,
    link: usize,
    symbol_size: usize,
    symbol_section: usize,
}

const ELF64: Elf = Elf {
    word: 8,
    headers: 0x28,
    count: 0x3c,
    header_size: 64,
    contents: 0x18,
    link: 0x28,
    symbol_size: 24,
    symbol_section: 6,
};
const ELF32: Elf = Elf {
    word: 4,
    headers: 0x20,
    count: 0x30,
    header_size: 40,
    contents: 0x10,
    link: 0x18,
    symbol_size: 16,
    symbol_section: 14,
};

pub fn number(bytes: &[u8], at: usize, size: usize) -> Option<usize> {
    let field = bytes.get(at..at.checked_add(size)?)?;
    Some(field.iter().rev().fold(0, |n, b| n << 8 | usize::from(*b)))
}

pub fn part(bytes: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    bytes.get(at..at.checked_add(len)?)
}

fn name(strings: &[u8], at: usize) -> Option<&[u8]> {
    strings.get(at..)?.split(|b| *b == 0).next().filter(|n| !n.is_empty())
}

fn elf<'a>(object: &'a [u8], kind: &Elf, missing: bool) -> Option<Vec<&'a [u8]>> {
    const SYMBOL_TABLE: usize = 2;
    let headers = number(object, kind.headers, kind.word)?;
    let header = |i: usize| part(object, headers.checked_add(i.checked_mul(kind.header_size)?)?, kind.header_size);
    let size = |header: &[u8]| number(header, kind.contents + kind.word, kind.word);
    let contents = |header: &[u8]| part(object, number(header, kind.contents, kind.word)?, size(header)?);
    // With too many sections for its field, the first header holds the number.
    let count = match number(object, kind.count, 2)? {
        0 => size(header(0)?)?,
        n => n,
    };
    let table = (0..count).map_while(header).find(|h| number(h, 4, 4) == Some(SYMBOL_TABLE))?;
    let strings = contents(header(number(table, kind.link, 4)?)?)?;
    let symbols = contents(table)?.chunks_exact(kind.symbol_size);
    let wanted = symbols.filter(|s| (number(s, kind.symbol_section, 2) == Some(0)) == missing);
    Some(wanted.filter_map(|s| name(strings, number(s, 0, 4)?)).collect())
}

fn mach_o(object: &[u8], missing: bool) -> Option<Vec<&[u8]>> {
    const SYMBOL: usize = 16;
    const SYMBOL_TABLE: usize = 2;
    const KIND: u8 = 0x0e;
    let mut at = 32;
    for _ in 0..number(object, 16, 4)? {
        if number(object, at, 4)? == SYMBOL_TABLE {
            let field = |i: usize| number(object, at + 8 + 4 * i, 4);
            let symbols = part(object, field(0)?, field(1)?.checked_mul(SYMBOL)?)?;
            let strings = part(object, field(2)?, field(3)?)?;
            // One with a value is a common variable.
            let is_missing = |s: &[u8; SYMBOL]| s[4] & KIND == 0 && s[8..] == [0; 8];
            let wanted = symbols.as_chunks::<SYMBOL>().0.iter().filter(|s| is_missing(s) == missing);
            return Some(wanted.filter_map(|s| name(strings, number(s, 0, 4)?)).collect());
        }
        at = at.checked_add(number(object, at + 4, 4)?)?;
    }
    // Clang writes no table if it would be empty.
    Some(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn compiled(name: &str, flags: &[&str]) -> Vec<String> {
        let dir = std::env::temp_dir().join(format!("warmcc-symbols-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.cc"), "extern \"C\" { void gone(); int here() { gone(); return 1; } }").unwrap();
        let run = Command::new("clang++").args(flags).args(["-c", "a.cc", "-o", "a.o"]).current_dir(&dir).status();
        assert!(run.unwrap().success());
        let object = std::fs::read(dir.join("a.o")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        for cut in 0..object.len() {
            undefined(&object[..cut]);
        }
        assert!(defined(&object).unwrap().iter().any(|n| n.ends_with(b"here")));
        undefined(&object).unwrap().into_iter().map(|n| String::from_utf8_lossy(n).into_owned()).collect()
    }

    #[test]
    fn finds_what_this_system_compiles() {
        assert_eq!(compiled("own", &[]), [if cfg!(target_os = "macos") { "_gone" } else { "gone" }]);
    }

    #[test]
    fn a_mac_object_may_have_no_symbols() {
        let object = [&[0xcf, 0xfa, 0xed, 0xfe], [0; 28].as_slice()].concat();
        assert_eq!(undefined(&object), Some(Vec::new()));
        assert_eq!(undefined(&object[..18]), None);
    }

    #[test]
    fn finds_them_for_other_systems() {
        for (target, name) in
            [("i386-linux-gnu", "gone"), ("aarch64-linux-gnu", "gone"), ("arm64-apple-macosx11", "_gone")]
        {
            assert_eq!(compiled(target, &["-target", target, "-fno-pic"]), [name], "{target}");
        }
    }
}
