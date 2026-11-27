//! Stackful coroutines, the unit the task scheduler (U19) multiplexes on its
//! worker threads (KTD8).
//!
//! Each coroutine runs on its own stack with a guard page, created through
//! `corosensei`, which handles the x86_64 and aarch64 calling conventions and
//! the Windows stack limits in the thread information block. A coroutine is
//! resumed with a 64-bit input and suspends or returns with a 64-bit value;
//! the scheduler encodes its own messages in those words.
//!
//! A suspended coroutine may be resumed on a different OS thread than the one
//! that last ran it, which is what work stealing needs. Code running inside a
//! coroutine must not hold thread-local state across a suspend; compiled Vow
//! code keeps per-task state in the task, not in thread locals.
//!
//! Freeing a coroutine that has not returned discards its stack without
//! running destructors on it. Vow code never unwinds (KTD5); the scheduler
//! drops a cancelled task's values before its final suspend.

use crate::buf::{put, tri};
use crate::error::{status, VowStatus, VOW_E_INVALID_INPUT, VOW_OK};
use corosensei::stack::DefaultStack;
use corosensei::{Coroutine, CoroutineResult, Yielder};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;

/// Body of a coroutine. Receives the user argument, the coroutine itself (for
/// `vow_coro_suspend`) and the input of the first resume; its return value is
/// reported by the resume that finishes it.
pub type VowCoroEntry = extern "C" fn(arg: *mut c_void, coro: *mut VowCoro, input: u64) -> u64;

/// Default stack size when `vow_coro_new` is given 0.
pub const VOW_CORO_DEFAULT_STACK: usize = 256 * 1024;

type Inner = Coroutine<u64, u64, u64, DefaultStack>;

pub struct VowCoro {
    inner: Option<Inner>,
    yielder: *const Yielder<u64, u64>,
}

thread_local! {
    static CURRENT: Cell<*mut VowCoro> = const { Cell::new(ptr::null_mut()) };
}

/// Creates a suspended coroutine. It starts running at the first resume.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_new(
    stack_size: usize,
    entry: Option<VowCoroEntry>,
    arg: *mut c_void,
    out: *mut *mut VowCoro,
) -> VowStatus {
    let Some(entry) = entry else {
        return status(VOW_E_INVALID_INPUT);
    };
    let size = if stack_size == 0 {
        VOW_CORO_DEFAULT_STACK
    } else {
        stack_size
    };
    let stack = tri!(DefaultStack::new(size).map_err(|e| crate::error::from_io(&e)));
    let c = Box::into_raw(Box::new(VowCoro {
        inner: None,
        yielder: ptr::null(),
    }));
    let self_addr = c as usize;
    let arg_addr = arg as usize;
    let co = Coroutine::with_stack(stack, move |y: &Yielder<u64, u64>, input: u64| {
        let me = self_addr as *mut VowCoro;
        // SAFETY: the box outlives its coroutine; it is freed only after the
        // coroutine is dropped in `vow_coro_free`.
        unsafe { (*me).yielder = y as *const _ };
        entry(arg_addr as *mut c_void, me, input)
    });
    (*c).inner = Some(co);
    put(out, c);
    VOW_OK
}

/// Runs `c` until it suspends or returns. `*value` gets the suspended or
/// returned value and `*done` is 1 when the coroutine has returned.
/// Resuming a finished coroutine, or the coroutine currently running on this
/// thread, is `VOW_E_INVALID_INPUT`.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_resume(
    c: *mut VowCoro,
    input: u64,
    value: *mut u64,
    done: *mut u8,
) -> VowStatus {
    let Some(co) = c.as_mut() else {
        return status(VOW_E_INVALID_INPUT);
    };
    if CURRENT.with(|cur| cur.get()) == c {
        return status(VOW_E_INVALID_INPUT);
    }
    let Some(inner) = co.inner.as_mut() else {
        return status(VOW_E_INVALID_INPUT);
    };
    if inner.done() {
        return status(VOW_E_INVALID_INPUT);
    }
    let prev = CURRENT.with(|cur| cur.replace(c));
    let r = inner.resume(input);
    CURRENT.with(|cur| cur.set(prev));
    match r {
        CoroutineResult::Yield(v) => {
            put(value, v);
            put(done, 0);
        }
        CoroutineResult::Return(v) => {
            co.yielder = ptr::null();
            put(value, v);
            put(done, 1);
        }
    }
    VOW_OK
}

/// Suspends the running coroutine `c`, handing `value` to its resumer, and
/// returns the input of the next resume. Must be called from inside `c`.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_suspend(c: *mut VowCoro, value: u64) -> u64 {
    let co = &*c;
    debug_assert!(
        !co.yielder.is_null(),
        "vow_coro_suspend outside its coroutine"
    );
    (*co.yielder).suspend(value)
}

/// The coroutine running on this thread, or null on a thread's own stack.
#[no_mangle]
pub extern "C" fn vow_coro_current() -> *mut VowCoro {
    CURRENT.with(|cur| cur.get())
}

/// 1 once the coroutine has returned.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_is_done(c: *mut VowCoro) -> u8 {
    match c.as_ref().and_then(|co| co.inner.as_ref()) {
        Some(inner) => inner.done() as u8,
        None => 1,
    }
}

/// Frees a coroutine that is not running. A suspended coroutine's stack is
/// discarded without unwinding.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_free(c: *mut VowCoro) {
    if c.is_null() {
        return;
    }
    let mut co = Box::from_raw(c);
    if let Some(mut inner) = co.inner.take() {
        if inner.started() && !inner.done() {
            inner.force_reset();
        }
        drop(inner);
    }
}
