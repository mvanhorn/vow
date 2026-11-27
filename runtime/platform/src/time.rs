//! Clocks and sleeping (`clock` effect, spec 15).

use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Monotonic nanoseconds since an unspecified point fixed at the first call
/// in the process. Never goes backwards.
#[no_mangle]
pub extern "C" fn vow_time_monotonic_ns() -> u64 {
    let e = epoch();
    Instant::now().duration_since(e).as_nanos() as u64
}

/// Wall-clock nanoseconds since the Unix epoch; negative before 1970.
#[no_mangle]
pub extern "C" fn vow_time_wall_ns() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos().min(i64::MAX as u128) as i64,
        Err(e) => -(e.duration().as_nanos().min(i64::MAX as u128) as i64),
    }
}

/// Sleeps the calling OS thread. Tasks sleep through the scheduler instead,
/// which parks the task and keeps the thread busy.
#[no_mangle]
pub extern "C" fn vow_time_sleep_ns(ns: u64) {
    std::thread::sleep(Duration::from_nanos(ns));
}
