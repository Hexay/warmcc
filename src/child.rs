//! Runs the compiler so that whatever stops warmcc also stops it. Otherwise it would write its object after `make` was
//! killed, and the next `make` would take that for finished work.

use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

const HANG_UP: i32 = 1;
const INTERRUPT: i32 = 2;
const KILL: i32 = 9;
const ALARM: i32 = 14;
const TERMINATE: i32 = 15;
/// Microseconds. Clang only needs a few thousand to remove its files.
const GRACE: u32 = 300_000;
const DEFAULT: usize = 0;
const IGNORE: usize = 1;

static CHILD: AtomicI32 = AtomicI32::new(0);
static STOPPED_BY: AtomicI32 = AtomicI32::new(0);

unsafe extern "C" {
    fn signal(number: i32, handler: usize) -> usize;
    fn kill(process: i32, number: i32) -> i32;
    fn raise(number: i32) -> i32;
    fn ualarm(first: u32, interval: u32) -> u32;
    #[cfg(target_os = "linux")]
    fn prctl(option: i32, ...) -> i32;
}

/// Ctrl-C reaches clang too, and a second signal would kill it while it removes its files. So first give it time.
extern "C" fn stop(number: i32) {
    if STOPPED_BY.swap(number, SeqCst) == 0 {
        // SAFETY: a single system call.
        unsafe { ualarm(GRACE, 0) };
    }
}

extern "C" fn pass_on(_: i32) {
    let number = STOPPED_BY.load(SeqCst);
    let child = CHILD.load(SeqCst);
    if child > 0 && number != 0 {
        // SAFETY: `kill` may be called from a signal handler, and the child has not been waited for.
        unsafe { kill(child, number) };
    }
}

pub fn status(command: &mut Command, object: &Path) -> io::Result<ExitStatus> {
    run(command, object).map(|out| out.status)
}

pub fn output(command: &mut Command, object: &Path) -> io::Result<Output> {
    run(command.stdout(Stdio::piped()).stderr(Stdio::piped()), object)
}

/// Ends this process as a signal ended the compiler. Returns if the signal is one that does not end it.
pub fn die_by(number: i32) {
    // SAFETY: gives the signal its usual meaning, and sends it to this process only.
    unsafe {
        signal(number, DEFAULT);
        raise(number);
    }
}

/// Whether a process was stopped from outside, which says nothing about its input.
pub fn was_stopped(status: ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    status.signal().is_some_and(|s| [HANG_UP, INTERRUPT, KILL, TERMINATE].contains(&s))
}

/// Does not return if warmcc is told to stop meanwhile.
fn run(command: &mut Command, object: &Path) -> io::Result<Output> {
    // SAFETY: the handler only touches atomics and calls `kill`.
    unsafe { signal(ALARM, pass_on as *const () as usize) };
    for number in [HANG_UP, INTERRUPT, TERMINATE] {
        // SAFETY: the handler only touches an atomic and calls `ualarm`. `nohup` must keep working.
        unsafe {
            if signal(number, stop as *const () as usize) == IGNORE {
                signal(number, IGNORE);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        const SIGNAL_WHEN_PARENT_DIES: i32 = 1;
        use std::os::unix::process::CommandExt;
        // SAFETY: a single system call, for when warmcc is killed and cannot pass anything on.
        unsafe {
            command.pre_exec(|| {
                prctl(SIGNAL_WHEN_PARENT_DIES, TERMINATE);
                Ok(())
            })
        };
    }
    // Told to stop since the last compiler ended.
    match STOPPED_BY.load(SeqCst) {
        0 => {}
        number => die_by(number),
    }
    let child = command.spawn()?;
    CHILD.store(child.id() as i32, SeqCst);
    let out = child.wait_with_output();
    CHILD.store(0, SeqCst);
    let number = STOPPED_BY.load(SeqCst);
    if number != 0 {
        // Clang was done before the signal reached it.
        if out.as_ref().is_ok_and(|o| o.status.success()) && object.is_file() {
            let _ = fs::remove_file(object);
        }
        die_by(number);
    }
    out
}
