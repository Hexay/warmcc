//! The symbols that an object file needs from elsewhere: 64-bit ELF and Mach-O, little-endian.

/// Empty for any other format.
pub fn undefined(object: &[u8]) -> Vec<&[u8]> {
    let found = match object.get(..4) {
        Some(b"\x7fELF") if object.get(4..6) == Some(&[2, 1]) => elf(object),
        Some(b"\xcf\xfa\xed\xfe") => mach_o(object),
        _ => None,
    };
    found.unwrap_or_default()
}

fn number(bytes: &[u8], at: usize, size: usize) -> Option<usize> {
    let field = bytes.get(at..at.checked_add(size)?)?;
    Some(field.iter().rev().fold(0, |n, b| n << 8 | usize::from(*b)))
}

fn part(bytes: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    bytes.get(at..at.checked_add(len)?)
}

fn name(strings: &[u8], at: usize) -> Option<&[u8]> {
    strings.get(at..)?.split(|b| *b == 0).next().filter(|n| !n.is_empty())
}

fn elf(object: &[u8]) -> Option<Vec<&[u8]>> {
    const HEADER: usize = 64;
    const SYMBOL: usize = 24;
    const SYMBOL_TABLE: usize = 2;
    let headers = number(object, 0x28, 8)?;
    let header = |i: usize| part(object, headers.checked_add(i.checked_mul(HEADER)?)?, HEADER);
    let contents = |header: &[u8]| part(object, number(header, 0x18, 8)?, number(header, 0x20, 8)?);
    // With too many sections for its field, the first header holds the number.
    let count = match number(object, 0x3c, 2)? {
        0 => number(header(0)?, 0x20, 8)?,
        n => n,
    };
    let table = (0..count).map_while(header).find(|h| number(h, 4, 4) == Some(SYMBOL_TABLE))?;
    let strings = contents(header(number(table, 0x28, 4)?)?)?;
    let missing = contents(table)?.as_chunks::<SYMBOL>().0.iter().filter(|s| s[6..8] == [0, 0]);
    Some(missing.filter_map(|s| name(strings, number(s, 0, 4)?)).collect())
}

fn mach_o(object: &[u8]) -> Option<Vec<&[u8]>> {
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
            let missing = symbols.as_chunks::<SYMBOL>().0.iter().filter(|s| s[4] & KIND == 0 && s[8..] == [0; 8]);
            return Some(missing.filter_map(|s| name(strings, number(s, 0, 4)?)).collect());
        }
        at = at.checked_add(number(object, at + 4, 4)?)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_this_system_compiles() {
        let dir = std::env::temp_dir().join(format!("warmcc-symbols-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.cc"), "extern \"C\" { void gone(); int here() { gone(); return 1; } }").unwrap();
        let run = std::process::Command::new("clang++").args(["-c", "a.cc", "-o", "a.o"]).current_dir(&dir).status();
        assert!(run.unwrap().success());
        let object = std::fs::read(dir.join("a.o")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        let names: Vec<_> = undefined(&object).into_iter().map(|n| String::from_utf8_lossy(n).into_owned()).collect();
        assert_eq!(names, [if cfg!(target_os = "macos") { "_gone" } else { "gone" }]);
        for cut in 0..object.len() {
            undefined(&object[..cut]);
        }
    }
}
