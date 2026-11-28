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

pub use vow_platform_core::*;
pub mod tls;
