//! Recognises the one command shape that is safe to accelerate: a single C++ file compiled to an object.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Compile {
    pub compiler: PathBuf,
    pub source: PathBuf,
    pub object: PathBuf,
    pub depfile: Option<PathBuf>,
    pub phony_deps: bool,
    /// `-MD` alone; `-MMD` wins if both are given.
    pub system_deps: bool,
    /// Every argument that can affect parsing: no input, output, `-c`, `-include` or dependency flags.
    pub shared: Vec<String>,
    /// Headers named by `-include`, which come before the source's own.
    pub forced_includes: Vec<String>,
    /// The original arguments without `-include`, for a compile whose PCH already holds those headers.
    pub without_forced: Vec<OsString>,
}

/// Reasons that say the command is not a C++ compile at all.
pub const NOT_A_COMPILE: &str = "not a compile";
pub const NOT_CPP: &str = "not C++";

const TAKES_VALUE: &str = "-I -D -U -F -isystem -iquote -idirafter -isysroot -iframework -target --sysroot -Xclang \
    -stdlib++-isystem -cxx-isystem -resource-dir -arch";

/// These only matter after parsing, so the preamble does not depend on them.
const LATER_VALUE: &str = "-L -l -mllvm -Xassembler -Xlinker";
const LATER_PREFIXES: &str = "-Wl, -Wa, -L -l";

/// Anything not listed runs unmodified: a flag nobody thought of may write files or change what headers mean.
const KNOWN: &str = "-pthread -pedantic -pedantic-errors -ansi -w -pipe -nostdinc -nostdinc++ -nostdlibinc -pie -no-pie \
    -static -shared -rdynamic -Qunused-arguments -canonical-prefixes -no-canonical-prefixes";
const KNOWN_PREFIXES: &str = "-D -U -I -F -isystem -iquote -idirafter -O -W -g -f -m -std= -stdlib= --std= --target= \
    --sysroot= --gcc-toolchain= --gcc-install-dir= --gcc-triple= --rtlib= -rtlib= \
    --unwindlib= -unwindlib= -resource-dir=";
const REFUSED_PREFIXES: &str = "-Wp, -Wmax-tokens -Winclude-next-absolute-path -fmodule \
    -fcxx-modules -fpch -fprebuilt-module -fprofile-arcs -ftest-coverage -fcoverage-mapping -fsyntax-only -fdebug-macro \
    -fcrash -ftime- -fsave- -foptimization-record -fstack-usage -fplugin -fpass-plugin -fproc-stat-report -fdump \
    -fdiagnostics-format -fdiagnostics-absolute-paths -fno-integrated-as -fembed-bitcode -fopenacc -fdiagnostics-show-hotness -frecord- -fworking-directory -fdebug-compilation-dir \
    -ffile-compilation-dir -fapinotes -ffp-eval-method -fexperimental-new-constant -fno-show-source-location -fno-diagnostics-show-option -gen-reproducer -gmodules -grecord";

/// Followed by a directory that clang searches for headers.
const DIRECTORY_FLAGS: &str = "-isystem -iquote -idirafter -iframework -cxx-isystem -stdlib++-isystem -I -F";

/// These warn about macros that the source file itself defines, which a precompiled header forgets.
const WARNS_ABOUT_MACROS: &str = "-Wunused-macros -Weverything";

const SOURCE_EXTENSIONS: &[&str] = &["cc", "cpp", "cxx", "c++", "cp", "C", "CPP"];

impl Compile {
    pub fn warns_about_macros(&self) -> bool {
        self.shared.iter().any(|a| one_of(WARNS_ABOUT_MACROS, a))
    }
}

/// `Err` carries the reason the command must run unmodified.
pub fn parse(argv: &[OsString]) -> Result<Compile, String> {
    let (compiler, args) = argv.split_first().ok_or(NOT_A_COMPILE)?;
    if !args.iter().any(|a| a == "-c") {
        return Err(NOT_A_COMPILE.into());
    }
    let mut out = Compile { compiler: compiler.into(), ..Default::default() };
    let (mut wants_deps, mut user_deps, mut is_cpp, mut archs) = (false, false, false, 0);
    let (mut output, mut sources, mut refused) = (None, Vec::new(), None);
    let mut it = args.iter().map(|a| a.to_str().ok_or("non-UTF-8 argument"));
    while let Some(arg) = it.next() {
        let arg = arg?;
        let mut value = || it.next().ok_or("missing argument value")?;
        if arg == "-include" {
            out.forced_includes.push(value()?.to_owned());
            continue;
        }
        out.without_forced.push(arg.into());
        let mut value = || value().inspect(|v| out.without_forced.push(v.into()));
        match arg {
            "-c" | "--" => {}
            "-o" => output = Some(PathBuf::from(value()?)),
            "-MF" => out.depfile = Some(value()?.into()),
            "-MT" | "-MQ" => drop(value()?),
            "-MD" | "-MMD" => {
                wants_deps = true;
                user_deps |= arg == "-MMD";
            }
            "-MP" => out.phony_deps = true,
            "-x" => match value()? {
                "c++" => is_cpp = true,
                _ => return Err(NOT_CPP.into()),
            },
            _ if is_empty_module_map(arg) => {}
            _ if one_of(LATER_VALUE, arg) => drop(value()?),
            _ if starts(LATER_PREFIXES, arg) => {}
            _ if one_of(TAKES_VALUE, arg) => {
                let v = value()?;
                // `-Xclang -mllvm -Xclang x` is a longer way to write `-mllvm x`.
                let for_llvm = v == "-mllvm" || out.shared.ends_with(&["-Xclang".to_owned(), "-mllvm".to_owned()]);
                if arg == "-Xclang"
                    && !for_llvm
                    && (!v.starts_with("-f") || starts(REFUSED_PREFIXES, v) || v.contains("dump"))
                {
                    refused = refused.or(Some(format!("flag -Xclang {v}")));
                }
                archs += usize::from(arg == "-arch");
                out.shared.extend([arg.to_owned(), v.to_owned()]);
            }
            _ if arg.starts_with("-o") => output = Some(PathBuf::from(&arg[2..])),
            _ if arg.starts_with(['-', '@']) && arg.len() > 1 => {
                if !is_known(arg) {
                    refused = refused.or(Some(format!("flag {}", arg.split(['=', '/']).next().unwrap_or(arg))));
                }
                out.shared.push(arg.to_owned());
            }
            _ => sources.push(PathBuf::from(arg)),
        }
    }
    let wrappers = "ccache sccache distcc icecc";
    if let Some(name) = out.compiler.file_name().and_then(|n| n.to_str()).filter(|n| one_of(wrappers, n)) {
        return Err(format!("runs through {name}"));
    }
    let [source] = <[PathBuf; 1]>::try_from(sources).map_err(|s| format!("{} inputs", s.len()))?;
    if !is_cpp && !has_cpp_extension(&source) {
        return Err(NOT_CPP.into());
    }
    if archs > 1 {
        refused = Some("several -arch flags".into());
    }
    if let Some(why) = refused {
        return Err(why);
    }
    out.system_deps = !user_deps;
    // Clang's own defaults.
    out.object = output.or_else(|| Some(Path::new(source.file_name()?).with_extension("o"))).ok_or("no output name")?;
    if !wants_deps {
        out.depfile = None;
    } else if out.depfile.is_none() {
        out.depfile = Some(out.object.with_extension("d"));
    }
    out.source = source;
    Ok(out)
}

/// The values of one kind of flag, whether joined to it or not.
fn values<'a>(flags: &'a [String], names: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut it = flags.iter();
    while let Some(flag) = it.next() {
        if one_of(names, flag) {
            out.extend(it.next().map(String::as_str));
        } else if flag == "-Xclang" {
            it.next();
        } else {
            out.extend(names.split_whitespace().find_map(|n| flag.strip_prefix(n)));
        }
    }
    out
}

pub fn directories(flags: &[String]) -> Vec<&str> {
    values(flags, DIRECTORY_FLAGS)
}

/// What `-D` flags define, as a header would write it.
pub fn defined_macros(flags: &[String]) -> String {
    let define = |v: &str| format!("#define {}\n", v.replacen('=', " ", 1));
    values(flags, "-D").into_iter().map(define).collect()
}

fn is_known(flag: &str) -> bool {
    (one_of(KNOWN, flag) || starts(KNOWN_PREFIXES, flag)) && !starts(REFUSED_PREFIXES, flag)
}

/// True if a compiler configuration file holds only flags that are safe on the command line too.
pub fn is_plain_config(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let mut words = text.lines().filter(|l| !l.trim_start().starts_with('#')).flat_map(str::split_whitespace);
    let safe_flag = |w| {
        (is_known(w) && !one_of(WARNS_ABOUT_MACROS, w) && !warns_about_fields([w.to_owned()].iter()))
            || one_of(TAKES_VALUE, w)
            || starts(LATER_PREFIXES, w)
    };
    // Checks elsewhere look for these on the command line only.
    let checked =
        ["-fsanitize", "-fprofile-list", "-fxray", "-flto", "-fmacro-prefix", "-ffile-prefix", "-fmessage-length"];
    !text.contains(['"', '\'', '\\', '@'])
        && !checked.iter().any(|f| text.contains(f))
        && words.all(|w| w != "-Xclang" && (!w.starts_with('-') || safe_flag(w)))
}

/// Flags that turn on `-Wunused-private-field`; see `fields`.
const WARNS_ABOUT_FIELDS: &str = "-Wunused-private-field -Wunused -Wmost -Wall -Weverything";

/// Whether the last flag to say so turns the warning about unused private fields on.
pub fn warns_about_fields<'a>(flags: impl Iterator<Item = &'a String>) -> bool {
    let says = |f: &String| {
        let f = f.replacen("-Werror=", "-W", 1);
        let off = f.strip_prefix("-Wno-").map(|name| format!("-W{name}"));
        let named = |f: &str| WARNS_ABOUT_FIELDS.split(' ').any(|e| e == f);
        off.map_or(named(&f).then_some(true), |f| named(&f).then_some(false))
    };
    flags.filter_map(says).last().unwrap_or(false)
}

/// True for a header line that turns the warning on by itself.
pub fn turns_on_field_warnings(line: &str) -> bool {
    let turns_on = line.contains("diagnostic warning") || line.contains("diagnostic error");
    turns_on && WARNS_ABOUT_FIELDS.split(' ').any(|e| line.contains(&format!("\"{e}")))
}

fn one_of(list: &str, arg: &str) -> bool {
    list.split_whitespace().any(|x| x == arg)
}

fn starts(list: &str, arg: &str) -> bool {
    list.split_whitespace().any(|x| arg.starts_with(x))
}

/// CMake passes `@<object>.modmap` to every C++20 compile; it is empty unless the file uses modules.
fn is_empty_module_map(arg: &str) -> bool {
    let path = arg.strip_prefix('@').filter(|p| p.ends_with(".modmap"));
    path.and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|text| text.trim().is_empty())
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
    fn names_the_depfile_as_clang_does() {
        let depfile = |s: &str| p(s).unwrap().depfile;
        assert_eq!(depfile("clang++ -MMD -MP -c src/a.cc -o out/a.o"), Some("out/a.d".into()));
        assert_eq!(depfile("clang++ -MMD -c src/a.cc"), Some("a.d".into()));
        assert_eq!(depfile("clang++ -MMD -c src/a.cc -oout/a.o"), Some("out/a.d".into()));
        assert_eq!(depfile("clang++ -MF x.d -c src/a.cc"), None);
    }

    #[test]
    fn separates_forced_includes() {
        let c = p("clang++ -include config.h -Wall -x c++ -c a.inc -o a.o").unwrap();
        assert_eq!((c.forced_includes, c.shared), (vec!["config.h".to_owned()], vec!["-Wall".to_owned()]));
        assert_eq!(c.without_forced, ["-Wall", "-x", "c++", "-c", "a.inc", "-o", "a.o"].map(OsString::from));
    }

    #[test]
    fn refuses_everything_else() {
        for (s, why) in [
            ("clang++ a.o -o a", NOT_A_COMPILE),
            ("clang++ -c a.c -o a.o", NOT_CPP),
            ("clang++ -x c -c a.cc -o a.o", NOT_CPP),
            ("clang++ -c a.cc b.cc", "2 inputs"),
            ("/usr/bin/sccache clang++ -c a.cc -o a.o", "runs through sccache"),
            ("clang++ -E -c a.cc -o a.o", "flag -E"),
            ("clang++ -imacros x.h -c a.cc -o a.o", "2 inputs"),
            ("clang++ @a.rsp -c a.cc -o a.o", "flag @a.rsp"),
            ("clang++ @missing.modmap -c a.cc -o a.o", "flag @missing.modmap"),
            ("clang++ -arch arm64 -arch x86_64 -c a.cc -o a.o", "several -arch flags"),
            ("clang++ -Xclang -include-pch -Xclang p -c a.cc -o a.o", "flag -Xclang -include-pch"),
            ("clang++ -Xclang -fdump-record-layouts -c a.cc", "flag -Xclang -fdump-record-layouts"),
            ("clang++ -Xclang -mllvm -Xclang -x=1 -Xclang -y -c a.cc", "flag -Xclang -y"),
            ("clang++ --config=x.cfg -c a.cc", "flag --config"),
            ("clang++ -working-directory=x -c a.cc", "flag -working-directory"),
            ("clang++ -gen-reproducer=always -c a.cc", "flag -gen-reproducer"),
            ("clang++ -save-stats -c a.cc", "flag -save-stats"),
            ("clang++ --write-dependencies -c a.cc", "flag --write-dependencies"),
            ("clang++ -c a.cc -o", "missing argument value"),
        ] {
            assert_eq!(p(s).err().as_deref(), Some(why), "{s}");
        }
    }

    #[test]
    fn follows_the_last_warning_flag() {
        let on = |s: &str| warns_about_fields(s.split(' ').map(str::to_owned).collect::<Vec<_>>().iter());
        assert!(on("-Wno-unused -Wall") && on("-Werror=unused-private-field") && !on("-Wextra"));
        assert!(!on("-Wall -Wno-unused-private-field"));
    }
}
