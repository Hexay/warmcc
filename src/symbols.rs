//! The symbols that an object file has, or needs from elsewhere: little-endian ELF and 64-bit Mach-O.

pub const MACH_O: [u8; 4] = [0xcf, 0xfa, 0xed, 0xfe];

/// What an object holds for a variable.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Content {
    Fixed,
    Value,
    Zero,
}

pub struct Symbol<'a> {
    pub name: &'a [u8],
    pub is_undefined: bool,
    /// For a variable that other objects may define too.
    pub shared: Option<Content>,
    /// A variable that no other object sees, and that starts as zero.
    pub is_own_zero: bool,
}

/// `None` for any other format.
pub fn all(object: &[u8]) -> Option<Vec<Symbol<'_>>> {
    match object.get(..6)? {
        [0x7f, b'E', b'L', b'F', 2, 1] => elf(object, &ELF64),
        [0x7f, b'E', b'L', b'F', 1, 1] => elf(object, &ELF32),
        [a, b, c, d, ..] if [*a, *b, *c, *d] == MACH_O => mach_o(object),
        _ => None,
    }
}

pub fn undefined(object: &[u8]) -> Option<Vec<&[u8]>> {
    Some(all(object)?.into_iter().filter(|s| s.is_undefined).map(|s| s.name).collect())
}

pub fn defined(object: &[u8]) -> Option<Vec<&[u8]>> {
    Some(all(object)?.into_iter().filter(|s| !s.is_undefined).map(|s| s.name).collect())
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
    symbol_kind: usize,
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
    symbol_kind: 4,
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
    symbol_kind: 12,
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

fn elf<'a>(object: &'a [u8], kind: &Elf) -> Option<Vec<Symbol<'a>>> {
    const SYMBOL_TABLE: usize = 2;
    const LARGE_NUMBERS: usize = 18;
    const ELSEWHERE: usize = 0xffff;
    let headers = number(object, kind.headers, kind.word)?;
    let header = |i: usize| part(object, headers.checked_add(i.checked_mul(kind.header_size)?)?, kind.header_size);
    let size = |header: &[u8]| number(header, kind.contents + kind.word, kind.word);
    let contents = |header: &[u8]| part(object, number(header, kind.contents, kind.word)?, size(header)?);
    // With too many sections for its field, the first header holds the number.
    let count = match number(object, kind.count, 2)? {
        0 => size(header(0)?)?,
        n => n,
    };
    let section_names = match number(object, kind.count + 2, 2)? {
        ELSEWHERE => number(header(0)?, kind.link, 4)?,
        n => n,
    };
    let section_names = contents(header(section_names)?)?;
    let of_type = |wanted: usize| (0..count).map_while(header).find(|h| number(h, 4, 4) == Some(wanted));
    let table = of_type(SYMBOL_TABLE)?;
    let large = of_type(LARGE_NUMBERS).and_then(contents);
    let strings = contents(header(number(table, kind.link, 4)?)?)?;
    let content = |section: usize| elf_content(header(section)?, section_names, kind);
    let read = |(i, s): (usize, &[u8])| {
        const WEAK: u8 = 2;
        const UNIQUE: u8 = 10;
        const VARIABLES: [u8; 2] = [1, 6];
        let section = match number(s, kind.symbol_section, 2)? {
            ELSEWHERE => number(large?, 4 * i, 4)?,
            n => n,
        };
        let is_shared = section != 0 && [WEAK, UNIQUE].contains(&(s[kind.symbol_kind] >> 4));
        let shared = if is_shared { content(section) } else { None };
        let is_own_zero = VARIABLES.contains(&s[kind.symbol_kind]) && content(section) == Some(Content::Zero);
        Some(Symbol { name: name(strings, number(s, 0, 4)?)?, is_undefined: section == 0, shared, is_own_zero })
    };
    Some(contents(table)?.chunks_exact(kind.symbol_size).enumerate().filter_map(read).collect())
}

fn elf_content(header: &[u8], names: &[u8], kind: &Elf) -> Option<Content> {
    const NO_CONTENTS: usize = 8;
    let flags = number(header, 8, kind.word)?;
    let (is_writable, is_code) = (flags & 1 != 0, flags & 4 != 0);
    if is_code {
        return None;
    }
    if number(header, 4, 4)? == NO_CONTENTS {
        return Some(Content::Zero);
    }
    // Written once, when the program is loaded.
    let is_fixed = name(names, number(header, 0, 4)?).is_some_and(|n| n.starts_with(b".data.rel.ro"));
    Some(if is_writable && !is_fixed { Content::Value } else { Content::Fixed })
}

fn mach_o(object: &[u8]) -> Option<Vec<Symbol<'_>>> {
    const SYMBOL: usize = 16;
    const SYMBOL_TABLE: usize = 2;
    const SEGMENT: usize = 0x19;
    const SECTION: usize = 80;
    const KIND: u8 = 0x0e;
    const WEAK: u8 = 0x80;
    const VISIBLE: u8 = 0x01;
    let (mut at, mut sections) = (32, Vec::new());
    for _ in 0..number(object, 16, 4)? {
        let command = number(object, at, 4)?;
        if command == SEGMENT {
            let headers = part(object, at + 72, number(object, at + 64, 4)?.checked_mul(SECTION)?)?;
            for header in headers.as_chunks::<SECTION>().0 {
                sections.push(Section::read(object, header)?);
            }
        }
        if command == SYMBOL_TABLE {
            let field = |i: usize| number(object, at + 8 + 4 * i, 4);
            let symbols = part(object, field(0)?, field(1)?.checked_mul(SYMBOL)?)?.as_chunks::<SYMBOL>().0;
            let strings = part(object, field(2)?, field(3)?)?;
            let address = |s: &[u8]| number(s, 8, 8);
            let mut starts: Vec<_> = symbols.iter().filter(|s| s[5] != 0).filter_map(|s| address(s)).collect();
            starts.sort_unstable();
            let read = |s: &[u8; SYMBOL]| {
                // One with a value is a common variable.
                let is_undefined = s[4] & KIND == 0 && s[8..] == [0; 8];
                let content = || {
                    let from = address(s)?;
                    let to = starts.get(starts.partition_point(|start| *start <= from)).copied();
                    sections.get(usize::from(s[5]).checked_sub(1)?)?.content(from, to.unwrap_or(usize::MAX))
                };
                let shared = if !is_undefined && s[6] & WEAK != 0 { content() } else { None };
                let is_own_zero = !is_undefined && s[4] & VISIBLE == 0 && content() == Some(Content::Zero);
                Some(Symbol { name: name(strings, number(s, 0, 4)?)?, is_undefined, shared, is_own_zero })
            };
            return Some(symbols.iter().filter_map(read).collect());
        }
        at = at.checked_add(number(object, at + 4, 4)?)?;
    }
    // Clang writes no table if it would be empty.
    Some(Vec::new())
}

/// Of a Mach-O file.
struct Section<'a> {
    /// `None` for code.
    kind: Option<Content>,
    address: usize,
    bytes: &'a [u8],
    /// Where the linker puts addresses.
    patched: Vec<usize>,
}

impl<'a> Section<'a> {
    fn read(object: &'a [u8], header: &[u8; 80]) -> Option<Self> {
        const IS_CODE: u8 = 0x80;
        /// Ordinary, large and thread-local ones.
        const ZEROES: [u8; 3] = [0x01, 0x0c, 0x12];
        let is_fixed = header[16..].starts_with(b"__TEXT\0") || header.starts_with(b"__const\0");
        let kind = match header {
            _ if header[67] & IS_CODE != 0 => None,
            _ if ZEROES.contains(&header[64]) => Some(Content::Zero),
            _ => Some(if is_fixed { Content::Fixed } else { Content::Value }),
        };
        let (mut bytes, mut patched) = (&object[..0], Vec::new());
        if kind == Some(Content::Value) {
            bytes = part(object, number(header, 48, 4)?, number(header, 40, 8)?)?;
            let all = part(object, number(header, 56, 4)?, number(header, 60, 4)?.checked_mul(8)?)?;
            patched = all.as_chunks::<8>().0.iter().filter_map(|r| number(r, 0, 4)).collect();
            patched.sort_unstable();
        }
        Some(Self { kind, address: number(header, 32, 8)?, bytes, patched })
    }

    /// Of the variable between two addresses. Clang keeps shared ones that are zero with the others.
    fn content(&self, from: usize, to: usize) -> Option<Content> {
        if self.kind != Some(Content::Value) {
            return self.kind;
        }
        let from = from.checked_sub(self.address)?;
        let to = to.saturating_sub(self.address).min(self.bytes.len());
        let is_patched = self.patched.get(self.patched.partition_point(|p| *p < from)).is_some_and(|p| *p < to);
        let is_zero = !is_patched && self.bytes.get(from..to)?.iter().all(|b| *b == 0);
        Some(if is_zero { Content::Zero } else { Content::Value })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn object_of(name: &str, flags: &[&str], source: &str) -> Vec<u8> {
        let dir = std::env::temp_dir().join(format!("warmcc-symbols-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.cc"), source).unwrap();
        let run = Command::new("clang++").args(flags).args(["-c", "a.cc", "-o", "a.o"]).current_dir(&dir).status();
        assert!(run.unwrap().success());
        let object = std::fs::read(dir.join("a.o")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        for cut in 0..object.len() {
            all(&object[..cut]);
        }
        object
    }

    fn compiled(name: &str, flags: &[&str]) -> Vec<String> {
        let source = "extern \"C\" { void gone(); int here() { gone(); return 1; } }";
        let object = object_of(name, flags, source);
        assert!(defined(&object).unwrap().iter().any(|n| n.ends_with(b"here")));
        undefined(&object).unwrap().into_iter().map(|n| String::from_utf8_lossy(n).into_owned()).collect()
    }

    #[test]
    fn finds_what_this_system_compiles() {
        assert_eq!(compiled("own", &[]), [if cfg!(target_os = "macos") { "_gone" } else { "gone" }]);
    }

    #[test]
    fn finds_where_variables_are() {
        let source = "inline const int fixed = 4; inline int set = 5; inline int zero; inline int* address = &zero; inline const char* const name = \"a\";\n\
            int most(); inline const int late = most(); const int own = 6; int here() { return set; }\n\
            const void* all[] = {&fixed, &set, &zero, &address, &name, &late, &own};";
        for target in ["x86_64-linux-gnu", "i386-linux-gnu", "arm64-apple-macosx11"] {
            for flags in [["-O0", "-fPIC"], ["-O2", "-fdata-sections"]] {
                let object = object_of("places", &[&["-target", target, "-std=c++17"], &flags[..]].concat(), source);
                let found: Vec<_> =
                    all(&object).unwrap().into_iter().filter_map(|s| Some((s.name, s.shared?))).collect();
                let find = |name: &str| found.iter().find(|(n, _)| n.ends_with(name.as_bytes())).map(|(_, p)| *p);
                assert_eq!(["fixed", "name"].map(find), [Some(Content::Fixed); 2], "{target}");
                assert_eq!(["set", "address"].map(find), [Some(Content::Value); 2], "{target}");
                assert_eq!(["zero", "late"].map(find), [Some(Content::Zero); 2], "{target}");
                assert_eq!(["own", "herev"].map(find), [None; 2], "{target}");
            }
        }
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
