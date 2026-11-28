//! Status codes and the per-thread last OS error.

use std::cell::Cell;
use std::io;

/// Result of a fallible platform call: `VOW_OK` or one of the `VOW_E_*` codes.
pub type VowStatus = i32;

pub const VOW_OK: VowStatus = 0;
// Codes 1 to 9 mirror the standard library's `ErrorKind` enum (spec 15), in
// declaration order, so the standard library can map them one to one.
pub const VOW_E_NOT_FOUND: VowStatus = 1;
pub const VOW_E_PERMISSION_DENIED: VowStatus = 2;
pub const VOW_E_ALREADY_EXISTS: VowStatus = 3;
pub const VOW_E_INVALID_INPUT: VowStatus = 4;
pub const VOW_E_TIMED_OUT: VowStatus = 5;
pub const VOW_E_CONNECTION_REFUSED: VowStatus = 6;
pub const VOW_E_INTERRUPTED: VowStatus = 7;
pub const VOW_E_CANCELLED: VowStatus = 8;
pub const VOW_E_OTHER: VowStatus = 9;
/// A non-blocking operation could not complete now. Internal to the runtime:
/// the scheduler parks the task on the poller and retries, so Vow programs
/// never see this code.
pub const VOW_E_WOULD_BLOCK: VowStatus = 10;
/// The peer closed the connection or the stream ended where data was required.
pub const VOW_E_CLOSED: VowStatus = 11;

thread_local! {
    static LAST_OS_ERROR: Cell<i32> = const { Cell::new(0) };
}

/// Raw OS error code (`errno` or `GetLastError`/WSA code) of the most recent
/// failed call on this thread, or 0 if that failure had no OS code.
#[no_mangle]
pub extern "C" fn vow_last_os_error() -> i32 {
    LAST_OS_ERROR.with(|c| c.get())
}

#[doc(hidden)]
pub fn set_os_error(code: i32) {
    LAST_OS_ERROR.with(|c| c.set(code));
}

/// Maps an `io::Error` to a status and records its OS code.
#[doc(hidden)]
pub fn from_io(e: &io::Error) -> VowStatus {
    set_os_error(e.raw_os_error().unwrap_or(0));
    use io::ErrorKind as K;
    match e.kind() {
        K::NotFound => VOW_E_NOT_FOUND,
        K::PermissionDenied => VOW_E_PERMISSION_DENIED,
        K::AlreadyExists => VOW_E_ALREADY_EXISTS,
        K::InvalidInput | K::InvalidData => VOW_E_INVALID_INPUT,
        K::TimedOut => VOW_E_TIMED_OUT,
        K::ConnectionRefused => VOW_E_CONNECTION_REFUSED,
        K::Interrupted => VOW_E_INTERRUPTED,
        K::WouldBlock => VOW_E_WOULD_BLOCK,
        K::UnexpectedEof
        | K::BrokenPipe
        | K::ConnectionReset
        | K::ConnectionAborted
        | K::NotConnected => VOW_E_CLOSED,
        _ => VOW_E_OTHER,
    }
}

/// A status with no OS error behind it.
#[doc(hidden)]
pub fn status(code: VowStatus) -> VowStatus {
    set_os_error(0);
    code
}

/// Turns an `io::Result<()>` into a status.
#[doc(hidden)]
pub fn io_status(r: io::Result<()>) -> VowStatus {
    match r {
        Ok(()) => VOW_OK,
        Err(e) => from_io(&e),
    }
}
