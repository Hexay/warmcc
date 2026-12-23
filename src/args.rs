//! Recognises the one command shape that is safe to accelerate: a single C++ file compiled to an object.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub struct Compile {
    pub compiler: PathBuf,
    pub source: PathBuf,
    pub depfile: Option<PathBuf>,
    pub phony_deps: bool,
    /// `-MD` rather than `-MMD`.
    pub system_deps: bool,
    /// Every argument that can affect parsing: no input, output, `-c` or dependency flags.
    pub shared: Vec<String>,
    /// The original arguments, untouched.
    pub original: Vec<OsString>,
}

const TAKES_VALUE: &[&str] = &[
    "-I",
    "-D",
    "-U",
    "-L",
    "-F",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-isysroot",
    "-iprefix",
    "-iwithprefix",
    "-iwithprefixbefore",
    "-iframework",
    "-target",
    "--sysroot",
    "-Xclang",
    "-Xpreprocessor",
    "-Xassembler",
    "-Xlinker",
    "-mllvm",
    "--param",
    "-stdlib++-isystem",
    "-cxx-isystem",
    "-resource-dir",
];

const REFUSED_PREFIXES: &[&str] = &[
    "@",
    "-include",
    "-imacros",
    "-x",
    "-E",
    "-S",
    "-arch",
    "-MJ",
    "-fmodule",
    "-fcxx-modules",
    "-fpch",
    "-emit-pch",
    "-fprebuilt-module",
    "--analyze",
    "--precompile",
    "-save-temps",
    "--save-temps",
    "--coverage",
    "-fprofile-arcs",
    "-ftest-coverage",
    "-fcoverage-mapping",
    "-fsyntax-only",
    "-fdebug-macro",
    "-gmodules",
    "-g3",
    "-ggdb3",
    "-ivfsoverlay",
    "-preamble",
    "-fcrash",
    "-ftime-trace",
    "-ftime-report",
    "-H",
    "--serialize-diagnostics",
    "-###",
];

const SOURCE_EXTENSIONS: &[&str] = &["cc", "cpp", "cxx", "c++", "C"];

/// `Err` carries the reason the command must run unmodified.
pub fn parse(argv: &[OsString]) -> Result<Compile, String> {
    let (compiler, original) = argv.split_first().ok_or("no compiler given")?;
    let mut out = Compile {
        compiler: compiler.into(),
        source: PathBuf::new(),
        depfile: None,
        phony_deps: false,
        system_deps: false,
        shared: Vec::new(),
        original: original.to_vec(),
    };
    let (mut compile_only, mut has_output, mut wants_deps) = (false, false, false);
    let mut sources = Vec::new();
    let mut it = original.iter().map(|a| a.to_str().ok_or("non-UTF-8 argument"));
    while let Some(arg) = it.next() {
        let arg = arg?;
        let mut value = || it.next().ok_or("missing argument value")?;
        match arg {
            "-c" => compile_only = true,
            "-o" => {
                value()?;
                has_output = true;
            }
            "-MF" => out.depfile = Some(value()?.into()),
            "-MT" | "-MQ" => drop(value()?),
            "-MD" | "-MMD" => {
                wants_deps = true;
                out.system_deps |= arg == "-MD";
            }
            "-MP" => out.phony_deps = true,
            "--" => {}
            _ if arg.starts_with("-M") || REFUSED_PREFIXES.iter().any(|p| arg.starts_with(p)) => {
                return Err(format!("flag {arg}"));
            }
            _ if TAKES_VALUE.contains(&arg) => {
                let v = value()?;
                if arg == "-Xclang" && (v.contains("pch") || v.contains("module") || v.contains("include")) {
                    return Err(format!("flag -Xclang {v}"));
                }
                out.shared.extend([arg.to_owned(), v.to_owned()]);
            }
            _ if arg.starts_with('-') && arg.len() > 1 => out.shared.push(arg.to_owned()),
            _ => sources.push(PathBuf::from(arg)),
        }
    }
    if !compile_only || !has_output {
        return Err("not a -c -o compile".into());
    }
    if wants_deps != out.depfile.is_some() {
        return Err("-MD and -MF not used together".into());
    }
    let [source] = <[PathBuf; 1]>::try_from(sources).map_err(|s| format!("{} inputs", s.len()))?;
    if !has_cpp_extension(&source) {
        return Err("not a C++ source".into());
    }
    out.source = source;
    Ok(out)
}

fn has_cpp_extension(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| SOURCE_EXTENSIONS.contains(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Compile, String> {
        parse(&s.split(' ').map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn splits_a_cmake_command() {
        let c = p("clang++ -DX=1 -I inc -g -std=c++20 -MD -MT a.o -MF a.d -o a.o -c /s/a.cc").unwrap();
        assert_eq!(c.shared, ["-DX=1", "-I", "inc", "-g", "-std=c++20"]);
        assert_eq!(c.source, Path::new("/s/a.cc"));
        assert_eq!(c.depfile.as_deref(), Some(Path::new("a.d")));
    }

    #[test]
    fn refuses_everything_else() {
        for s in [
            "clang++ a.o -o a",
            "clang++ -c a.cc b.cc -o x",
            "clang++ -c a.c -o a.o",
            "clang++ -E -c a.cc -o a.o",
            "clang++ -include x.h -c a.cc -o a.o",
            "clang++ @a.rsp -c a.cc -o a.o",
            "clang++ -MD -c a.cc -o a.o",
            "clang++ -Xclang -include-pch -Xclang p -c a.cc -o a.o",
            "clang++ -c a.cc",
            "clang++ -c a.cc -o",
        ] {
            assert!(p(s).is_err(), "{s}");
        }
    }
}
