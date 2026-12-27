//! What runs after a compile, detached from it: precompiling the headers, and learning from the source.

use crate::cache::{Cache, Entry};
use crate::slots::Slot;
use crate::warm::Job;
use crate::{history, preset, whole};
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

const BUILD_ONLY: &str = "WARMCC_INTERNAL_BUILD";

/// Set as well if the headers are known and only the source has something to learn.
const LEARN_ONLY: &str = "WARMCC_INTERNAL_LEARN";

pub fn is_background() -> bool {
    std::env::var_os(BUILD_ONLY).is_some()
}

fn learn(cache: &Cache, job: &Job) {
    if let Some(entry) = cache.load(&job.key)
        && let Some(dir) = entry.dir.as_ref().filter(|_| is_current(job, &entry))
    {
        let _ = job.learn_safe(cache, &entry, dir);
    }
}

pub fn build(cache: &Cache, job: &Job, slot: Option<Slot>) -> ExitCode {
    if std::env::var_os(LEARN_ONLY).is_some() {
        if slot.is_some() {
            learn(cache, job);
        }
        return ExitCode::SUCCESS;
    }
    // Another process may have done it meanwhile.
    if slot.as_ref().is_some_and(|s| s.waited) && cache.load(&job.key).is_some_and(|e| is_current(job, &e)) {
        return ExitCode::SUCCESS;
    }
    let started = Instant::now();
    let outcome = match &slot {
        Some(_) => job.build(cache).map_err(|e| e.to_string()),
        None => Err("busy".to_owned()),
    };
    if cache.load(&job.key).and_then(|e| e.dir).is_some_and(|dir| preset::was_asked(&dir)) {
        learn(cache, job);
    }
    cache.set_discarded(&job.key, 0);
    history::record(Some(cache), "build", &outcome.unwrap_or_else(|e| e), &job.compile.source, started.elapsed());
    ExitCode::SUCCESS
}

pub fn is_current(job: &Job, entry: &Entry) -> bool {
    entry.is_fresh() && job.plan_id() == entry.plan && entry.dir.as_ref().is_none_or(|dir| whole::is_whole(dir))
}

/// A pipe held open here would keep the build tool waiting for a compile that has finished.
pub fn close_inherited_files() {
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
pub fn start(argv: &[OsString], only_learn: bool) {
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = Command::new("nice")
        .arg(exe)
        .args(argv)
        .env(BUILD_ONLY, "1")
        .envs(only_learn.then_some((LEARN_ONLY, "1")))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}
