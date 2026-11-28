//! Runtime operations independent of TLS. Keeping these objects in a separate
//! crate lets the native linker extract them without pulling in cryptography.
#![allow(clippy::missing_safety_doc)]

pub mod alloc;
pub mod blocking;
pub mod buf;
pub mod coro;
pub mod env;
pub mod error;
pub mod fs;
pub mod net;
pub mod poll;
pub mod proc;
pub mod rc;
pub mod stack;
pub mod support;
pub mod thread;
pub mod time;

pub use buf::{VowBuf, VowStr};
pub use error::{vow_last_os_error, VowStatus};

/// Version of the platform C ABI. Bumped whenever an exported signature or a
/// layout in `vow_platform.h` changes incompatibly.
pub const VOW_PLATFORM_ABI_VERSION: u32 = 3;

/// Returns [`VOW_PLATFORM_ABI_VERSION`], so the compiler can check that a
/// shipped library matches the header it was built against.
#[no_mangle]
pub extern "C" fn vow_platform_abi_version() -> u32 {
    VOW_PLATFORM_ABI_VERSION
}

/// Runtime start-up. Generated `main` calls it once, before any other
/// platform function.
///
/// On Unix it ignores `SIGPIPE`, so writing to a socket or pipe whose reader
/// has gone returns `VOW_E_CLOSED` instead of killing the process. Rust
/// programs get this from Rust's own start-up; a staticlib linked into a C or
/// Vow `main` does not, hence this call. It also fixes the monotonic clock's
/// origin.
///
/// It also records the lowest address the main thread's stack may grow to,
/// less a margin, in `vow_rt_stack_limit`: compiled functions compare the
/// stack pointer with it on entry and panic with `stack overflow` below it.
#[no_mangle]
pub extern "C" fn vow_rt_init() {
    #[cfg(unix)]
    // SAFETY: setting a signal's disposition to ignore is async-signal-safe
    // and has no handler to race with.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    if let Some(low) = stack::lowest() {
        stack::LIMIT.store(low + stack::MARGIN, std::sync::atomic::Ordering::Relaxed);
    }
    stack::install_guard();
    time::vow_time_monotonic_ns();
}
