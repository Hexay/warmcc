//! Lets only `WARMCC_JOBS` background builds run at once. A few more wait for their turn.

use crate::cache::Cache;
use std::fs::File;
use std::thread::sleep;
use std::time::{Duration, Instant};

const WAITING: usize = 32;
const PATIENCE: Duration = Duration::from_secs(20 * 60);

pub struct Slot {
    /// Holds the lock.
    _file: File,
    pub waited: bool,
}

/// `None` if too many wait already, or the cache is deleted meanwhile.
pub fn wait_for_one() -> Option<Slot> {
    let jobs = std::env::var("WARMCC_JOBS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let cache = Cache::open().ok()?;
    if let Some(file) = cache.lock_one_of("", jobs) {
        return Some(Slot { _file: file, waited: false });
    }
    let _place = cache.lock_one_of("waiting-", WAITING).filter(|_| jobs > 0)?;
    let started = Instant::now();
    while started.elapsed() < PATIENCE && cache.pch_root().is_dir() {
        sleep(Duration::from_millis(250));
        if let Some(file) = cache.lock_one_of("", jobs) {
            return Some(Slot { _file: file, waited: true });
        }
    }
    None
}
