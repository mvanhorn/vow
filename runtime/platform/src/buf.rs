//! Byte buffers and borrowed strings that cross the C ABI.

use crate::error::{status, VowStatus, VOW_E_INVALID_INPUT};
use std::ptr;

/// A borrowed run of bytes: `(ptr, len)`. `ptr` may be null when `len` is 0.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VowStr {
    pub ptr: *const u8,
    pub len: usize,
}

/// An owned byte buffer allocated by the platform layer. The caller releases
/// it with `vow_buf_free`. An empty buffer has a null `ptr`.
#[repr(C)]
#[derive(Debug)]
pub struct VowBuf {
    pub ptr: *mut u8,
    pub len: usize,
    pub cap: usize,
}

impl VowBuf {
    pub const EMPTY: VowBuf = VowBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    };

    pub fn from_vec(v: Vec<u8>) -> VowBuf {
        if v.capacity() == 0 {
            return VowBuf::EMPTY;
        }
        let mut v = std::mem::ManuallyDrop::new(v);
        VowBuf {
            ptr: v.as_mut_ptr(),
            len: v.len(),
            cap: v.capacity(),
        }
    }

    /// Takes the bytes back as a `Vec`.
    ///
    /// # Safety
    /// `self` must have come from [`VowBuf::from_vec`] and not been freed.
    pub unsafe fn into_vec(self) -> Vec<u8> {
        if self.ptr.is_null() {
            Vec::new()
        } else {
            Vec::from_raw_parts(self.ptr, self.len, self.cap)
        }
    }

    /// The bytes as a slice.
    ///
    /// # Safety
    /// `self` must be a live buffer from this library.
    pub unsafe fn as_slice(&self) -> &[u8] {
        if self.ptr.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(self.ptr, self.len)
        }
    }
}

/// Releases a buffer returned by the platform layer. Freeing an empty buffer
/// is a no-op.
#[no_mangle]
pub unsafe extern "C" fn vow_buf_free(buf: VowBuf) {
    drop(buf.into_vec());
}

/// Borrows `(p, len)` as bytes. Every pointer-and-length pair that crosses
/// the ABI goes through here (or [`slice_mut`]): a null pointer with a
/// nonzero length, or a length above `isize::MAX`, is `VOW_E_INVALID_INPUT`.
#[doc(hidden)]
pub unsafe fn slice<'a>(p: *const u8, len: usize) -> Result<&'a [u8], VowStatus> {
    if len == 0 {
        return Ok(&[]);
    }
    if p.is_null() || len > isize::MAX as usize {
        return Err(status(VOW_E_INVALID_INPUT));
    }
    Ok(std::slice::from_raw_parts(p, len))
}

/// Mutable counterpart of [`slice`], for destination buffers.
#[doc(hidden)]
pub unsafe fn slice_mut<'a>(p: *mut u8, len: usize) -> Result<&'a mut [u8], VowStatus> {
    if len == 0 {
        return Ok(&mut []);
    }
    if p.is_null() || len > isize::MAX as usize {
        return Err(status(VOW_E_INVALID_INPUT));
    }
    Ok(std::slice::from_raw_parts_mut(p, len))
}

/// Borrows `(p, len)` as UTF-8, or returns `VOW_E_INVALID_INPUT`.
#[doc(hidden)]
pub unsafe fn utf8<'a>(p: *const u8, len: usize) -> Result<&'a str, VowStatus> {
    std::str::from_utf8(slice(p, len)?).map_err(|_| status(VOW_E_INVALID_INPUT))
}

/// Checks a required out pointer before any resource is acquired, so a null
/// output never leaks a handle or buffer.
#[doc(hidden)]
pub fn need<T>(out: *mut T) -> Result<(), VowStatus> {
    if out.is_null() {
        Err(status(VOW_E_INVALID_INPUT))
    } else {
        Ok(())
    }
}

/// Writes `v` into `*out` if `out` is not null. For required outputs, check
/// with [`need`] first.
#[doc(hidden)]
pub unsafe fn put<T>(out: *mut T, v: T) {
    if !out.is_null() {
        out.write(v);
    }
}

/// Early-returns the status from a `Result<T, VowStatus>`.
#[doc(hidden)]
#[macro_export]
macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(code) => return code,
        }
    };
}
pub(crate) use crate::tri;

/// Early-returns the mapped status from an `io::Result<T>`.
macro_rules! tri_io {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return $crate::error::from_io(&e),
        }
    };
}
pub(crate) use tri_io;

/// Boxes a value as an opaque handle.
#[doc(hidden)]
pub fn into_handle<T>(v: T) -> *mut T {
    Box::into_raw(Box::new(v))
}

/// Borrows a handle that only its owner uses (one task at a time), or
/// returns `VOW_E_INVALID_INPUT` for null.
#[doc(hidden)]
pub unsafe fn handle<'a, T>(h: *mut T) -> Result<&'a mut T, VowStatus> {
    h.as_mut().ok_or_else(|| status(VOW_E_INVALID_INPUT))
}

/// Borrows a handle shared between threads (poller, parker, sockets). These
/// types synchronize internally, so only a shared reference is ever made.
pub(crate) unsafe fn shared<'a, T>(h: *const T) -> Result<&'a T, VowStatus> {
    h.as_ref().ok_or_else(|| status(VOW_E_INVALID_INPUT))
}

/// Drops a handle created by [`into_handle`]. Null is a no-op.
#[doc(hidden)]
pub unsafe fn free_handle<T>(h: *mut T) {
    if !h.is_null() {
        drop(Box::from_raw(h));
    }
}
