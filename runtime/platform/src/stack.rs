//! Stack limits for compiled entry checks (spec 10.4). Each worker and
//! coroutine installs its own lower bound, reserving space for the runtime
//! to report an overflow. The main-stack symbol is kept for older objects
//! and for the Unix main-stack fault handler.

use std::sync::atomic::AtomicUsize;

/// Bytes kept free below the limit.
pub const MARGIN: usize = 256 * 1024;

/// Main-stack limit retained for previously compiled objects and the process fault handler.
#[export_name = "vow_rt_stack_limit"]
pub static LIMIT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ACTIVE_LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn set_active_limit(limit: usize) {
    ACTIVE_LIMIT.set(limit);
}

/// The limit of the coroutine or native worker stack executing this call.
#[no_mangle]
pub extern "C" fn vow_rt_current_stack_limit() -> usize {
    ACTIVE_LIMIT.get()
}

pub(crate) fn thread_limit() -> usize {
    lowest().map_or(0, |low| low + MARGIN)
}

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
///
/// For the main thread this is the top of the stack minus `RLIMIT_STACK`,
/// how far the kernel lets it grow: musl's `pthread_getattr_np` reports
/// only the part already mapped, which on a fresh process is a few pages.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn lowest() -> Option<usize> {
    // SAFETY: the attribute object is initialized by pthread_getattr_np
    // before it is read and destroyed once; getrlimit and the gettid
    // syscall only write the locals passed to them.
    unsafe {
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
            return None;
        }
        let mut addr: *mut libc::c_void = std::ptr::null_mut();
        let mut size: libc::size_t = 0;
        let r = libc::pthread_attr_getstack(&attr, &mut addr, &mut size);
        libc::pthread_attr_destroy(&mut attr);
        if r != 0 || addr.is_null() {
            return None;
        }
        let main = libc::syscall(libc::SYS_gettid) as libc::pid_t == libc::getpid();
        if !main {
            return Some(addr as usize);
        }
        let mut lim: libc::rlimit = std::mem::zeroed();
        let grow = if libc::getrlimit(libc::RLIMIT_STACK, &mut lim) == 0
            && lim.rlim_cur != libc::RLIM_INFINITY
        {
            lim.rlim_cur as usize
        } else {
            8 << 20
        };
        let top = addr as usize + size;
        top.checked_sub(grow.max(size))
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

const OVERFLOW_MSG: &[u8] = b"panic: stack overflow\n";

/// Bytes of the alternate signal stack the fault handler runs on.
#[cfg(unix)]
const ALT_STACK: usize = 64 * 1024;

/// Reports a stack overflow the entry check could not see (a frame larger
/// than [`MARGIN`], or deep recursion inside the runtime) as the check
/// would, without a trace: a fault inside the main stack's guard region
/// prints `panic: stack overflow` and exits with 101. Any other fault keeps
/// its default behavior.
#[cfg(unix)]
pub fn install_guard() {
    // SAFETY: the alternate stack is leaked, so it outlives every signal
    // that may run on it; sigaction is given a fully initialized struct.
    unsafe {
        let stack = Box::leak(vec![0u8; ALT_STACK].into_boxed_slice());
        let ss = libc::stack_t {
            ss_sp: stack.as_mut_ptr().cast(),
            ss_flags: 0,
            ss_size: ALT_STACK,
        };
        if libc::sigaltstack(&ss, std::ptr::null_mut()) != 0 {
            return;
        }
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_fault as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(libc::SIGSEGV, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGBUS, &sa, std::ptr::null_mut());
    }
}

#[cfg(unix)]
extern "C" fn on_fault(sig: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    use std::sync::atomic::Ordering;
    // SAFETY: the kernel passes a valid siginfo_t; write, _exit, signal and
    // the atomic load are async-signal-safe.
    unsafe {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let addr = (*info).si_addr() as usize;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let addr = (*info).si_addr as usize;
        let lim = LIMIT.load(Ordering::Relaxed);
        // The guard region: below the limit, down to a megabyte under the
        // lowest stack address (guard pages and frames that skipped them).
        if lim != 0 && addr < lim && addr >= (lim - MARGIN).saturating_sub(1 << 20) {
            libc::write(2, OVERFLOW_MSG.as_ptr().cast(), OVERFLOW_MSG.len());
            libc::_exit(101);
        }
        // Not ours: fault again with the default action.
        libc::signal(sig, libc::SIG_DFL);
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct ExceptionRecord {
        pub code: u32,
    }

    #[repr(C)]
    pub struct ExceptionPointers {
        pub record: *const ExceptionRecord,
        pub context: *mut c_void,
    }

    pub type Handler = unsafe extern "system" fn(*mut ExceptionPointers) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn AddVectoredExceptionHandler(first: u32, h: Handler) -> *mut c_void;
        pub fn GetStdHandle(n: u32) -> *mut c_void;
        pub fn WriteFile(
            h: *mut c_void,
            buf: *const u8,
            n: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        pub fn ExitProcess(code: u32) -> !;
    }

    pub const EXCEPTION_STACK_OVERFLOW: u32 = 0xC000_00FD;
    pub const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    pub const CONTINUE_SEARCH: i32 = 0;
}

/// Windows counterpart of the Unix fault handler: a stack overflow
/// exception prints `panic: stack overflow` and exits with 101.
#[cfg(windows)]
pub fn install_guard() {
    unsafe extern "system" fn on_exception(p: *mut win::ExceptionPointers) -> i32 {
        // SAFETY: Windows passes valid exception pointers; the handler only
        // writes a constant to standard error and exits.
        unsafe {
            if (*(*p).record).code == win::EXCEPTION_STACK_OVERFLOW {
                let mut n = 0u32;
                let h = win::GetStdHandle(win::STD_ERROR_HANDLE);
                win::WriteFile(
                    h,
                    OVERFLOW_MSG.as_ptr(),
                    OVERFLOW_MSG.len() as u32,
                    &mut n,
                    std::ptr::null_mut(),
                );
                win::ExitProcess(101);
            }
        }
        win::CONTINUE_SEARCH
    }
    // SAFETY: registers a handler with the signature Windows expects.
    unsafe {
        win::AddVectoredExceptionHandler(1, on_exception);
    }
}

#[cfg(not(any(unix, windows)))]
pub fn install_guard() {}
