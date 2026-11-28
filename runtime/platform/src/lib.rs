//! Vow runtime platform layer.
//!
//! A Rust `staticlib`, built with `panic=abort`, that the Vow standard library
//! and compiled programs call through a small C ABI (plan KTD7). It wraps what
//! the Rust standard library already does correctly on every operating system:
//! files, sockets, threads, time, processes and the environment, plus TLS
//! through `rustls`. It also hosts the primitives the task scheduler (U19)
//! builds on: stackful coroutines, a network poller, parkers, and hooks that
//! let the scheduler hand off an OS thread around a blocking call (KTD8).
//!
//! The C declarations live in `include/vow_platform.h`, which is the contract.
//! Every exported function is `extern "C"` and `#[no_mangle]`.
//!
//! Conventions shared by every function:
//!
//! - Fallible functions return a [`VowStatus`]: `0` on success, otherwise one of
//!   the `VOW_E_*` codes, which follow the standard library's `ErrorKind`
//!   (spec 15). The raw OS error code of the last failure on the calling
//!   thread is available from [`vow_last_os_error`].
//! - No function panics on bad input or on an operating-system failure; such
//!   cases come back as an error status. A panic inside the platform layer is
//!   a bug and aborts the process.
//! - Strings passed in are `(pointer, length)` pairs of UTF-8 bytes and are
//!   borrowed for the duration of the call. Bytes handed back are a
//!   [`VowBuf`] owned by the caller and released with [`buf::vow_buf_free`].
//! - Handles are opaque pointers, released with the matching `*_close` or
//!   `*_free` function exactly once.
//!
//! # Safety
//!
//! Every exported function that takes a pointer is `unsafe`: the caller must
//! pass pointers that are valid for the stated length and handles obtained
//! from this library and not yet released. The header states the contract
//! for each function; the Rust items repeat it only where it adds something.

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
pub mod sched;
pub mod stack;
pub mod support;
pub mod thread;
pub mod time;
pub mod tls;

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
