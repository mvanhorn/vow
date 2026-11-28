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
//! A coroutine is active from the moment it is resumed until it suspends or
//! returns. Resuming an active coroutine (itself, or one further up the chain
//! of resumes, as in A resumes B and B resumes A) is rejected with
//! `VOW_E_INVALID_INPUT`; it would corrupt the return path.
//!
//! Stacks: the guard page catches overflow of a frame that touches it, so
//! generated code must probe frames larger than a page, as Rust and C
//! compilers do. For now the scheduler keeps each coroutine on the worker
//! that created it. The layer itself can resume a suspended coroutine on
//! another thread, but work stealing waits until generated code is shown not
//! to cache thread-local addresses across a suspend.
//!
//! Freeing a coroutine that has not returned discards its stack without
//! running destructors on it. Vow code never unwinds (KTD5); the scheduler
//! drops a cancelled task's values before its final suspend.

use crate::buf::{need, put, tri};
use crate::error::{status, VowStatus, VOW_E_INVALID_INPUT, VOW_OK};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Body of a coroutine. Receives the user argument, the coroutine itself (for
/// `vow_coro_suspend`) and the input of the first resume; its return value is
/// reported by the resume that finishes it.
pub type VowCoroEntry = extern "C" fn(arg: *mut c_void, coro: *mut VowCoro, input: u64) -> u64;

/// Default stack size when `vow_coro_new` is given 0.
pub const VOW_CORO_DEFAULT_STACK: usize = 256 * 1024;
/// Largest stack `vow_coro_new` accepts. Larger sizes, including `SIZE_MAX`,
/// are `VOW_E_INVALID_INPUT` rather than overflowing the page rounding.
pub const VOW_CORO_MAX_STACK: usize = 1 << 30;

const SUSPENDED: u8 = 0;
const RUNNING: u8 = 1;
const FINISHED: u8 = 2;

struct Cancellation {
    requested: AtomicBool,
    parent: Option<std::sync::Arc<Cancellation>>,
}

pub struct VowCoro {
    state: AtomicU8,
    cancellation: std::sync::Arc<Cancellation>,
    imp: imp::Coro,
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
    new_coroutine(None, stack_size, entry, arg, out)
}

/// Create a child in the parent's cancellation tree. Ownership of its stack
/// and its scheduling are independent of the lifetime of the parent handle.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_new_child(
    parent: *mut VowCoro,
    stack_size: usize,
    entry: Option<VowCoroEntry>,
    arg: *mut c_void,
    out: *mut *mut VowCoro,
) -> VowStatus {
    let Some(parent) = parent.as_ref() else {
        return status(VOW_E_INVALID_INPUT);
    };
    new_coroutine(
        Some(parent.cancellation.clone()),
        stack_size,
        entry,
        arg,
        out,
    )
}

unsafe fn new_coroutine(
    parent: Option<std::sync::Arc<Cancellation>>,
    stack_size: usize,
    entry: Option<VowCoroEntry>,
    arg: *mut c_void,
    out: *mut *mut VowCoro,
) -> VowStatus {
    tri!(need(out));
    let Some(entry) = entry else {
        return status(VOW_E_INVALID_INPUT);
    };
    let size = match stack_size {
        0 => VOW_CORO_DEFAULT_STACK,
        n if n > VOW_CORO_MAX_STACK => return status(VOW_E_INVALID_INPUT),
        n => n,
    };
    let c = Box::into_raw(Box::new(VowCoro {
        state: AtomicU8::new(SUSPENDED),
        cancellation: std::sync::Arc::new(Cancellation {
            requested: AtomicBool::new(false),
            parent,
        }),
        imp: imp::Coro::empty(),
    }));
    if let Err(code) = imp::init(c, size, entry, arg) {
        drop(Box::from_raw(c));
        return code;
    }
    put(out, c);
    VOW_OK
}

/// Runs `c` until it suspends or returns. `*value` gets the suspended or
/// returned value and `*done` is 1 when the coroutine has returned.
/// Resuming a finished or an active coroutine is `VOW_E_INVALID_INPUT`.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_resume(
    c: *mut VowCoro,
    input: u64,
    value: *mut u64,
    done: *mut u8,
) -> VowStatus {
    let Some(co) = c.as_ref() else {
        return status(VOW_E_INVALID_INPUT);
    };
    // Only the thread that claims a suspended coroutine may access its backend.
    if co
        .state
        .compare_exchange(SUSPENDED, RUNNING, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return status(VOW_E_INVALID_INPUT);
    }
    let prev = CURRENT.with(|cur| cur.replace(c));
    let previous_limit = crate::stack::vow_rt_current_stack_limit();
    let r = imp::resume(c, input, prev);
    crate::stack::set_active_limit(previous_limit);
    CURRENT.with(|cur| cur.set(prev));
    co.state.store(
        if matches!(r, Ok((_, true))) {
            FINISHED
        } else {
            SUSPENDED
        },
        Ordering::Release,
    );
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
    let limit = crate::stack::vow_rt_current_stack_limit();
    let input = imp::suspend(c, value);
    crate::stack::set_active_limit(limit);
    input
}

/// The coroutine running on this thread, or null on a thread's own stack.
#[no_mangle]
pub extern "C" fn vow_coro_current() -> *mut VowCoro {
    CURRENT.with(|cur| cur.get())
}

/// Request cooperative cancellation. The caller keeps the handle alive.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_cancel(c: *mut VowCoro) {
    if let Some(co) = c.as_ref() {
        co.cancellation.requested.store(true, Ordering::Release);
    }
}

/// Read the running coroutine's cancellation flag, including between park points.
#[no_mangle]
pub extern "C" fn vow_coro_cancelled() -> u8 {
    // CURRENT is installed only while resume holds a live coroutine.
    let mut node = unsafe { vow_coro_current().as_ref() }.map(|co| co.cancellation.as_ref());
    while let Some(token) = node {
        if token.requested.load(Ordering::Acquire) {
            return 1;
        }
        node = token.parent.as_deref();
    }
    0
}

/// 1 once the coroutine has returned.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_is_done(c: *mut VowCoro) -> u8 {
    match c.as_ref() {
        None => 1,
        Some(co) => (co.state.load(Ordering::Acquire) == FINISHED) as u8,
    }
}

/// Frees a coroutine that is not running. A suspended coroutine's stack is
/// discarded without unwinding.
#[no_mangle]
pub unsafe extern "C" fn vow_coro_free(c: *mut VowCoro) {
    if !c.is_null() {
        let co = Box::from_raw(c);
        co.imp.release();
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{VowCoro, VowCoroEntry};
    use crate::error::{from_io, VowStatus};
    use corosensei::stack::{DefaultStack, Stack};
    use corosensei::{Coroutine, CoroutineResult, Yielder};
    use std::cell::{Cell, UnsafeCell};
    use std::ffi::c_void;
    use std::ptr;

    type Inner = Coroutine<u64, u64, u64, DefaultStack>;

    /// The coroutine object and the yielder pointer live in separate cells,
    /// so `resume` borrows only `inner` while the body, running inside that
    /// borrow, sets `yielder` through a shared reference.
    pub struct Coro {
        inner: UnsafeCell<Option<Inner>>,
        yielder: Cell<*const Yielder<u64, u64>>,
    }

    impl Coro {
        pub fn empty() -> Coro {
            Coro {
                inner: UnsafeCell::new(None),
                yielder: Cell::new(ptr::null()),
            }
        }

        pub unsafe fn release(self) {
            if let Some(mut inner) = self.inner.into_inner() {
                if inner.started() && !inner.done() {
                    inner.force_reset();
                }
                drop(inner);
            }
        }
    }

    pub unsafe fn init(
        c: *mut VowCoro,
        size: usize,
        entry: VowCoroEntry,
        arg: *mut c_void,
    ) -> Result<(), VowStatus> {
        let usable = size.max(16 * 1024);
        let stack = DefaultStack::new(usable + crate::stack::MARGIN).map_err(|e| from_io(&e))?;
        let limit = stack.base().get() - usable;
        let self_addr = c as usize;
        let arg_addr = arg as usize;
        let co = Coroutine::with_stack(stack, move |y: &Yielder<u64, u64>, input: u64| {
            crate::stack::set_active_limit(limit);
            let me = self_addr as *mut VowCoro;
            // SAFETY: the box outlives its coroutine; only the `yielder`
            // cell is touched, through a shared reference.
            unsafe { (*me).imp.yielder.set(y as *const _) };
            entry(arg_addr as *mut c_void, me, input)
        });
        *(*c).imp.inner.get() = Some(co);
        Ok(())
    }

    pub unsafe fn resume(
        c: *mut VowCoro,
        input: u64,
        _prev: *mut VowCoro,
    ) -> Result<(u64, bool), VowStatus> {
        let co: &VowCoro = &*c;
        // The only mutable borrow of `inner`, held across the switch; the
        // active flag guarantees no second resume borrows it meanwhile.
        let inner = (*co.imp.inner.get()).as_mut().expect("checked by is_done");
        Ok(match inner.resume(input) {
            CoroutineResult::Yield(v) => (v, false),
            CoroutineResult::Return(v) => {
                co.imp.yielder.set(ptr::null());
                (v, true)
            }
        })
    }

    pub unsafe fn suspend(c: *mut VowCoro, value: u64) -> u64 {
        let y = (*c).imp.yielder.get();
        debug_assert!(!y.is_null(), "vow_coro_suspend outside its coroutine");
        (*y).suspend(value)
    }
}

#[cfg(windows)]
mod imp {
    use super::{VowCoro, VowCoroEntry};
    use crate::error::{set_os_error, VowStatus, VOW_E_OTHER};
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::ptr;
    use windows_sys::Win32::System::Threading::{
        ConvertThreadToFiber, CreateFiberEx, DeleteFiber, IsThreadAFiber, SwitchToFiber,
    };

    pub struct Coro {
        fiber: Cell<*mut c_void>,
        usable: Cell<usize>,
        /// Fiber to switch back to on suspend or return.
        caller: Cell<*mut c_void>,
        entry: Cell<Option<VowCoroEntry>>,
        arg: Cell<*mut c_void>,
        input: Cell<u64>,
        output: Cell<u64>,
        done: Cell<bool>,
    }

    thread_local! {
        /// This thread's own fiber, once converted. Threads stay converted.
        static THREAD_FIBER: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
    }

    impl Coro {
        pub fn empty() -> Coro {
            Coro {
                fiber: Cell::new(ptr::null_mut()),
                usable: Cell::new(0),
                caller: Cell::new(ptr::null_mut()),
                entry: Cell::new(None),
                arg: Cell::new(ptr::null_mut()),
                input: Cell::new(0),
                output: Cell::new(0),
                done: Cell::new(false),
            }
        }

        pub unsafe fn release(self) {
            let f = self.fiber.get();
            if !f.is_null() {
                DeleteFiber(f);
            }
        }
    }

    unsafe extern "system" fn fiber_main(param: *mut c_void) {
        let c = param.cast::<VowCoro>();
        let co = &(*c).imp;
        let (mut low, mut top) = (0, 0);
        windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut top);
        crate::stack::set_active_limit(top - co.usable.get());
        let entry = co.entry.get().expect("set before the fiber starts");
        let r = entry(co.arg.get(), c, co.input.get());
        co.output.set(r);
        co.done.set(true);
        SwitchToFiber(co.caller.get());
        // A finished fiber is never switched to again; returning from a fiber
        // procedure would end the thread.
        std::process::abort();
    }

    pub unsafe fn init(
        c: *mut VowCoro,
        size: usize,
        entry: VowCoroEntry,
        arg: *mut c_void,
    ) -> Result<(), VowStatus> {
        let co = &(*c).imp;
        co.entry.set(Some(entry));
        co.arg.set(arg);
        let usable = size.max(16 * 1024);
        co.usable.set(usable);
        let fiber = CreateFiberEx(
            0,
            usable + crate::stack::MARGIN,
            0,
            Some(fiber_main),
            c as *const c_void,
        );
        if fiber.is_null() {
            return Err(crate::error::from_io(&std::io::Error::last_os_error()));
        }
        co.fiber.set(fiber);
        Ok(())
    }

    /// The fiber that is resuming: the coroutine that was current when the
    /// resume began, or the thread's own fiber (converting the thread on
    /// first use).
    unsafe fn caller_fiber(prev: *mut VowCoro) -> Result<*mut c_void, VowStatus> {
        if !prev.is_null() {
            return Ok((*prev).imp.fiber.get());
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
        let co = &(*c).imp;
        co.caller.set(caller_fiber(prev)?);
        co.input.set(input);
        SwitchToFiber(co.fiber.get());
        Ok((co.output.get(), co.done.get()))
    }

    pub unsafe fn suspend(c: *mut VowCoro, value: u64) -> u64 {
        let co = &(*c).imp;
        co.output.set(value);
        SwitchToFiber(co.caller.get());
        co.input.get()
    }
}
