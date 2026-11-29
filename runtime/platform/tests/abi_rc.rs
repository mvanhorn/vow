//! Reference-count cells (spec 3.12) through the C ABI: the transition table,
//! release of children and handles, mark-shared, the store rule, overflow,
//! and the atomic versus non-atomic stress test.

#![allow(improper_ctypes)]

mod common;

use common::{child_mode, run_child};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Barrier, Mutex};
use vow_platform as _;
use vow_platform::rc::{VowCell, VowCellType};

extern "C" {
    fn vow_rt_alloc(ty: *const VowCellType, size: u64) -> *mut VowCell;
    fn vow_rt_dup(cell: *mut VowCell);
    fn vow_rt_drop(cell: *mut VowCell);
    fn vow_rt_is_unique(cell: *const VowCell) -> u32;
    fn vow_rt_is_shared(cell: *const VowCell) -> u32;
    fn vow_rt_mark_shared(cell: *mut VowCell);
    fn vow_rt_free(cell: *mut VowCell);
    fn vow_rt_live_cells() -> u64;
}

/// Tests in this file count live cells, which is process-wide.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn rc(c: *mut VowCell) -> i32 {
    unsafe { (*c).rc.load(Ordering::SeqCst) }
}

fn set_rc(c: *mut VowCell, v: i32) {
    unsafe { (*c).rc.store(v, Ordering::SeqCst) }
}

fn payload<T>(c: *mut VowCell) -> *mut T {
    vow_platform::rc::payload(c).cast()
}

// A leaf type with no children and no finalizer.
static LEAF: VowCellType = VowCellType {
    children: None,
    finalize: None,
};

// A node holding up to two child pointers in its payload.
extern "C" fn node_children(p: *mut c_void, visit: extern "C" fn(*mut VowCell)) {
    let kids = p.cast::<[*mut VowCell; 2]>();
    for k in unsafe { *kids } {
        if !k.is_null() {
            visit(k);
        }
    }
}
static NODE: VowCellType = VowCellType {
    children: Some(node_children),
    finalize: None,
};

fn node(a: *mut VowCell, b: *mut VowCell) -> *mut VowCell {
    let c = unsafe { vow_rt_alloc(&NODE, 16) };
    unsafe { payload::<[*mut VowCell; 2]>(c).write([a, b]) };
    c
}

fn leaf() -> *mut VowCell {
    unsafe { vow_rt_alloc(&LEAF, 8) }
}

// A handle-like type whose finalizer counts calls.
static FINALIZED: AtomicUsize = AtomicUsize::new(0);
extern "C" fn count_finalize(_p: *mut c_void) {
    FINALIZED.fetch_add(1, Ordering::SeqCst);
}
static HANDLE: VowCellType = VowCellType {
    children: None,
    finalize: Some(count_finalize),
};

#[test]
fn header_layout() {
    let _g = serial();
    assert_eq!(std::mem::size_of::<VowCell>(), 16);
    let c = leaf();
    assert_eq!(c as usize % 16, 0, "header is 16-byte aligned");
    assert_eq!(payload::<u8>(c) as usize - c as usize, 16);
    let raw = c.cast::<u8>();
    unsafe {
        assert_eq!(raw.cast::<i32>().read(), 1, "rc at offset 0 starts at 1");
        assert_eq!(raw.add(4).cast::<u32>().read(), 0, "reserved word is zero");
        assert_eq!(
            raw.add(8).cast::<*const VowCellType>().read(),
            &LEAF as *const _,
            "type at offset 8"
        );
        vow_rt_drop(c);
    }
}

#[test]
fn local_transitions() {
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() };
    let c = leaf();
    unsafe {
        assert_eq!(vow_rt_is_unique(c), 1);
        assert_eq!(vow_rt_is_shared(c), 0);
        vow_rt_dup(c);
        assert_eq!(rc(c), 2, "local dup is rc + 1");
        assert_eq!(vow_rt_is_unique(c), 0);
        vow_rt_drop(c);
        assert_eq!(rc(c), 1, "local drop is rc - 1");
        assert_eq!(vow_rt_is_unique(c), 1);
        vow_rt_drop(c);
        assert_eq!(vow_rt_live_cells(), base, "drop at one frees");
    }
}

#[test]
fn shared_transitions() {
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() };
    let c = leaf();
    unsafe {
        vow_rt_dup(c);
        vow_rt_mark_shared(c);
        assert_eq!(rc(c), -2, "marking negates the count");
        assert_eq!(vow_rt_is_shared(c), 1);
        vow_rt_dup(c);
        assert_eq!(rc(c), -3, "shared dup moves away from zero");
        vow_rt_drop(c);
        vow_rt_drop(c);
        assert_eq!(rc(c), -1, "shared drop moves toward zero");
        assert_eq!(vow_rt_is_unique(c), 1, "shared count of one is unique");
        assert_eq!(vow_rt_is_shared(c), 1, "a shared cell never becomes local");
        vow_rt_drop(c);
        assert_eq!(vow_rt_live_cells(), base);
    }
}

#[test]
fn immortal_cells_ignore_counting() {
    let _g = serial();
    // Static data: an immortal cell as generated code would emit it.
    #[repr(C, align(16))]
    struct StaticCell {
        rc: AtomicI32,
        reserved: u32,
        ty: *const VowCellType,
        payload: [u8; 16],
    }
    let mut s = StaticCell {
        rc: AtomicI32::new(0),
        reserved: 0,
        ty: &HANDLE,
        payload: [0; 16],
    };
    let c = (&mut s as *mut StaticCell).cast::<VowCell>();
    let before = FINALIZED.load(Ordering::SeqCst);
    unsafe {
        vow_rt_dup(c);
        vow_rt_drop(c);
        vow_rt_drop(c);
        vow_rt_mark_shared(c);
        assert_eq!(rc(c), 0);
        assert_eq!(vow_rt_is_unique(c), 0, "immortal cells are never unique");
        assert_eq!(vow_rt_is_shared(c), 0);
    }
    assert_eq!(FINALIZED.load(Ordering::SeqCst), before, "never released");
}

#[test]
fn release_finalizes_and_drops_children() {
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() };
    let before = FINALIZED.load(Ordering::SeqCst);
    let h = unsafe { vow_rt_alloc(&HANDLE, 32) };
    let shared_leaf = leaf();
    unsafe { vow_rt_dup(shared_leaf) };
    let n = node(h, shared_leaf);
    unsafe { vow_rt_drop(n) };
    assert_eq!(
        FINALIZED.load(Ordering::SeqCst),
        before + 1,
        "handle finalized"
    );
    assert_eq!(rc(shared_leaf), 1, "child with another owner survives");
    unsafe { vow_rt_drop(shared_leaf) };
    assert_eq!(unsafe { vow_rt_live_cells() }, base);
}

#[test]
fn long_chain_release_does_not_overflow_the_stack() {
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() };
    let mut head = leaf();
    for _ in 0..1_000_000 {
        head = node(head, std::ptr::null_mut());
    }
    unsafe { vow_rt_mark_shared(head) };
    unsafe { vow_rt_drop(head) };
    assert_eq!(unsafe { vow_rt_live_cells() }, base);
}

#[test]
fn mark_shared_marks_reachable_local_cells_only() {
    let _g = serial();
    let a = leaf();
    let b = leaf();
    unsafe { vow_rt_dup(b) };
    let n = node(a, b);
    unsafe { vow_rt_mark_shared(n) };
    assert_eq!(rc(n), -1);
    assert_eq!(rc(a), -1);
    assert_eq!(rc(b), -2, "a cell reachable twice is negated once");
    unsafe {
        vow_rt_drop(b);
        vow_rt_drop(n);
    }
}

#[test]
fn store_rule_marks_before_insert_into_shared_cell() {
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() };
    // A unique shared parent, as after it was sent once and came back.
    let parent = node(std::ptr::null_mut(), std::ptr::null_mut());
    unsafe { vow_rt_mark_shared(parent) };
    assert_eq!(unsafe { vow_rt_is_unique(parent) }, 1);
    // In-place reuse stores a fresh local child into it. Generated code
    // checks is_shared on the parent and marks the child first.
    let child = leaf();
    let grandchild = leaf();
    let child = {
        let c = node(grandchild, std::ptr::null_mut());
        unsafe { vow_rt_drop(child) };
        c
    };
    assert_eq!(unsafe { vow_rt_is_shared(parent) }, 1);
    unsafe { vow_rt_mark_shared(child) };
    unsafe { payload::<[*mut VowCell; 2]>(parent).write([child, std::ptr::null_mut()]) };
    // Sending the parent again skips it (already shared), which is safe only
    // because the child was marked at the store.
    unsafe { vow_rt_mark_shared(parent) };
    assert_eq!(rc(child), -1, "child stored into a shared cell is shared");
    assert_eq!(rc(grandchild), -1, "and so is everything below it");
    // Without the store rule the skip would leave a local child behind.
    let unmarked = leaf();
    unsafe {
        let old = payload::<[*mut VowCell; 2]>(parent).read();
        payload::<[*mut VowCell; 2]>(parent).write([old[0], unmarked]);
        vow_rt_mark_shared(parent);
    }
    assert!(
        rc(unmarked) > 0,
        "mark_shared stops at an already shared cell"
    );
    unsafe { vow_rt_mark_shared(unmarked) };
    unsafe { vow_rt_drop(parent) };
    assert_eq!(unsafe { vow_rt_live_cells() }, base);
}

#[test]
fn free_releases_memory_only() {
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() };
    let before = FINALIZED.load(Ordering::SeqCst);
    let h = unsafe { vow_rt_alloc(&HANDLE, 8) };
    unsafe { vow_rt_free(h) };
    assert_eq!(FINALIZED.load(Ordering::SeqCst), before, "no finalize");
    assert_eq!(unsafe { vow_rt_live_cells() }, base);
}

#[test]
fn payload_size_is_tracked_by_the_allocator() {
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() };
    let mut cells = Vec::new();
    for size in (0..=256).chain([4095, 4096, 4097, 1 << 20]) {
        let c = unsafe { vow_rt_alloc(&LEAF, size) };
        assert_eq!(c as usize % 16, 0, "cell alignment for {size} bytes");
        assert_eq!(payload::<u8>(c) as usize % 16, 0);
        unsafe { std::ptr::write_bytes(payload::<u8>(c), 0xAB, size as usize) };
        cells.push(c);
    }
    for c in cells {
        unsafe { vow_rt_drop(c) };
    }
    assert_eq!(unsafe { vow_rt_live_cells() }, base);
}

fn overflow_child(mode: &str) {
    let c = leaf();
    match mode {
        "local" => {
            set_rc(c, i32::MAX);
            unsafe { vow_rt_dup(c) };
        }
        "shared" => {
            set_rc(c, -i32::MAX);
            unsafe { vow_rt_dup(c) };
        }
        "oom" => {
            unsafe { vow_rt_alloc(&LEAF, u64::MAX) };
        }
        _ => unreachable!(),
    }
    // Reaching here means no trap.
    std::process::exit(0);
}

#[test]
fn overflow_traps_instead_of_saturating() {
    if let Some(mode) = child_mode() {
        overflow_child(&mode);
    }
    for mode in ["local", "shared"] {
        let (code, err) = run_child("overflow_traps_instead_of_saturating", mode);
        assert_eq!(code, 101, "{mode}: stderr was {err}");
        assert!(
            err.contains("panic: reference count overflow"),
            "{mode}: {err}"
        );
    }
    // Counts just below the limit still work.
    let _g = serial();
    let c = leaf();
    set_rc(c, i32::MAX - 1);
    unsafe { vow_rt_dup(c) };
    assert_eq!(rc(c), i32::MAX);
    set_rc(c, -(i32::MAX - 1));
    unsafe { vow_rt_dup(c) };
    assert_eq!(rc(c), -i32::MAX);
    set_rc(c, 1);
    unsafe { vow_rt_drop(c) };
}

#[test]
fn impossible_size_panics_out_of_memory() {
    if let Some(mode) = child_mode() {
        overflow_child(&mode);
    }
    let (code, err) = run_child("impossible_size_panics_out_of_memory", "oom");
    assert_eq!(code, 101, "stderr was {err}");
    assert!(err.contains("panic: out of memory"), "{err}");
}

/// U13: atomic and non-atomic reference count operations agree under a
/// multi-thread stress test. Each thread runs the same dup/drop sequence on
/// its own local cell (non-atomic path) and on one cell shared by all
/// threads (atomic path). Every local count must follow the sequence exactly,
/// and the shared count must equal the sum of the local deviations.
#[test]
fn atomic_and_non_atomic_counts_agree_under_stress() {
    let _g = serial();
    const THREADS: usize = 8;
    const ROUNDS: usize = 200;
    const BURST: usize = 1000;
    let base = unsafe { vow_rt_live_cells() };
    let shared = leaf();
    unsafe { vow_rt_mark_shared(shared) };
    struct P(*mut VowCell);
    unsafe impl Send for P {}
    unsafe impl Sync for P {}
    let shared = P(shared);
    let barrier = Barrier::new(THREADS);
    std::thread::scope(|s| {
        for t in 0..THREADS {
            let shared = &shared;
            let barrier = &barrier;
            s.spawn(move || {
                let local = leaf();
                for r in 0..ROUNDS {
                    let n = BURST + (t * 7 + r * 13) % BURST;
                    for _ in 0..n {
                        unsafe {
                            vow_rt_dup(local);
                            vow_rt_dup(shared.0);
                        }
                    }
                    assert_eq!(rc(local), 1 + n as i32);
                    barrier.wait();
                    for _ in 0..n {
                        unsafe {
                            vow_rt_drop(local);
                            vow_rt_drop(shared.0);
                        }
                    }
                    assert_eq!(rc(local), 1);
                }
                unsafe { vow_rt_drop(local) };
            });
        }
    });
    assert_eq!(rc(shared.0), -1, "every shared dup was matched by a drop");
    unsafe { vow_rt_drop(shared.0) };
    assert_eq!(unsafe { vow_rt_live_cells() }, base);
}

/// The shared count seen mid-run equals the sum of what the threads added,
/// checked at a barrier where no thread is counting.
#[test]
fn shared_count_matches_sum_of_local_counts_at_barrier() {
    let _g = serial();
    const THREADS: usize = 8;
    let shared = leaf();
    unsafe { vow_rt_mark_shared(shared) };
    struct P(*mut VowCell);
    unsafe impl Send for P {}
    unsafe impl Sync for P {}
    let shared = P(shared);
    let barrier = Barrier::new(THREADS + 1);
    let locals: Vec<P> = (0..THREADS).map(|_| P(leaf())).collect();
    std::thread::scope(|s| {
        for (t, local) in locals.iter().enumerate() {
            let shared = &shared;
            let barrier = &barrier;
            s.spawn(move || {
                for _ in 0..(10_000 + t * 1000) {
                    unsafe {
                        vow_rt_dup(local.0);
                        vow_rt_dup(shared.0);
                    }
                }
                barrier.wait();
                barrier.wait();
            });
        }
        barrier.wait();
        let added: i32 = locals.iter().map(|l| rc(l.0) - 1).sum();
        assert_eq!(-rc(shared.0) - 1, added);
        barrier.wait();
    });
    for l in &locals {
        set_rc(l.0, 1);
        unsafe { vow_rt_drop(l.0) };
    }
    set_rc(shared.0, -1);
    unsafe { vow_rt_drop(shared.0) };
}

// Review finding 9: the dying cell's count is 0 while it finalizes, and a
// child finalizes (and frees) while its parent's memory is still allocated.
static SEEN_RC: AtomicI32 = AtomicI32::new(-99);
static SEEN_LIVE: AtomicUsize = AtomicUsize::new(0);
extern "C" fn record_finalize(p: *mut c_void) {
    let cell = unsafe { p.cast::<u8>().sub(16) }.cast::<VowCell>();
    SEEN_RC.store(rc(cell), Ordering::SeqCst);
    SEEN_LIVE.store(unsafe { vow_rt_live_cells() } as usize, Ordering::SeqCst);
}
static RECORD: VowCellType = VowCellType {
    children: None,
    finalize: Some(record_finalize),
};

#[test]
fn finalizer_sees_zero_count() {
    let _g = serial();
    let c = unsafe { vow_rt_alloc(&RECORD, 8) };
    unsafe { vow_rt_drop(c) };
    assert_eq!(SEEN_RC.load(Ordering::SeqCst), 0);
    // Shared release reaches zero the same way.
    let c = unsafe { vow_rt_alloc(&RECORD, 8) };
    unsafe { vow_rt_mark_shared(c) };
    SEEN_RC.store(-99, Ordering::SeqCst);
    unsafe { vow_rt_drop(c) };
    assert_eq!(SEEN_RC.load(Ordering::SeqCst), 0);
}

#[test]
fn children_finalize_before_parent_memory_is_freed() {
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() } as usize;
    let child = unsafe { vow_rt_alloc(&RECORD, 8) };
    let parent = node(child, std::ptr::null_mut());
    SEEN_LIVE.store(0, Ordering::SeqCst);
    unsafe { vow_rt_drop(parent) };
    assert_eq!(
        SEEN_LIVE.load(Ordering::SeqCst),
        base + 2,
        "parent and child both still allocated while the child finalizes"
    );
    assert_eq!(unsafe { vow_rt_live_cells() } as usize, base);
}

#[test]
fn parent_finalizer_can_retain_its_child() {
    extern "C" fn retain_child(p: *mut c_void) {
        let child = unsafe { *p.cast::<*mut VowCell>() };
        SEEN_RC.store(rc(child), Ordering::SeqCst);
        unsafe { vow_rt_dup(child) };
    }
    static PARENT: VowCellType = VowCellType {
        children: Some(node_children),
        finalize: Some(retain_child),
    };
    let _g = serial();
    let base = unsafe { vow_rt_live_cells() };
    for shared in [false, true] {
        let child = leaf();
        unsafe {
            let parent = vow_rt_alloc(&PARENT, 16);
            payload::<[*mut VowCell; 2]>(parent).write([child, std::ptr::null_mut()]);
            if shared {
                vow_rt_mark_shared(parent);
            }
            vow_rt_drop(parent);
            assert_eq!(SEEN_RC.load(Ordering::SeqCst), if shared { -1 } else { 1 });
            assert_eq!(vow_rt_live_cells(), base + 1);
            assert_eq!(vow_rt_is_unique(child), 1);
            vow_rt_drop(child);
            assert_eq!(vow_rt_live_cells(), base);
        }
    }
}
