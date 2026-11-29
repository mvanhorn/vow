//! Reference-counted heap cells (spec 3.12, plan KTD4).
//!
//! A cell is a 16-byte header followed by a 16-byte-aligned payload:
//!
//! | Offset | Size | Field      |
//! | ------ | ---- | ---------- |
//! | 0      | 4    | `rc`       |
//! | 4      | 4    | `reserved` |
//! | 8      | 8    | `type`     |
//!
//! `rc > 0` is a local cell with count `rc`, `rc < 0` a shared cell with count
//! `-rc`, and `rc == 0` an immortal (static) cell that counting never touches.
//! The transitions follow the table in spec 3.12 exactly:
//!
//! - dup: local is a plain store of `rc + 1`; shared is a checked
//!   compare-and-swap loop from `rc` to `rc - 1` (away from zero). Both trap
//!   with `reference count overflow` instead of passing 2,147,483,647.
//! - drop: local is a plain store of `rc - 1`, releasing at zero; shared is
//!   an atomic add of `+1` (toward zero) with release ordering, releasing
//!   after an acquire fence when the old value was `-1`.
//! - is unique: local `rc == 1`; shared an acquire read of `rc == -1`.
//!
//! Every probe that picks the local, shared or immortal path is a relaxed
//! atomic load. Local updates are relaxed atomic stores, which compile to the
//! same plain stores the spec describes and keep Rust's memory model happy.
//!
//! The system allocator tracks allocation sizes. Its block starts at the
//! cell header, and the payload begins 16 bytes later.
//!
//! Releasing a cell and marking a graph shared both walk the children with an
//! explicit work list, so a long chain of cells cannot overflow the stack.
//! Publishing a value to another task (release) and receiving it (acquire) is
//! the transfer's job (channel send, spawn, join), not this module's.

use crate::alloc::vow_panic;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::atomic::{fence, AtomicI32, AtomicU64, Ordering};

/// Payload visitor passed to [`VowCellType::children`].
pub type VowVisit = extern "C" fn(child: *mut VowCell);

/// Per-type descriptor (spec 3.12).
#[repr(C)]
pub struct VowCellType {
    /// Calls `visit` once for each cell pointer held in the payload.
    pub children: Option<extern "C" fn(payload: *mut c_void, visit: VowVisit)>,
    /// Releases non-cell resources the payload owns; may be null.
    pub finalize: Option<extern "C" fn(payload: *mut c_void)>,
}

/// Cell header. The payload follows at offset [`VOW_CELL_HEADER`].
#[repr(C, align(16))]
pub struct VowCell {
    pub rc: AtomicI32,
    /// Zero; generated code neither reads nor writes it.
    pub reserved: u32,
    pub ty: *const VowCellType,
}

pub const VOW_CELL_HEADER: usize = 16;
// malloc on each supported 64-bit target aligns blocks of at least 16 bytes
// to 16 bytes. Use its matching unsized free for these cells.
extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(block: *mut c_void);
}

const _: () = assert!(std::mem::size_of::<VowCell>() == VOW_CELL_HEADER);
const _: () = assert!(std::mem::align_of::<VowCell>() == 16);

static LIVE: AtomicU64 = AtomicU64::new(0);

/// Payload pointer of a cell.
#[inline]
pub fn payload(c: *mut VowCell) -> *mut c_void {
    // SAFETY: the payload directly follows the 16-byte header.
    unsafe { c.cast::<u8>().add(VOW_CELL_HEADER).cast() }
}

/// A new local cell with `rc = 1` and an uninitialized payload of `size`
/// bytes. Never returns null: a size the allocator cannot satisfy panics with
/// `out of memory`.
#[no_mangle]
pub extern "C" fn vow_rt_alloc(ty: *const VowCellType, size: u64) -> *mut VowCell {
    let bytes = usize::try_from(size)
        .ok()
        .and_then(|n| n.checked_add(VOW_CELL_HEADER))
        .filter(|&n| n <= isize::MAX as usize)
        .unwrap_or_else(|| vow_panic("out of memory"));
    // SAFETY: bytes includes the complete header, even for an empty payload.
    let c = unsafe { malloc(bytes) }.cast::<VowCell>();
    if c.is_null() {
        vow_panic("out of memory");
    }
    // SAFETY: malloc returned suitably aligned storage for the header and payload.
    unsafe {
        c.write(VowCell {
            rc: AtomicI32::new(1),
            reserved: 0,
            ty,
        });
        LIVE.fetch_add(1, Ordering::Relaxed);
        c
    }
}

/// Adds one reference.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_dup(c: *mut VowCell) {
    let rc = &(*c).rc;
    let cur = rc.load(Ordering::Relaxed);
    if cur > 0 {
        if cur == i32::MAX {
            vow_panic("reference count overflow");
        }
        rc.store(cur + 1, Ordering::Relaxed);
    } else if cur < 0 {
        shared_dup(rc, cur);
    }
}

#[cold]
fn shared_dup(rc: &AtomicI32, mut cur: i32) {
    loop {
        // Count is -cur; the largest representable count is i32::MAX.
        if cur == -i32::MAX {
            vow_panic("reference count overflow");
        }
        match rc.compare_exchange_weak(cur, cur - 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(now) => cur = now,
        }
    }
}

/// Drops one reference. At zero: drop every child, finalize, free.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_drop(c: *mut VowCell) {
    if release_one(c) {
        destroy(c);
    }
}

/// Decrements; true when the count reached zero and the caller must destroy.
#[inline]
unsafe fn release_one(c: *mut VowCell) -> bool {
    let rc = &(*c).rc;
    let cur = rc.load(Ordering::Relaxed);
    if cur > 0 {
        if cur == 1 {
            // The count reaches zero before finalization starts, so a
            // finalizer that looks at (or dups and drops) its own dying cell
            // sees an inert count instead of a live one.
            rc.store(0, Ordering::Relaxed);
            return true;
        }
        rc.store(cur - 1, Ordering::Relaxed);
        false
    } else if cur < 0 {
        // Toward zero. Only a holder of a reference gets here, so the cell
        // cannot be immortal or concurrently freed.
        if rc.fetch_add(1, Ordering::Release) == -1 {
            fence(Ordering::Acquire);
            return true;
        }
        false
    } else {
        false
    }
}

/// A work-list entry tagged in the low bits of a 16-byte-aligned pointer.
/// Release processes a zero-count cell. Drop still owns one child reference.
/// Free releases the storage after its descendants have been processed.
#[derive(Clone, Copy)]
struct Frame(usize);

impl Frame {
    const FREE: usize = 1;
    const DROP: usize = 2;

    fn release(c: *mut VowCell) -> Frame {
        Frame(c as usize)
    }
    fn free(c: *mut VowCell) -> Frame {
        Frame(c as usize | Self::FREE)
    }
    fn drop_ref(c: *mut VowCell) -> Frame {
        Frame(c as usize | Self::DROP)
    }
}

thread_local! {
    static WORK: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static DRAINING: Cell<bool> = const { Cell::new(false) };
    static MARK: RefCell<Vec<*mut VowCell>> = const { RefCell::new(Vec::new()) };
}

extern "C" fn drop_child(child: *mut VowCell) {
    // SAFETY: `children` reports cells the dying payload owned a reference to.
    if unsafe { release_one(child) } {
        WORK.with(|w| w.borrow_mut().push(Frame::release(child)));
    }
}

extern "C" fn defer_child(child: *mut VowCell) {
    WORK.with(|w| w.borrow_mut().push(Frame::drop_ref(child)));
}

/// Releases a cell whose count reached zero: finalize it, drop its children,
/// and free it. The work list is a stack, and each cell's free frame sits
/// below the frames of its children, so every descendant is finalized and
/// freed before the parent's memory goes away, and a deep chain needs no
/// native stack.
unsafe fn destroy(c: *mut VowCell) {
    // A leaf with no finalizer can be freed without starting a graph traversal.
    // During a traversal, preserve the ordering of deferred releases.
    if (*c)
        .ty
        .as_ref()
        .is_none_or(|ty| ty.children.is_none() && ty.finalize.is_none())
        && !DRAINING.with(Cell::get)
    {
        free_cell(c);
        return;
    }
    WORK.with(|w| w.borrow_mut().push(Frame::release(c)));
    if DRAINING.with(|d| d.replace(true)) {
        // An outer drop on this thread is already draining the work list.
        return;
    }
    while let Some(Frame(f)) = WORK.with(|w| w.borrow_mut().pop()) {
        let tag = f & 3;
        let c = (f & !3) as *mut VowCell;
        if tag == Frame::FREE {
            free_cell(c);
            continue;
        }
        if tag == Frame::DROP && !release_one(c) {
            continue;
        }
        WORK.with(|w| w.borrow_mut().push(Frame::free(c)));
        if let Some(ty) = (*c).ty.as_ref() {
            // A finalizer may inspect or retain a child and may free the
            // buffer containing its pointer. Collect those references first,
            // then decrement them after the finalizer returns (spec 3.12).
            if let Some(children) = ty.children {
                children(
                    payload(c),
                    if ty.finalize.is_some() {
                        defer_child
                    } else {
                        drop_child
                    },
                );
            }
            if let Some(fin) = ty.finalize {
                fin(payload(c));
            }
        }
    }
    DRAINING.with(|d| d.set(false));
}

unsafe fn free_cell(c: *mut VowCell) {
    // The header is the original allocation pointer. Immortal cells never reach zero.
    free(c.cast());
    LIVE.fetch_sub(1, Ordering::Relaxed);
}

/// 1 when the caller's counted reference is the only one, so it may write
/// the payload or reuse the cell in place; 0 otherwise and for immortal cells.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_is_unique(c: *const VowCell) -> u32 {
    match (*c).rc.load(Ordering::Relaxed) {
        1 => 1,
        -1 => {
            // Acquire read for the shared case: pairs with the release drops
            // of the other tasks' references, so their writes are visible
            // before an in-place write.
            fence(Ordering::Acquire);
            1
        }
        _ => 0,
    }
}

/// 1 when the cell is shared (`rc < 0`). A relaxed probe; generated code
/// calls it before a store into a payload to apply the store rule.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_is_shared(c: *const VowCell) -> u32 {
    ((*c).rc.load(Ordering::Relaxed) < 0) as u32
}

extern "C" fn mark_child(child: *mut VowCell) {
    MARK.with(|m| m.borrow_mut().push(child));
}

/// Marks the cell and every local cell reachable from it shared, by negating
/// each local `rc`. Called by the only task that can reach those cells: on a
/// value before it crosses to another task, and on a cell before it is
/// stored into a shared cell (the store rule). Shared and immortal cells are
/// skipped with everything below them, which the 3.12 invariant makes safe.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_mark_shared(c: *mut VowCell) {
    let base = MARK.with(|m| {
        let mut m = m.borrow_mut();
        m.push(c);
        m.len() - 1
    });
    loop {
        let next = MARK.with(|m| {
            let mut m = m.borrow_mut();
            if m.len() > base {
                m.pop()
            } else {
                None
            }
        });
        let Some(c) = next else { break };
        let rc = &(*c).rc;
        let cur = rc.load(Ordering::Relaxed);
        if cur <= 0 {
            continue;
        }
        rc.store(-cur, Ordering::Relaxed);
        if let Some(children) = (*c).ty.as_ref().and_then(|t| t.children) {
            children(payload(c), mark_child);
        }
    }
}

/// Frees a cell's memory without touching its count, payload or children.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_free(c: *mut VowCell) {
    if !c.is_null() {
        free_cell(c);
    }
}

/// Number of cells allocated and not yet freed, process-wide. The leak
/// checker reads it at exit.
#[no_mangle]
pub extern "C" fn vow_rt_live_cells() -> u64 {
    LIVE.load(Ordering::Relaxed)
}
