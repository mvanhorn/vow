//! Per-runtime network poller (KTD8): epoll on Linux, kqueue on macOS, IOCP
//! (AFD) on Windows, through the `polling` crate.
//!
//! Registrations are one-shot: after a socket reports readiness it must be
//! re-armed with `vow_poller_modify` before it reports again. That matches a
//! scheduler that registers interest when a task parks and wakes the task on
//! the first event. `vow_poller_notify` wakes a thread blocked in
//! `vow_poller_wait` from any thread, which is how cancellation and newly
//! runnable tasks interrupt an idle worker.
//!
//! Events the OS reports beyond the caller's `cap` are kept in the poller and
//! returned by the next `vow_poller_wait` without blocking, so a one-shot
//! readiness is never lost. An event can therefore arrive for a socket that
//! was deleted after the OS reported it; the scheduler ignores keys it no
//! longer knows.
//!
//! A poller is shared between threads: every function borrows it shared, and
//! the event buffers sit behind a mutex.

use crate::buf::{free_handle, into_handle, need, put, shared, tri, tri_io};
use crate::error::{io_status, status, VowStatus, VOW_E_INVALID_INPUT, VOW_OK};
use polling::{Event, Events, Poller};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

pub const VOW_POLL_READ: u32 = 1;
pub const VOW_POLL_WRITE: u32 = 2;

/// One readiness event out of `vow_poller_wait`.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct VowPollEvent {
    pub key: u64,
    pub readable: u8,
    pub writable: u8,
}

pub struct VowPoller {
    poller: Poller,
    state: Mutex<WaitState>,
}

struct WaitState {
    events: Events,
    /// Reported by the OS but not yet handed to a caller.
    pending: VecDeque<VowPollEvent>,
}

fn event(key: u64, interest: u32) -> Event {
    let key = key as usize;
    match (
        interest & VOW_POLL_READ != 0,
        interest & VOW_POLL_WRITE != 0,
    ) {
        (true, true) => Event::all(key),
        (true, false) => Event::readable(key),
        (false, true) => Event::writable(key),
        (false, false) => Event::none(key),
    }
}

#[no_mangle]
pub unsafe extern "C" fn vow_poller_new(out: *mut *mut VowPoller) -> VowStatus {
    tri!(need(out));
    let poller = tri_io!(Poller::new());
    put(
        out,
        into_handle(VowPoller {
            poller,
            state: Mutex::new(WaitState {
                events: Events::new(),
                pending: VecDeque::new(),
            }),
        }),
    );
    VOW_OK
}

/// Registers a raw socket (from `vow_tcp_raw` and friends) under `key`. The
/// socket must stay open until `vow_poller_delete`.
#[no_mangle]
pub unsafe extern "C" fn vow_poller_add(
    p: *mut VowPoller,
    raw: u64,
    key: u64,
    interest: u32,
) -> VowStatus {
    let p = tri!(shared(p));
    io_status(p.poller.add(raw_source(raw), event(key, interest)))
}

/// Re-arms a registered socket with a new key and interest.
#[no_mangle]
pub unsafe extern "C" fn vow_poller_modify(
    p: *mut VowPoller,
    raw: u64,
    key: u64,
    interest: u32,
) -> VowStatus {
    let p = tri!(shared(p));
    io_status(p.poller.modify(borrowed(raw), event(key, interest)))
}

#[no_mangle]
pub unsafe extern "C" fn vow_poller_delete(p: *mut VowPoller, raw: u64) -> VowStatus {
    let p = tri!(shared(p));
    io_status(p.poller.delete(borrowed(raw)))
}

/// Waits for events, up to `timeout_ms` (`< 0` waits until an event or a
/// notify). Writes up to `cap` (at least 1) events to `out` and their count
/// to `*n`. Events left over from an earlier wait are returned first, without
/// blocking. A wake from `vow_poller_notify` returns with `*n == 0`.
#[no_mangle]
pub unsafe extern "C" fn vow_poller_wait(
    p: *mut VowPoller,
    timeout_ms: i64,
    out: *mut VowPollEvent,
    cap: usize,
    n: *mut usize,
) -> VowStatus {
    tri!(need(n));
    tri!(need(out));
    if cap == 0 {
        return status(VOW_E_INVALID_INPUT);
    }
    let p = tri!(shared(p));
    let mut st = p.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.pending.is_empty() {
        let WaitState { events, pending } = &mut *st;
        events.clear();
        let t = (timeout_ms >= 0).then(|| Duration::from_millis(timeout_ms as u64));
        tri_io!(p.poller.wait(events, t));
        pending.extend(events.iter().map(|ev| VowPollEvent {
            key: ev.key as u64,
            readable: ev.readable as u8,
            writable: ev.writable as u8,
        }));
    }
    let mut count = 0;
    while count < cap {
        let Some(ev) = st.pending.pop_front() else {
            break;
        };
        out.add(count).write(ev);
        count += 1;
    }
    put(n, count);
    VOW_OK
}

/// Wakes one thread blocked in `vow_poller_wait`. Safe from any thread.
#[no_mangle]
pub unsafe extern "C" fn vow_poller_notify(p: *mut VowPoller) -> VowStatus {
    let p = tri!(shared(p));
    io_status(p.poller.notify())
}

#[no_mangle]
pub unsafe extern "C" fn vow_poller_free(p: *mut VowPoller) {
    free_handle(p);
}

#[cfg(unix)]
fn raw_source(raw: u64) -> std::os::fd::RawFd {
    raw as std::os::fd::RawFd
}

#[cfg(unix)]
unsafe fn borrowed<'a>(raw: u64) -> std::os::fd::BorrowedFd<'a> {
    std::os::fd::BorrowedFd::borrow_raw(raw as std::os::fd::RawFd)
}

#[cfg(windows)]
fn raw_source(raw: u64) -> std::os::windows::io::RawSocket {
    raw
}

#[cfg(windows)]
unsafe fn borrowed<'a>(raw: u64) -> std::os::windows::io::BorrowedSocket<'a> {
    std::os::windows::io::BorrowedSocket::borrow_raw(raw)
}
