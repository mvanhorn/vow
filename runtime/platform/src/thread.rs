//! OS threads and parkers: what the scheduler's worker pool is built from.

use crate::buf::{free_handle, into_handle, need, put, shared, tri};
use crate::error::{from_io, status, VowStatus, VOW_E_INVALID_INPUT, VOW_E_OTHER, VOW_OK};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub type VowThreadEntry = extern "C" fn(arg: *mut c_void);

pub struct VowThread(JoinHandle<()>);

struct SendPtr(*mut c_void);
// SAFETY: the pointer is handed to the new thread's entry, as in C; the
// caller is responsible for what it points to.
unsafe impl Send for SendPtr {}

/// Starts an OS thread running `entry(arg)`. `stack_size` 0 uses the
/// platform default.
#[no_mangle]
pub unsafe extern "C" fn vow_thread_spawn(
    entry: Option<VowThreadEntry>,
    arg: *mut c_void,
    stack_size: usize,
    out: *mut *mut VowThread,
) -> VowStatus {
    tri!(need(out));
    let Some(entry) = entry else {
        return status(VOW_E_INVALID_INPUT);
    };
    let arg = SendPtr(arg);
    let mut b = std::thread::Builder::new();
    if stack_size != 0 {
        b = b.stack_size(stack_size);
    }
    let h = tri!(b
        .spawn(move || {
            let arg = arg;
            crate::stack::set_active_limit(crate::stack::thread_limit());
            entry(arg.0)
        })
        .map_err(|e| from_io(&e)));
    put(out, into_handle(VowThread(h)));
    VOW_OK
}

/// Waits for the thread to finish and releases the handle.
#[no_mangle]
pub unsafe extern "C" fn vow_thread_join(t: *mut VowThread) -> VowStatus {
    if t.is_null() {
        return status(VOW_E_INVALID_INPUT);
    }
    let t = Box::from_raw(t);
    match t.0.join() {
        Ok(()) => VOW_OK,
        Err(_) => status(VOW_E_OTHER),
    }
}

/// Releases the handle; the thread keeps running.
#[no_mangle]
pub unsafe extern "C" fn vow_thread_detach(t: *mut VowThread) {
    free_handle(t);
}

#[no_mangle]
pub extern "C" fn vow_thread_yield() {
    std::thread::yield_now();
}

/// Number of threads that can run in parallel, at least 1.
#[no_mangle]
pub extern "C" fn vow_thread_available_parallelism() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
thread_local! {
    static ID: u64 = NEXT_ID.fetch_add(1, Ordering::Relaxed);
}

/// A small, unique, nonzero id for the calling OS thread.
#[no_mangle]
pub extern "C" fn vow_thread_current_id() -> u64 {
    ID.with(|id| *id)
}

/// A one-permit parker: `unpark` makes the next (or current) `park` return.
/// Idle scheduler workers sleep on one. Parking and unparking happen on
/// different threads at once, so the parker is only ever borrowed shared and
/// synchronizes through its mutex and condition variable.
pub struct VowParker {
    permit: Mutex<bool>,
    cv: Condvar,
}

#[no_mangle]
pub extern "C" fn vow_parker_new() -> *mut VowParker {
    into_handle(VowParker {
        permit: Mutex::new(false),
        cv: Condvar::new(),
    })
}

/// Blocks until unparked or until `timeout_ns` passes (`0` waits forever).
/// `*woken` is 1 if a permit was consumed, 0 on timeout.
#[no_mangle]
pub unsafe extern "C" fn vow_parker_park(
    p: *mut VowParker,
    timeout_ns: u64,
    woken: *mut u8,
) -> VowStatus {
    let p = tri!(shared(p));
    let mut g = p.permit.lock().unwrap_or_else(|e| e.into_inner());
    if timeout_ns == 0 {
        while !*g {
            g = p.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    } else {
        let deadline = std::time::Instant::now() + Duration::from_nanos(timeout_ns);
        while !*g {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            g =
                p.cv.wait_timeout(g, deadline - now)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
        }
    }
    put(woken, *g as u8);
    *g = false;
    VOW_OK
}

/// Gives the parker its permit, waking a parked thread. Safe from any thread.
#[no_mangle]
pub unsafe extern "C" fn vow_parker_unpark(p: *mut VowParker) -> VowStatus {
    let p = tri!(shared(p));
    *p.permit.lock().unwrap_or_else(|e| e.into_inner()) = true;
    p.cv.notify_one();
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_parker_free(p: *mut VowParker) {
    free_handle(p);
}
