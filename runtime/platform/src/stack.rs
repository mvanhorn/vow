//! The main thread's stack limit, for stack overflow checks in compiled
//! code (spec 10.4).
//!
//! `vow_rt_init` stores the lowest usable stack address plus [`MARGIN`] in
//! `vow_rt_stack_limit`. Every compiled function compares the stack pointer
//! with it on entry and panics with `stack overflow` when it is below. The
//! margin leaves room for the runtime functions a Vow function calls and
//! for printing the panic. Zero, before `vow_rt_init` runs, disables the
//! check.

use std::sync::atomic::AtomicUsize;

/// Bytes kept free below the limit.
pub const MARGIN: usize = 256 * 1024;

/// The limit compiled code reads; an `AtomicUsize` has `usize`'s layout.
#[export_name = "vow_rt_stack_limit"]
pub static LIMIT: AtomicUsize = AtomicUsize::new(0);

/// The lowest address of the current thread's stack, when known.
#[cfg(target_vendor = "apple")]
pub fn lowest() -> Option<usize> {
    // SAFETY: both calls only read the calling thread's attributes.
    unsafe {
        let t = libc::pthread_self();
        let top = libc::pthread_get_stackaddr_np(t) as usize;
        let size = libc::pthread_get_stacksize_np(t);
        top.checked_sub(size)
    }
}

/// The lowest address of the current thread's stack, when known.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn lowest() -> Option<usize> {
    // SAFETY: the attribute object is initialized by pthread_getattr_np
    // before it is read and destroyed once.
    unsafe {
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
            return None;
        }
        let mut addr: *mut libc::c_void = std::ptr::null_mut();
        let mut size: libc::size_t = 0;
        let r = libc::pthread_attr_getstack(&attr, &mut addr, &mut size);
        libc::pthread_attr_destroy(&mut attr);
        (r == 0 && !addr.is_null()).then_some(addr as usize)
    }
}

/// The lowest address of the current thread's stack, when known.
#[cfg(windows)]
pub fn lowest() -> Option<usize> {
    let (mut low, mut high) = (0usize, 0usize);
    // SAFETY: writes the calling thread's stack bounds into two locals.
    unsafe {
        windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut high);
    }
    (low != 0).then_some(low)
}

/// The lowest address of the current thread's stack, when known.
#[cfg(not(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    windows
)))]
pub fn lowest() -> Option<usize> {
    None
}
