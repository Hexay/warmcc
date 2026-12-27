//! Lets only `WARMCC_JOBS` background builds run at once, and none while compiles run. A few more wait for their turn.

use crate::cache::Cache;
use std::fs::File;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

const WAITING: usize = 128;
const PATIENCE: Duration = Duration::from_secs(20 * 60);

/// After this, a build that never ends no longer holds others back.
const LONGEST_BUILD: Duration = Duration::from_secs(5 * 60);

pub struct Slot {
    /// Holds the lock.
    _file: File,
    pub waited: bool,
}

/// Shows background builds that a compile is running, until it is dropped.
pub struct Compiling(Option<File>);

impl Compiling {
    pub fn start(cache: &Cache) -> Self {
        let file = File::create(marker(cache)).ok();
        if let Some(f) = &file {
            let _ = f.try_lock_shared();
            let _ = f.set_modified(SystemTime::now());
        }
        Self(file)
    }
}

impl Drop for Compiling {
    fn drop(&mut self) {
        if let Some(f) = &self.0 {
            let _ = f.set_modified(SystemTime::now());
        }
    }
}

fn marker(cache: &Cache) -> PathBuf {
    cache.root.join("slots").join("compiling")
}

/// Whether no compile has run for this long.
fn is_quiet(cache: &Cache, pause: Duration) -> bool {
    let Ok(file) = File::open(marker(cache)) else { return true };
    let last = file.metadata().and_then(|m| m.modified());
    // A time in the future says nothing.
    pause.is_zero() || file.try_lock().is_ok() && last.map_or(true, |t| t.elapsed().map_or(true, |age| age >= pause))
}

fn setting(name: &str, default: f64) -> f64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// `None` if too many wait already, or the cache is deleted meanwhile.
pub fn wait_for_one() -> Option<Slot> {
    let jobs = setting("WARMCC_JOBS", 2.0) as usize;
    let pause = Duration::try_from_secs_f64(setting("WARMCC_WAIT", 2.0)).unwrap_or_default();
    let cache = Cache::open().ok().filter(|_| jobs > 0)?;
    let started = Instant::now();
    let mut place = None;
    while started.elapsed() < PATIENCE && cache.pch_root().is_dir() {
        if (is_quiet(&cache, pause) || started.elapsed() > LONGEST_BUILD)
            && let Some(file) = cache.lock_one_of("", jobs)
        {
            return Some(Slot { _file: file, waited: place.is_some() });
        }
        if place.is_none() {
            place = Some(cache.lock_one_of("waiting-", WAITING)?);
        }
        sleep(Duration::from_millis(250));
    }
    None
}
