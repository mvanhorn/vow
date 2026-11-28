//! Thread handoff around blocking calls (KTD8).
//!
//! File, process and `ffi` calls block the OS thread they run on. Before such
//! a call the platform layer calls the scheduler's `enter` hook, and after it
//! the `exit` hook, so the scheduler can hand the worker's run queue to a
//! replacement thread for the duration, as Go does for syscalls. The
//! scheduler itself is U19's; this module only provides the hook points.
//! With no hooks installed the calls are plain blocking calls.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

/// Hook called with the context pointer given to `vow_blocking_set_hooks`.
pub type VowBlockingHook = extern "C" fn(ctx: *mut c_void);

static ENTER: AtomicUsize = AtomicUsize::new(0);
static EXIT: AtomicUsize = AtomicUsize::new(0);
static CTX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Installs (or, with null hooks, removes) the blocking-call hooks. Meant to
/// be called once by the scheduler at start-up, before worker threads run.
#[no_mangle]
pub extern "C" fn vow_blocking_set_hooks(
    enter: Option<VowBlockingHook>,
    exit: Option<VowBlockingHook>,
    ctx: *mut c_void,
) {
    CTX.store(ctx, Ordering::SeqCst);
    ENTER.store(enter.map_or(0, |f| f as usize), Ordering::SeqCst);
    EXIT.store(exit.map_or(0, |f| f as usize), Ordering::SeqCst);
}

fn call(slot: &AtomicUsize) {
    let f = slot.load(Ordering::Acquire);
    if f != 0 {
        // SAFETY: the slot only ever holds 0 or a `VowBlockingHook`.
        let f: VowBlockingHook = unsafe { std::mem::transmute::<usize, VowBlockingHook>(f) };
        f(CTX.load(Ordering::Acquire));
    }
}

/// Marks the start of a blocking call. Compiled code calls this around `ffi`
/// calls; the platform layer calls it around its own blocking operations.
#[no_mangle]
pub extern "C" fn vow_blocking_enter() {
    call(&ENTER);
}

/// Marks the end of a blocking call started with `vow_blocking_enter`.
#[no_mangle]
pub extern "C" fn vow_blocking_exit() {
    call(&EXIT);
}

/// Runs `f` between the enter and exit hooks.
#[doc(hidden)]
pub fn run<T>(f: impl FnOnce() -> T) -> T {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            vow_blocking_exit();
        }
    }
    vow_blocking_enter();
    let _g = Guard;
    f()
}
