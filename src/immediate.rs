//! Functions that became `consteval` without saying so.
//!
//! A template or lambda that calls a `consteval` function with its own parameter becomes `consteval` itself. Clang before
//! version 24 forgets that in a precompiled header. It then calls such a function at run time, although no object file
//! has it, or accepts a value that it should have checked. So headers that contain one are not reused.

use crate::check::{contains, if_ok};
use crate::declarations::words;
use crate::warm::Job;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::process::Stdio;

/// Whether a line of clang's dump declares one. Those that are written `consteval` are not marked `immediate`.
fn is_immediate(line: &[u8]) -> bool {
    const MARK: &[u8] = b" immediate ";
    let start = line.split(|b| *b == b'\'').next().unwrap_or_default();
    // A name follows, or this is one.
    let mark = start.windows(MARK.len()).position(|w| w == MARK);
    contains(line, "Decl 0x") && mark.is_some_and(|at| at + MARK.len() < start.len())
}

fn any_immediate(dump: impl Read) -> io::Result<bool> {
    let mut dump = BufReader::with_capacity(1 << 18, dump);
    let (mut line, mut found) = (Vec::new(), false);
    // Clang must be able to write all of it.
    while dump.read_until(b'\n', &mut line)? > 0 {
        found = found || is_immediate(&line);
        line.clear();
    }
    Ok(found)
}

/// Whether the clang with these built-in macros stores it. Apple counts its versions differently.
fn remembers(macros: &str) -> bool {
    let major = macros.lines().find_map(|l| l.strip_prefix("#define __clang_major__ ")?.trim().parse::<u32>().ok());
    major.is_some_and(|m| m >= 24) && !macros.contains("__apple_build_version__")
}

impl Job {
    /// False if clang would forget that a function in the headers is `consteval`.
    pub fn consteval_is_kept(&self, dir: &Path, preamble: &[u8], preprocessed: &str) -> io::Result<bool> {
        if !words(preprocessed).any(|w| w == "consteval") {
            return Ok(true);
        }
        let probe = dir.join("probe.cc");
        fs::write(&probe, preamble)?;
        let mut c = self.clang();
        c.args(self.forced_includes()).args(["-w", "-fno-color-diagnostics", "-fsyntax-only", "-Xclang", "-ast-dump"]);
        c.args(["-x", "c++"]).args(self.in_place_of_source(&probe));
        let mut clang = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let found = any_immediate(clang.stdout.take().ok_or_else(|| io::Error::other("no output"))?)?;
        if if_ok(clang.wait_with_output()?)?.is_none() {
            return Ok(false);
        }
        if !found {
            return Ok(true);
        }
        let macros = self.clang().args(["-w", "-dM", "-E", "-x", "c++", "/dev/null"]).output()?;
        Ok(remembers(&String::from_utf8_lossy(&macros.stdout)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_marked_functions() {
        let own =
            b"| `-FunctionDecl 0x64 <col:20, col:66> col:34 used constexpr immediate width 'int (int)' implicit-inline";
        let lambda = b"|-CXXMethodDecl 0x64 <col:39> col:31 constexpr immediate operator() 'int (int) const' inline";
        assert!(is_immediate(own) && is_immediate(lambda));
        for other in [
            "|-FunctionDecl 0x64 <col:1> col:2 consteval percent 'int (int)'",
            "|-StringLiteral 0x64 <col:1> 'const char[13]' lvalue \"a immediate b\"",
            "|-VarDecl 0x64 <col:1> col:5 immediate 'int'",
        ] {
            assert!(!is_immediate(other.as_bytes()), "{other}");
        }
    }

    #[test]
    fn knows_which_clang_remembers() {
        assert!(remembers("#define __clang_major__ 24\n") && !remembers("#define __clang_major__ 23\n"));
        assert!(!remembers("#define __apple_build_version__ 2100\n#define __clang_major__ 26\n") && !remembers(""));
    }
}
