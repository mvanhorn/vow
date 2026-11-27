//! Stackful coroutines, the unit the task scheduler (U19) multiplexes on its
//! worker threads (KTD8).
//!
//! Each coroutine runs on its own stack with a guard page. On macOS and Linux
//! the stacks and context switches come from `corosensei`. On Windows they
//! come from the operating system's fibers (`CreateFiberEx`,
//! `SwitchToFiber`), which keep the thread information block's stack limits
//! right for stack probes on both x86_64 and aarch64; `corosensei` has no
//! aarch64 Windows port. Both backends sit behind the same C ABI.
//!
//! A coroutine is resumed with a 64-bit input and suspends or returns with a
//! 64-bit value; the scheduler encodes its own messages in those words.
//!
//! A suspended coroutine may be resumed on a different OS thread than the one
//! that last ran it, which is what work stealing needs. Code running inside a
//! coroutine must not hold thread-local state across a suspend; compiled Vow
//! code keeps per-task state in the task, not in thread locals.
//!
//! Freeing a coroutine that has not returned discards its stack without
//! running destructors on it. Vow code never unwinds (KTD5); the scheduler
//! drops a cancelled task's values before its final suspend.

use crate::buf::put;
use crate::error::{status, VowStatus, VOW_E_INVALID_INPUT, VOW_OK};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;

/// Body of a coroutine. Receives the user argument, the coroutine itself (for
/// `vow_coro_suspend`) and the input of the first resume; its return value is
/// reported by the resume that finishes it.
pub type VowCoroEntry = extern "C" fn(arg: *mut c_void, coro: *mut VowCoro, input: u64) -> u64;

/// Default stack size when `vow_coro_new` is given 0.
pub const VOW_CORO_DEFAULT_STACK: usize = 256 * 1024;

pub use imp::VowCoro;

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
    match imp::new(size, entry, arg) {
        Ok(c) => {
            put(out, c);
            VOW_OK
        }
        Err(code) => code,
    }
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
    if c.is_null() || CURRENT.with(|cur| cur.get()) == c || imp::is_done(c) {
        return status(VOW_E_INVALID_INPUT);
    }
    let prev = CURRENT.with(|cur| cur.replace(c));
    let r = imp::resume(c, input, prev);
    CURRENT.with(|cur| cur.set(prev));
    match r {
        Ok((v, finished)) => {
            put(value, v);
            put(done, finished as u8);
            VOW_OK
        }
        Err(code) => code,
    }
}

/// Suspends the running coroutine `c`, handing `value` to its resumer, and
/// returns the input of the next resume. Must be called from inside `c`.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_suspend(c: *mut VowCoro, value: u64) -> u64 {
    imp::suspend(c, value)
}

/// The coroutine running on this thread, or null on a thread's own stack.
#[no_mangle]
pub extern "C" fn vow_coro_current() -> *mut VowCoro {
    CURRENT.with(|cur| cur.get())
}

/// 1 once the coroutine has returned.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_is_done(c: *mut VowCoro) -> u8 {
    (c.is_null() || imp::is_done(c)) as u8
}

/// Frees a coroutine that is not running. A suspended coroutine's stack is
/// discarded without unwinding.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_free(c: *mut VowCoro) {
    if !c.is_null() {
        imp::free(c);
    }
}

#[cfg(not(windows))]
mod imp {
    use super::VowCoroEntry;
    use crate::error::{from_io, VowStatus};
    use corosensei::stack::DefaultStack;
    use corosensei::{Coroutine, CoroutineResult, Yielder};
    use std::ffi::c_void;
    use std::ptr;

    type Inner = Coroutine<u64, u64, u64, DefaultStack>;

    pub struct VowCoro {
        inner: Option<Inner>,
        yielder: *const Yielder<u64, u64>,
    }

    pub unsafe fn new(
        size: usize,
        entry: VowCoroEntry,
        arg: *mut c_void,
    ) -> Result<*mut VowCoro, VowStatus> {
        let stack = DefaultStack::new(size).map_err(|e| from_io(&e))?;
        let c = Box::into_raw(Box::new(VowCoro {
            inner: None,
            yielder: ptr::null(),
        }));
        let self_addr = c as usize;
        let arg_addr = arg as usize;
        let co = Coroutine::with_stack(stack, move |y: &Yielder<u64, u64>, input: u64| {
            let me = self_addr as *mut VowCoro;
            // SAFETY: the box outlives its coroutine; it is freed only after
            // the coroutine is dropped in `free`.
            unsafe { (*me).yielder = y as *const _ };
            entry(arg_addr as *mut c_void, me, input)
        });
        (*c).inner = Some(co);
        Ok(c)
    }

    pub unsafe fn is_done(c: *mut VowCoro) -> bool {
        (*c).inner.as_ref().is_none_or(|i| i.done())
    }

    pub unsafe fn resume(
        c: *mut VowCoro,
        input: u64,
        _prev: *mut VowCoro,
    ) -> Result<(u64, bool), VowStatus> {
        let co = &mut *c;
        let inner = co.inner.as_mut().expect("checked by is_done");
        Ok(match inner.resume(input) {
            CoroutineResult::Yield(v) => (v, false),
            CoroutineResult::Return(v) => {
                co.yielder = ptr::null();
                (v, true)
            }
        })
    }

    pub unsafe fn suspend(c: *mut VowCoro, value: u64) -> u64 {
        let co = &*c;
        debug_assert!(
            !co.yielder.is_null(),
            "vow_coro_suspend outside its coroutine"
        );
        (*co.yielder).suspend(value)
    }

    pub unsafe fn free(c: *mut VowCoro) {
        let mut co = Box::from_raw(c);
        if let Some(mut inner) = co.inner.take() {
            if inner.started() && !inner.done() {
                inner.force_reset();
            }
            drop(inner);
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::VowCoroEntry;
    use crate::error::{set_os_error, VowStatus, VOW_E_OTHER};
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::ptr;
    use windows_sys::Win32::System::Threading::{
        ConvertThreadToFiber, CreateFiberEx, DeleteFiber, IsThreadAFiber, SwitchToFiber,
    };

    pub struct VowCoro {
        fiber: *mut c_void,
        /// Fiber to switch back to on suspend or return.
        caller: *mut c_void,
        entry: VowCoroEntry,
        arg: *mut c_void,
        input: u64,
        output: u64,
        done: bool,
    }

    thread_local! {
        /// This thread's own fiber, once converted. Threads stay converted.
        static THREAD_FIBER: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
    }

    unsafe extern "system" fn fiber_main(param: *mut c_void) {
        let c = param.cast::<VowCoro>();
        let r = ((*c).entry)((*c).arg, c, (*c).input);
        (*c).output = r;
        (*c).done = true;
        SwitchToFiber((*c).caller);
        // A finished fiber is never switched to again; returning from a fiber
        // procedure would end the thread.
        std::process::abort();
    }

    pub unsafe fn new(
        size: usize,
        entry: VowCoroEntry,
        arg: *mut c_void,
    ) -> Result<*mut VowCoro, VowStatus> {
        let c = Box::into_raw(Box::new(VowCoro {
            fiber: ptr::null_mut(),
            caller: ptr::null_mut(),
            entry,
            arg,
            input: 0,
            output: 0,
            done: false,
        }));
        let fiber = CreateFiberEx(0, size, 0, Some(fiber_main), c as *const c_void);
        if fiber.is_null() {
            let e = std::io::Error::last_os_error();
            drop(Box::from_raw(c));
            return Err(crate::error::from_io(&e));
        }
        (*c).fiber = fiber;
        Ok(c)
    }

    pub unsafe fn is_done(c: *mut VowCoro) -> bool {
        (*c).done
    }

    /// The fiber that is resuming `c`: the coroutine that was current when
    /// the resume began, or the thread's own fiber (converting the thread on
    /// first use).
    unsafe fn caller_fiber(prev: *mut VowCoro) -> Result<*mut c_void, VowStatus> {
        if !prev.is_null() {
            return Ok((*prev).fiber);
        }
        let mine = THREAD_FIBER.with(|f| f.get());
        if !mine.is_null() {
            return Ok(mine);
        }
        if IsThreadAFiber() != 0 {
            // Converted by someone else; its fiber is unknown to us.
            set_os_error(0);
            return Err(VOW_E_OTHER);
        }
        let f = ConvertThreadToFiber(ptr::null());
        if f.is_null() {
            return Err(crate::error::from_io(&std::io::Error::last_os_error()));
        }
        THREAD_FIBER.with(|t| t.set(f));
        Ok(f)
    }

    pub unsafe fn resume(
        c: *mut VowCoro,
        input: u64,
        prev: *mut VowCoro,
    ) -> Result<(u64, bool), VowStatus> {
        (*c).caller = caller_fiber(prev)?;
        (*c).input = input;
        SwitchToFiber((*c).fiber);
        Ok(((*c).output, (*c).done))
    }

    pub unsafe fn suspend(c: *mut VowCoro, value: u64) -> u64 {
        (*c).output = value;
        SwitchToFiber((*c).caller);
        (*c).input
    }

    pub unsafe fn free(c: *mut VowCoro) {
        let co = Box::from_raw(c);
        DeleteFiber(co.fiber);
    }
}
