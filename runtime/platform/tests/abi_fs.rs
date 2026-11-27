//! Files, directories and the blocking-call hooks through the C ABI.

#![allow(improper_ctypes)]

mod common;

use common::*;
use std::cell::Cell;
use std::ffi::c_void;
use vow_platform as _;
use vow_platform::fs::{VowFile, VowMetadata};

extern "C" {
    fn vow_fs_read(p: *const u8, len: usize, out: *mut VowBuf) -> i32;
    fn vow_fs_write(p: *const u8, len: usize, d: *const u8, dl: usize) -> i32;
    fn vow_fs_append(p: *const u8, len: usize, d: *const u8, dl: usize) -> i32;
    fn vow_fs_exists(p: *const u8, len: usize, out: *mut u8) -> i32;
    fn vow_fs_metadata(p: *const u8, len: usize, out: *mut VowMetadata) -> i32;
    fn vow_fs_list_dir(p: *const u8, len: usize, out: *mut VowBuf) -> i32;
    fn vow_fs_create_dir(p: *const u8, len: usize) -> i32;
    fn vow_fs_create_dir_all(p: *const u8, len: usize) -> i32;
    fn vow_fs_remove(p: *const u8, len: usize) -> i32;
    fn vow_fs_remove_dir_all(p: *const u8, len: usize) -> i32;
    fn vow_fs_rename(from: VowStr, to: VowStr) -> i32;
    fn vow_fs_copy(from: VowStr, to: VowStr) -> i32;
    fn vow_fs_temp_dir(out: *mut VowBuf) -> i32;
    fn vow_file_open(p: *const u8, len: usize, flags: u32, out: *mut *mut VowFile) -> i32;
    fn vow_file_read(f: *mut VowFile, dst: *mut u8, cap: usize, n: *mut usize) -> i32;
    fn vow_file_write(f: *mut VowFile, d: *const u8, len: usize) -> i32;
    fn vow_file_flush(f: *mut VowFile) -> i32;
    fn vow_file_sync(f: *mut VowFile) -> i32;
    fn vow_file_close(f: *mut VowFile);
    fn vow_blocking_set_hooks(
        enter: Option<extern "C" fn(*mut c_void)>,
        exit: Option<extern "C" fn(*mut c_void)>,
        ctx: *mut c_void,
    );
}

const OK: i32 = 0;
const NOT_FOUND: i32 = 1;
const ALREADY_EXISTS: i32 = 3;
const INVALID_INPUT: i32 = 4;

fn p(s: &str) -> (*const u8, usize) {
    (s.as_ptr(), s.len())
}

fn path_str(d: &std::path::Path, name: &str) -> String {
    d.join(name).to_str().unwrap().to_owned()
}

/// U13: reading a missing file returns an error value, never a panic.
#[test]
fn missing_file_is_an_error_value() {
    let d = scratch("missing");
    let f = path_str(&d, "does-not-exist.txt");
    let (ptr, len) = p(&f);
    let mut out = VowBuf::EMPTY;
    let st = unsafe { vow_fs_read(ptr, len, &mut out) };
    assert_eq!(st, NOT_FOUND);
    assert!(out.ptr.is_null(), "no buffer on failure");
    assert_ne!(unsafe { vow_last_os_error() }, 0, "OS code recorded");
    let mut m = VowMetadata::default();
    assert_eq!(unsafe { vow_fs_metadata(ptr, len, &mut m) }, NOT_FOUND);
    let mut h: *mut VowFile = std::ptr::null_mut();
    assert_eq!(unsafe { vow_file_open(ptr, len, 1, &mut h) }, NOT_FOUND);
    assert!(h.is_null());
    assert_eq!(unsafe { vow_fs_remove(ptr, len) }, NOT_FOUND);
    let mut found = 9u8;
    assert_eq!(unsafe { vow_fs_exists(ptr, len, &mut found) }, OK);
    assert_eq!(found, 0);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn invalid_utf8_and_null_are_errors() {
    let bad = [0xffu8, 0xfe];
    let mut out = VowBuf::EMPTY;
    assert_eq!(
        unsafe { vow_fs_read(bad.as_ptr(), 2, &mut out) },
        INVALID_INPUT
    );
    assert_eq!(
        unsafe { vow_fs_read(std::ptr::null(), 3, &mut out) },
        INVALID_INPUT
    );
    assert_eq!(
        unsafe { vow_file_write(std::ptr::null_mut(), bad.as_ptr(), 2) },
        INVALID_INPUT
    );
}

#[test]
fn write_read_append_and_metadata() {
    let d = scratch("rw");
    let f = path_str(&d, "a.txt");
    let (fp, fl) = p(&f);
    unsafe {
        assert_eq!(vow_fs_write(fp, fl, b"hello".as_ptr(), 5), OK);
        assert_eq!(vow_fs_append(fp, fl, b", world".as_ptr(), 7), OK);
        let mut out = VowBuf::EMPTY;
        assert_eq!(vow_fs_read(fp, fl, &mut out), OK);
        assert_eq!(take_str(out), "hello, world");
        let mut m = VowMetadata::default();
        assert_eq!(vow_fs_metadata(fp, fl, &mut m), OK);
        assert_eq!(m.size, 12);
        assert_eq!(m.kind, 1);
        assert!(m.modified_ns > 0);
        let dp = d.to_str().unwrap();
        assert_eq!(vow_fs_metadata(dp.as_ptr(), dp.len(), &mut m), OK);
        assert_eq!(m.kind, 2);
    }
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn directories_list_sorted_and_remove() {
    let d = scratch("dirs");
    let sub = path_str(&d, "x/y/z");
    let (sp, sl) = p(&sub);
    unsafe {
        assert_eq!(vow_fs_create_dir_all(sp, sl), OK);
        assert_eq!(vow_fs_create_dir(sp, sl), ALREADY_EXISTS);
        for name in ["b", "a", "C", "z.txt"] {
            let f = path_str(&d, name);
            assert_eq!(vow_fs_write(f.as_ptr(), f.len(), b"x".as_ptr(), 1), OK);
        }
        let dp = d.to_str().unwrap();
        let mut out = VowBuf::EMPTY;
        assert_eq!(vow_fs_list_dir(dp.as_ptr(), dp.len(), &mut out), OK);
        assert_eq!(nul_list(out), ["C", "a", "b", "x", "z.txt"]);
        let a = path_str(&d, "a");
        let a2 = path_str(&d, "a2");
        assert_eq!(vow_fs_rename(vs(&a), vs(&a2)), OK);
        assert_eq!(vow_fs_copy(vs(&a2), vs(&a)), OK);
        let mut e = 0u8;
        assert_eq!(vow_fs_exists(a.as_ptr(), a.len(), &mut e), OK);
        assert_eq!(e, 1);
        assert_eq!(vow_fs_remove(a.as_ptr(), a.len()), OK);
        let x = path_str(&d, "x");
        assert_ne!(vow_fs_remove(x.as_ptr(), x.len()), OK, "not empty");
        assert_eq!(vow_fs_remove_dir_all(x.as_ptr(), x.len()), OK);
        assert_eq!(vow_fs_exists(x.as_ptr(), x.len(), &mut e), OK);
        assert_eq!(e, 0);
    }
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn file_handles() {
    let d = scratch("handles");
    let f = path_str(&d, "h.bin");
    let (fp, fl) = p(&f);
    unsafe {
        let mut h: *mut VowFile = std::ptr::null_mut();
        // write | create | truncate
        assert_eq!(vow_file_open(fp, fl, 2 | 8 | 16, &mut h), OK);
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(vow_file_write(h, data.as_ptr(), data.len()), OK);
        assert_eq!(vow_file_flush(h), OK);
        assert_eq!(vow_file_sync(h), OK);
        vow_file_close(h);
        let mut h2: *mut VowFile = std::ptr::null_mut();
        assert_eq!(vow_file_open(fp, fl, 2 | 32, &mut h2), ALREADY_EXISTS);
        assert_eq!(vow_file_open(fp, fl, 1, &mut h), OK);
        let mut got = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let mut n = 0usize;
            assert_eq!(
                vow_file_read(h, chunk.as_mut_ptr(), chunk.len(), &mut n),
                OK
            );
            if n == 0 {
                break;
            }
            got.extend_from_slice(&chunk[..n]);
        }
        vow_file_close(h);
        assert_eq!(got, data);
        let mut t = VowBuf::EMPTY;
        assert_eq!(vow_fs_temp_dir(&mut t), OK);
        assert!(!take(t).is_empty());
    }
    std::fs::remove_dir_all(d).unwrap();
}

thread_local! {
    static ENTERS: Cell<usize> = const { Cell::new(0) };
    static EXITS: Cell<usize> = const { Cell::new(0) };
    static DEPTH_OK: Cell<bool> = const { Cell::new(true) };
}
extern "C" fn on_enter(ctx: *mut c_void) {
    if ctx as usize != 0x5150 {
        DEPTH_OK.with(|d| d.set(false));
    }
    ENTERS.with(|c| c.set(c.get() + 1));
}
extern "C" fn on_exit(_ctx: *mut c_void) {
    // Every exit follows its own enter on the same thread.
    if EXITS.with(|e| e.get()) >= ENTERS.with(|e| e.get()) {
        DEPTH_OK.with(|d| d.set(false));
    }
    EXITS.with(|c| c.set(c.get() + 1));
}

/// Hooks are called on the thread making the blocking call, so per-thread
/// counters are exact even while other tests run file calls in parallel.
#[test]
fn blocking_calls_run_inside_the_handoff_hooks() {
    let d = scratch("hooks");
    let f = path_str(&d, "h.txt");
    unsafe {
        vow_blocking_set_hooks(Some(on_enter), Some(on_exit), 0x5150 as *mut c_void);
        assert_eq!(vow_fs_write(f.as_ptr(), f.len(), b"x".as_ptr(), 1), OK);
        let mut out = VowBuf::EMPTY;
        assert_eq!(vow_fs_read(f.as_ptr(), f.len(), &mut out), OK);
        take(out);
        let mut out = VowBuf::EMPTY;
        let missing = path_str(&d, "missing");
        assert_eq!(
            vow_fs_read(missing.as_ptr(), missing.len(), &mut out),
            NOT_FOUND
        );
        vow_blocking_set_hooks(None, None, std::ptr::null_mut());
    }
    assert_eq!(ENTERS.with(|c| c.get()), 3);
    assert_eq!(EXITS.with(|c| c.get()), 3);
    assert!(DEPTH_OK.with(|d| d.get()));
    std::fs::remove_dir_all(d).unwrap();
}
