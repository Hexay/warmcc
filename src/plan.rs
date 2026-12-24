//! The command clang's driver would really run. It shows what the command line does not: flags from configuration files
//! and wrappers, and which system headers and standard library were picked.

use crate::warm::hash;
use std::process::Command;

/// Arguments that write files or report on a compile. Unless they are on the command line, they were hidden from warmcc.
const HIDDEN: &[&str] = &[
    "-dependency-file",
    "-stats-file",
    "-opt-record-file",
    "-serialize-diagnostic-file",
    "-header-include-file",
    "-MP",
    "-include-pch",
    "-debug-info-macro",
    "-fmodules",
    "-Wunused-macros",
    "-Weverything",
];

pub struct Plan(Vec<String>);

impl Plan {
    /// Asks a compiler command that is complete except for `-###`.
    pub fn ask(clang: &mut Command) -> Option<Self> {
        let out = clang.arg("-###").env("LC_ALL", "C").output().ok()?;
        driver_command(&String::from_utf8_lossy(&out.stderr)).map(Self)
    }

    /// True if there is a flag that matters and is not among the `shown` ones.
    pub fn hides_flags(&self, shown: &[String]) -> bool {
        self.0.iter().any(|a| HIDDEN.contains(&a.as_str()) && !shown.contains(a))
    }

    pub fn id(&self) -> String {
        hash(&self.0.iter().map(String::as_bytes).collect::<Vec<_>>())
    }

    /// The same command for another input, if it ends in the expected one.
    pub fn with_input(mut self, expected: &str, input: &std::path::Path) -> Option<Command> {
        self.0.pop().filter(|last| last == expected)?;
        let (program, args) = self.0.split_first()?;
        let mut c = Command::new(program);
        c.args(args).arg(input);
        Some(c)
    }
}

/// The one compiler command in the output of `clang -###`.
fn driver_command(plan: &str) -> Option<Vec<String>> {
    let mut commands = plan.lines().filter(|l| l.contains("\"-cc1\""));
    let line = commands.next().filter(|_| commands.next().is_none())?;
    let (mut words, mut quoted, mut chars) = (Vec::new(), false, line.chars());
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                if quoted {
                    words.push(String::new());
                }
            }
            '\\' if quoted => words.last_mut()?.push(chars.next()?),
            c if quoted => words.last_mut()?.push(c),
            _ => {}
        }
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_recorded_macros() {
        let plan = Plan(vec!["-debug-info-macro".into()]);
        assert!(plan.hides_flags(&["-g3".into()]));
        assert!(!Plan(vec!["-debug-info-kind=constructor".into()]).hides_flags(&[]));
    }

    #[test]
    fn reads_the_drivers_command() {
        let plan = "clang version 21\n \"/b/clang\" \"-cc1\" \"-D\" \"A=\\\"x y\\\"\" \"\" \"my dir/a.cc\"\n";
        assert_eq!(driver_command(plan).unwrap(), ["/b/clang", "-cc1", "-D", "A=\"x y\"", "", "my dir/a.cc"]);
        assert!(driver_command(&format!("{plan}{plan}")).is_none());
    }
}
