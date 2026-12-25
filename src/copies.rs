//! Tells uses of a field in code from those in the copy functions that clang writes itself.
//!
//! Clang marks a field as referenced for both, but only warns by the first.

use std::collections::HashSet;

#[derive(Default)]
pub struct Copies {
    /// Depth of the compiler's own copy function that the lines are in.
    function: Option<usize>,
    /// Addresses of the fields that other code uses.
    used: HashSet<Vec<u8>>,
}

fn contains(line: &[u8], needle: &[u8]) -> bool {
    line.windows(needle.len()).any(|w| w == needle)
}

impl Copies {
    /// Takes each line of a dump. True where a copy function of the compiler has its body.
    pub fn read(&mut self, depth: usize, kind: &[u8], line: &[u8]) -> bool {
        self.function = self.function.filter(|at| depth > *at);
        match kind {
            b"CXXConstructorDecl" | b"CXXMethodDecl" if self.function.is_none() => {
                let own = line.split(|b| *b == b' ').any(|word| matches!(word, b"implicit" | b"default"));
                self.function = (own && line.contains(&b'&')).then_some(depth);
            }
            b"CompoundStmt" => return self.function.is_some_and(|at| depth == at + 1),
            b"MemberExpr" | b"DeclRefExpr"
                if self.function.is_none() && (kind == b"MemberExpr" || contains(line, b" Field 0x")) =>
            {
                let addresses = line.split(|b| *b == b' ').skip(2).filter(|w| w.starts_with(b"0x"));
                self.used.extend(addresses.map(<[u8]>::to_vec));
            }
            _ => {}
        }
        false
    }

    pub fn is_used(&self, address: &str) -> bool {
        self.used.contains(address.as_bytes())
    }
}
