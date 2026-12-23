//! `warmcc clang++ <args>`: runs the compile, skipping header parsing when it safely can. See docs/design.md.

mod args;
mod cache;
mod deps;
mod preamble;
mod search;
mod warm;

use cache::Cache;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;
use warm::Job;

const BUILD_ONLY: &str = "WARMCC_INTERNAL_BUILD";

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    if argv.is_empty() {
        eprintln!("usage: warmcc clang++ <compile arguments>\n\nCMake: -DCMAKE_CXX_COMPILER_LAUNCHER=warmcc");
        return ExitCode::from(2);
    }
    let started = Instant::now();
    if std::env::var_os(BUILD_ONLY).is_some() {
        let built = prepare(&argv).and_then(|(cache, job)| {
            let _slot = cache.build_slot().ok_or("busy")?;
            job.build(&cache).map_err(|e| e.to_string())
        });
        log(&argv, "build", &built.unwrap_or_else(|e| e), started);
        return ExitCode::SUCCESS;
    }
    match try_warm(&argv) {
        Ok(()) => {
            log(&argv, "warm", "", started);
            ExitCode::SUCCESS
        }
        Err(reason) => {
            log(&argv, "plain", &reason, started);
            let error = Command::new(&argv[0]).args(&argv[1..]).exec();
            eprintln!("warmcc: cannot run {:?}: {error}", argv[0]);
            ExitCode::from(127)
        }
    }
}

fn prepare(argv: &[OsString]) -> Result<(Cache, Job), String> {
    if std::env::var_os("WARMCC_DISABLE").is_some() {
        return Err("disabled".into());
    }
    let compile = args::parse(argv)?;
    let compiler = warm::find_compiler(&compile.compiler).ok_or("compiler not found")?;
    let id = format!("{compiler:?} {}", deps::stamp(&compiler).ok_or("compiler not readable")?);
    let cache = Cache::open().map_err(|e| e.to_string())?;
    let is_clang = cache.is_clang(&warm::hash(&[id.as_bytes()]), || {
        let out = Command::new(&compiler).arg("--version").output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).contains("clang version"))
    });
    if !is_clang {
        return Err("not clang".into());
    }
    Ok((cache, Job::new(compile, &id)?))
}

fn try_warm(argv: &[OsString]) -> Result<(), String> {
    let (cache, job) = prepare(argv)?;
    let edited = cache.source_was_edited(&job.file_key, &warm::hash(&[&job.source]));
    let entry = cache.load(&job.key);
    let header_changed = entry.as_ref().is_some_and(|e| !e.is_fresh());
    let Some(entry) = entry.filter(|_| !header_changed) else {
        // Someone is working on this file: its text changed, or it was warm until a header did.
        let warming = edited || (header_changed && cache.used_recently(&job.key));
        if warming {
            build_in_background(argv);
        }
        return Err(if warming { "cold, warming" } else { "cold" }.into());
    };
    let Some(dir) = &entry.dir else { return Err("headers refused".into()) };
    cache.touch(&job.key);
    match job.compile_warm(&cache, &entry, dir) {
        Ok(true) => Ok(()),
        Ok(false) => Err("warm compile failed, retrying".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Detached with no inherited pipes, so the build tool does not wait for it.
fn build_in_background(argv: &[OsString]) {
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = Command::new("nice")
        .arg(exe)
        .args(argv)
        .env(BUILD_ONLY, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}

/// One line per decision, appended to `$WARMCC_LOG` if set.
fn log(argv: &[OsString], what: &str, why: &str, started: Instant) {
    let Some(path) = std::env::var_os("WARMCC_LOG") else { return };
    let source = args::parse(argv).map(|c| c.source.display().to_string()).unwrap_or_default();
    let line = format!("{what}\t{}\t{why}\t{source}\n", started.elapsed().as_millis());
    if let Ok(mut f) = std::fs::File::options().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}
