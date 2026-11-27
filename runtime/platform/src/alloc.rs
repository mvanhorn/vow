//! Raw allocation for runtime data that is not a reference-counted cell
//! (collection buffers, scheduler structures), and the runtime's fatal-error
//! path.

use std::alloc::{self, Layout};
use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Called with the panic message before the process exits, so the runtime can
/// print the Vow stack trace (spec 10.5). Installed by generated start-up code.
pub type VowPanicHook = extern "C" fn(msg: *const u8, len: usize);

static PANIC_HOOK: AtomicUsize = AtomicUsize::new(0);

#[no_mangle]
pub extern "C" fn vow_rt_set_panic_hook(hook: Option<VowPanicHook>) {
    PANIC_HOOK.store(hook.map_or(0, |f| f as usize), Ordering::SeqCst);
}

/// A Vow panic raised by the runtime itself (spec 10.4 and 10.5): flushes
/// standard output, runs the panic hook (which prints the trace) or prints
/// `panic: <msg>`, and exits with code 101.
pub(crate) fn vow_panic(msg: &str) -> ! {
    let _ = std::io::stdout().flush();
    let hook = PANIC_HOOK.load(Ordering::SeqCst);
    if hook != 0 {
        // SAFETY: the slot only ever holds 0 or a `VowPanicHook`.
        let f: VowPanicHook = unsafe { std::mem::transmute::<usize, VowPanicHook>(hook) };
        f(msg.as_ptr(), msg.len());
    } else {
        let _ = writeln!(std::io::stderr(), "panic: {msg}");
    }
    let _ = std::io::stderr().flush();
    std::process::exit(101)
}

/// Raises a Vow panic with `msg` from compiled code or the standard library.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_panic(msg: *const u8, len: usize) -> ! {
    let m = match crate::buf::slice(msg, len) {
        Ok(b) => String::from_utf8_lossy(b).into_owned(),
        Err(_) => "invalid panic message".to_owned(),
    };
    vow_panic(&m)
}

fn layout(size: usize, align: usize) -> Layout {
    match Layout::from_size_align(size.max(1), align.max(1)) {
        Ok(l) => l,
        Err(_) => vow_panic("out of memory"),
    }
}

/// Allocates `size` bytes aligned to `align` (a power of two). Never returns
/// null: running out of memory panics with `out of memory`.
#[no_mangle]
pub extern "C" fn vow_alloc(size: usize, align: usize) -> *mut c_void {
    let l = layout(size, align);
    // SAFETY: the layout has a nonzero size.
    let p = unsafe { alloc::alloc(l) };
    if p.is_null() {
        vow_panic("out of memory");
    }
    p.cast()
}

/// Like `vow_alloc`, with the memory zeroed.
#[no_mangle]
pub extern "C" fn vow_alloc_zeroed(size: usize, align: usize) -> *mut c_void {
    let l = layout(size, align);
    // SAFETY: the layout has a nonzero size.
    let p = unsafe { alloc::alloc_zeroed(l) };
    if p.is_null() {
        vow_panic("out of memory");
    }
    p.cast()
}

/// Resizes a block from `vow_alloc`, keeping its alignment.
#[no_mangle]
pub unsafe extern "C" fn vow_realloc(
    p: *mut c_void,
    old_size: usize,
    align: usize,
    new_size: usize,
) -> *mut c_void {
    if p.is_null() {
        return vow_alloc(new_size, align);
    }
    let l = layout(old_size, align);
    let _ = layout(new_size, align);
    let q = alloc::realloc(p.cast(), l, new_size.max(1));
    if q.is_null() {
        vow_panic("out of memory");
    }
    q.cast()
}

/// Frees a block from `vow_alloc` with the size and alignment it was
/// allocated (or last reallocated) with. Null is a no-op.
#[no_mangle]
pub unsafe extern "C" fn vow_free(p: *mut c_void, size: usize, align: usize) {
    if !p.is_null() {
        alloc::dealloc(p.cast(), layout(size, align));
    }
}
