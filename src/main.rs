//! `warmcc clang++ <args>`: runs the compile, skipping header parsing when it safely can. See docs/design.md.

mod answers;
mod args;
mod attributes;
mod bitcode;
mod cache;
mod check;
mod child;
mod clauses;
mod codegen;
mod completes;
mod constants;
mod copies;
mod declarations;
mod declared;
mod defined;
mod deps;
mod directory;
mod emitted;
mod fields;
mod friends;
mod globals;
mod history;
mod immediate;
mod inputs;
mod instances;
mod instrument;
mod lambdas;
mod late;
mod later;
mod messages;
mod missing;
mod names;
mod paths;
mod places;
mod plan;
mod pragmas;
mod preamble;
mod preset;
mod question;
mod questions;
mod risks;
mod scopes;
mod search;
mod skeleton;
mod slots;
mod startup;
mod symbols;
mod syntax;
mod templates;
mod text;
mod uses;
mod warm;
mod whole;

use args::Compile;
use cache::{Cache, Entry};
use slots::Slot;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};
use warm::Job;

const HELP: &str = "\
Faster C++ rebuilds with the Clang you already have.

  warmcc clang++ <arguments>   compile, reusing parsed headers when it is safe
  warmcc --stats               show what warmcc has done
  warmcc --clear               delete the cache
  warmcc --version

With CMake: -DCMAKE_CXX_COMPILER=clang++ -DCMAKE_CXX_COMPILER_LAUNCHER=warmcc
";

/// Set for the detached process that prepares a preamble.
const BUILD_ONLY: &str = "WARMCC_INTERNAL_BUILD";

pub const WARM_FAILED: &str = "warm compile failed";

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    let build_only = std::env::var_os(BUILD_ONLY).is_some();
    match argv.first().and_then(|a| a.to_str()) {
        None if argv.is_empty() => {
            eprint!("{HELP}");
            return ExitCode::from(2);
        }
        Some("--help" | "-h") => return say(Ok(HELP.into())),
        Some("--version" | "-V") => return say(Ok(format!("warmcc {}\n", env!("CARGO_PKG_VERSION")))),
        Some("--stats") => return say(Cache::open().map(|c| history::summary(&c))),
        Some("--clear") => return say(Cache::open().and_then(|c| c.clear()).map(|()| "cache cleared\n".into())),
        _ => {}
    }
    if std::env::var_os("WARMCC_DISABLE").is_some() {
        return run_unmodified(&argv);
    }
    // Before anything is read, as the files can change while this waits.
    let slot = build_only.then(|| {
        close_inherited_files();
        slots::wait_for_one()
    });
    let prepared = match args::parse(&argv) {
        Ok(compile) => prepare(compile),
        Err(why) if why == args::NOT_A_COMPILE || why == args::NOT_CPP => return run_unmodified(&argv),
        Err(why) => Err(why),
    };
    match prepared {
        Ok((cache, job)) if build_only => build(&cache, &job, slot.flatten()),
        Ok((cache, job)) => compile(&argv, &cache, &job),
        Err(_) if build_only => ExitCode::SUCCESS,
        Err(why) => {
            // The compiler replaces this process, so there is no time to report.
            history::record(Cache::open().ok().as_ref(), "skipped", &why, Path::new(""), Duration::ZERO);
            run_unmodified(&argv)
        }
    }
}

fn say(text: std::io::Result<String>) -> ExitCode {
    match text {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("warmcc: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Becomes the compiler. Only returns if it cannot be started.
fn run_unmodified(argv: &[OsString]) -> ExitCode {
    let error = Command::new(&argv[0]).args(&argv[1..]).exec();
    eprintln!("warmcc: cannot run {:?}: {error}", argv[0]);
    ExitCode::from(127)
}

fn prepare(compile: Compile) -> Result<(Cache, Job), String> {
    let hidden = |name: &[u8]| name.starts_with(b"CC_PRINT_") || name == b"CCC_OVERRIDE_OPTIONS";
    if std::env::vars_os().any(|(name, _)| hidden(name.as_encoded_bytes())) {
        return Err("CC_PRINT_ or CCC_OVERRIDE_OPTIONS is set".into());
    }
    let compiler = warm::find_compiler(&compile.compiler).ok_or("compiler not found")?;
    let mut id = format!("{compiler:?} {}", deps::stamp(&compiler).ok_or("compiler not readable")?);
    let cache = Cache::open().map_err(|e| e.to_string())?;
    let is_clang = cache.is_clang(&warm::hash(&[id.as_bytes()]), || {
        // A script may take flags from places that are not tracked.
        let mut start = [0; 2];
        std::fs::File::open(&compiler).ok()?.read_exact(&mut start).ok()?;
        if start == *b"#!" {
            return Some(false);
        }
        let out = Command::new(&compiler).arg("--version").output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).contains("clang version"))
    });
    if !is_clang {
        return Err("compiler is not clang, or is a script".into());
    }
    for library in cache.compiler_libraries(&warm::hash(&[id.as_bytes()]), &compiler) {
        id += &format!(" {:?}", deps::stamp(&library));
    }
    Ok((cache, Job::new(compile, &id)?))
}

fn build(cache: &Cache, job: &Job, slot: Option<Slot>) -> ExitCode {
    // Another process may have done it meanwhile.
    if slot.as_ref().is_some_and(|s| s.waited) && cache.load(&job.key).is_some_and(|e| is_current(job, &e)) {
        return ExitCode::SUCCESS;
    }
    let started = Instant::now();
    let slot = slot.ok_or("busy".to_owned());
    let outcome = slot.and_then(|_slot| job.build(cache).map_err(|e| e.to_string()));
    cache.set_discarded(&job.key, 0);
    history::record(Some(cache), "build", &outcome.unwrap_or_else(|e| e), &job.compile.source, started.elapsed());
    ExitCode::SUCCESS
}

fn compile(argv: &[OsString], cache: &Cache, job: &Job) -> ExitCode {
    let started = Instant::now();
    let entry = cache.load(&job.key);
    let object = &job.compile.object;
    let before = deps::stamp(object);
    let Err(why) = try_warm(argv, cache, job, entry.as_ref()) else {
        history::record(Some(cache), "warm", "", &job.compile.source, started.elapsed());
        return ExitCode::SUCCESS;
    };
    let is_new = why == warm::NEW_NAMES || why == preset::NEW_VARIABLES;
    let (warm_names, warm_values) =
        if is_new { (names::in_object(object, None), preset::in_object(object)) } else { (None, None) };
    let discarded = deps::stamp(object) != before;
    // If this compile is stopped, the rejected object must not pass for its result.
    if discarded && object.is_file() {
        let _ = std::fs::remove_file(object);
    }
    let started = Instant::now();
    let status = match child::status(Command::new(&argv[0]).args(&argv[1..]), object) {
        Ok(status) => status,
        Err(e) => {
            eprintln!("warmcc: cannot run {:?}: {e}", argv[0]);
            return ExitCode::from(127);
        }
    };
    history::record(Some(cache), "plain", why, &job.compile.source, started.elapsed());
    let names = status.success().then(|| names::in_object(object, None)).flatten().unwrap_or_default();
    if status.success() {
        cache.remember_names(&job.file_key, &names);
    }
    let mut misnamed = warm_names.is_some_and(|warm| !warm.is_subset(&names));
    if let (true, Some(warm), Some(entry)) = (status.success(), warm_values, &entry)
        && let (Some(normal), Some(dir), true) = (preset::in_object(object), &entry.dir, entry.is_fresh())
    {
        misnamed |= !warm.is_subset(&normal);
        preset::learn(cache, dir, &normal);
    }
    // The preamble is at fault, not the code, so it would fail again on every edit.
    if status.success()
        && (why == WARM_FAILED || why == warm::SECOND_NAME || misnamed)
        && let Some(dir) = entry.and_then(|e| e.dir)
    {
        cache.refuse(&job.key, &dir);
    } else if status.success() && discarded && !is_new {
        cache.set_discarded(&job.key, cache.discarded(&job.key) + 1);
    }
    if let Some(number) = status.signal() {
        child::die_by(number);
    }
    ExitCode::from(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8)
}

fn is_current(job: &Job, entry: &Entry) -> bool {
    entry.is_fresh() && job.plan_id() == entry.plan && entry.dir.as_ref().is_none_or(|dir| whole::is_whole(dir))
}

fn try_warm(argv: &[OsString], cache: &Cache, job: &Job, entry: Option<&Entry>) -> Result<(), &'static str> {
    let edited = cache.source_was_edited(&job.file_key, &warm::hash(&[&job.source]));
    let header_changed = entry.is_some_and(|e| !is_current(job, e));
    let Some(entry) = entry.filter(|_| !header_changed) else {
        // Someone is working on this file: its text changed, or it was warm until a header did.
        let warming = edited || (header_changed && cache.used_recently(&job.key));
        if warming {
            build_in_background(argv);
        }
        return Err(if warming { "cold, warming" } else { "cold" });
    };
    let dir = entry.dir.as_ref().ok_or("headers refused")?;
    cache.touch(&job.key);
    // The cause, such as a warning in a header, tends to last over many edits, so only some of them try again.
    let discarded = cache.discarded(&job.key);
    if discarded >= 3 && !discarded.is_multiple_of(8) {
        cache.set_discarded(&job.key, discarded + 1);
        return Err("discarded too often");
    }
    job.compile_warm(cache, entry, dir).inspect(|()| cache.set_discarded(&job.key, 0))
}

/// A pipe held open here would keep the build tool waiting for a compile that has finished.
fn close_inherited_files() {
    unsafe extern "C" {
        fn close(fd: i32) -> i32;
    }
    let names = std::fs::read_dir("/dev/fd").into_iter().flatten().flatten().map(|e| e.file_name());
    let open: Vec<i32> = names.filter_map(|n| n.to_str()?.parse().ok()).collect();
    for fd in open.into_iter().filter(|fd| *fd > 2) {
        // SAFETY: runs before this process opens any file it keeps.
        unsafe { close(fd) };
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
