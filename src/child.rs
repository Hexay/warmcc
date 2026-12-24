//! Runs the compiler so that whatever stops warmcc also stops it. Otherwise it would write its object after `make` was
//! killed, and the next `make` would take that for finished work.

use std::io;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

const HANG_UP: i32 = 1;
const INTERRUPT: i32 = 2;
const KILL: i32 = 9;
const TERMINATE: i32 = 15;
const DEFAULT: usize = 0;
const IGNORE: usize = 1;

static CHILD: AtomicI32 = AtomicI32::new(0);
static STOPPED_BY: AtomicI32 = AtomicI32::new(0);

unsafe extern "C" {
    fn signal(number: i32, handler: usize) -> usize;
    fn kill(process: i32, number: i32) -> i32;
    fn raise(number: i32) -> i32;
    #[cfg(target_os = "linux")]
    fn prctl(option: i32, ...) -> i32;
}

extern "C" fn pass_on(number: i32) {
    STOPPED_BY.store(number, SeqCst);
    let child = CHILD.load(SeqCst);
    if child > 0 {
        // SAFETY: `kill` may be called from a signal handler, and the child has not been waited for.
        unsafe { kill(child, number) };
    }
}

pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    run(command).map(|out| out.status)
}

pub fn output(command: &mut Command) -> io::Result<Output> {
    run(command.stdout(Stdio::piped()).stderr(Stdio::piped()))
}

/// Whether a process was stopped from outside, which says nothing about its input.
pub fn was_stopped(status: ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    status.signal().is_some_and(|s| [HANG_UP, INTERRUPT, KILL, TERMINATE].contains(&s))
}

/// Does not return if warmcc is told to stop meanwhile.
fn run(command: &mut Command) -> io::Result<Output> {
    for number in [HANG_UP, INTERRUPT, TERMINATE] {
        // SAFETY: the handler only touches atomics and calls `kill`. `nohup` must keep working.
        unsafe {
            if signal(number, pass_on as *const () as usize) == IGNORE {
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
    let child = command.spawn()?;
    CHILD.store(child.id() as i32, SeqCst);
    let early = STOPPED_BY.load(SeqCst);
    if early != 0 {
        pass_on(early);
    }
    let out = child.wait_with_output();
    CHILD.store(0, SeqCst);
    let number = STOPPED_BY.load(SeqCst);
    if number != 0 {
        // SAFETY: ends this process the way the signal would have.
        unsafe {
            signal(number, DEFAULT);
            raise(number);
        }
    }
    out
}
