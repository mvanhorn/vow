//! The support functions compiled code calls (plan U14): lists of counted
//! elements, copy on write, release order, float math and test selection.

#![allow(improper_ctypes)]

use std::ffi::c_void;
use std::sync::Mutex;
use vow_platform as _;
use vow_platform::rc::VowCell;

type Visit = extern "C" fn(*mut VowCell);
type ElemVisit = extern "C" fn(*mut c_void, Visit);

extern "C" {
    fn vow_list_new(cap: u64, size: u32, align: u32, visit: Option<ElemVisit>) -> *mut VowCell;
    fn vow_list_push(cell: *mut *mut VowCell, src: *const u8);
    fn vow_list_pop(cell: *mut *mut VowCell, dst: *mut u8);
    fn vow_list_set(cell: *mut *mut VowCell, i: u64, src: *const u8);
    fn vow_list_remove(cell: *mut *mut VowCell, i: u64, dst: *mut u8);
    fn vow_list_insert(cell: *mut *mut VowCell, i: u64, src: *const u8);
    fn vow_list_truncate(cell: *mut *mut VowCell, n: i64);
    fn vow_list_swap(cell: *mut *mut VowCell, i: u64, j: u64);
    fn vow_list_slice(cell: *mut VowCell, s: u64, e: u64) -> *mut VowCell;
    fn vow_rt_dup(cell: *mut VowCell);
    fn vow_rt_drop(cell: *mut VowCell);
    fn vow_rt_live_cells() -> u64;
    fn vow_float_math(op: u32, x: f64, y: f64) -> f64;
    fn vow_rt_test_index(argc: i32, argv: *const *const u8) -> i64;
    fn vow_str_cmp(a: *const u8, an: u64, b: *const u8, bn: u64) -> i64;
    fn vow_str_hash(p: *const u8, n: u64, seed: i64) -> i64;
    fn vow_str_eq(a: *const u8, an: u64, b: *const u8, bn: u64) -> u8;
}

/// Live cells are counted process-wide.
static SERIAL: Mutex<()> = Mutex::new(());

/// Visits the one cell an element (a list pointer) holds.
extern "C" fn visit_cell(elem: *mut c_void, visit: Visit) {
    // SAFETY: elements of these lists are cell pointers.
    unsafe { visit(*(elem as *mut *mut VowCell)) }
}

fn len(c: *mut VowCell) -> u64 {
    // SAFETY: the payload of a list starts with its length.
    unsafe { *(vow_platform::rc::payload(c) as *const u64) }
}

fn ints(c: *mut VowCell) -> Vec<i64> {
    // SAFETY: a list of i64; data follows len and cap.
    unsafe {
        let p = vow_platform::rc::payload(c) as *const u64;
        let data = *(p.add(2)) as *const i64;
        (0..len(c) as usize).map(|i| *data.add(i)).collect()
    }
}

#[test]
fn list_of_lists_releases_everything() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let before = vow_rt_live_cells();
        let mut outer = vow_list_new(0, 8, 8, Some(visit_cell));
        for k in 0..10i64 {
            let mut inner = vow_list_new(1, 8, 8, None);
            vow_list_push(&mut inner, (&k as *const i64).cast());
            vow_list_push(&mut outer, (&inner as *const *mut VowCell).cast());
        }
        assert_eq!(len(outer), 10);
        // Dropping the outer list reads its elements before freeing their
        // buffer, and releases each inner list.
        vow_rt_drop(outer);
        assert_eq!(vow_rt_live_cells(), before);
    }
}

#[test]
fn writes_copy_a_shared_list() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let before = vow_rt_live_cells();
        let mut a = vow_list_new(0, 8, 8, None);
        for k in [1i64, 2, 3] {
            vow_list_push(&mut a, (&k as *const i64).cast());
        }
        vow_rt_dup(a);
        let mut b = a;
        let nine = 9i64;
        vow_list_set(&mut b, 0, (&nine as *const i64).cast());
        assert_ne!(a, b, "a shared list is copied before a write");
        assert_eq!(ints(a), [1, 2, 3]);
        assert_eq!(ints(b), [9, 2, 3]);
        vow_list_insert(&mut b, 1, (&nine as *const i64).cast());
        let mut out = 0i64;
        vow_list_remove(&mut b, 0, (&mut out as *mut i64).cast());
        assert_eq!(out, 9);
        vow_list_pop(&mut b, (&mut out as *mut i64).cast());
        assert_eq!(out, 3);
        assert_eq!(ints(b), [9, 2]);
        let s = vow_list_slice(a, 1, 3);
        assert_eq!(ints(s), [2, 3]);
        vow_list_truncate(&mut a, 1);
        assert_eq!(ints(a), [1]);
        for c in [a, b, s] {
            vow_rt_drop(c);
        }
        assert_eq!(vow_rt_live_cells(), before);
    }
}

#[test]
fn short_byte_buffers_detach_and_grow_without_changing_the_original() {
    use vow_platform::rc::{payload, vow_rt_mark_shared};
    use vow_platform::support::{vow_bytes_push, ListPayload};

    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let before = vow_rt_live_cells();
        for cap in (0..=17).chain([31, 32, 33]) {
            let initial: Vec<u8> = (0..cap as u8).collect();
            let mut original = vow_list_new(cap, 1, 1, None);
            vow_bytes_push(&mut original, initial.as_ptr(), cap);
            vow_rt_mark_shared(original);
            vow_rt_dup(original);
            let mut copy = original;
            vow_bytes_push(&mut copy, std::ptr::null(), 0);
            assert_eq!(copy, original);
            for cell in [&mut copy, &mut original] {
                let extra = [7; 65];
                vow_bytes_push(cell, extra.as_ptr(), extra.len() as u64);
                let list = &*payload(*cell).cast::<ListPayload>();
                let bytes = std::slice::from_raw_parts(list.data, list.len as usize);
                assert_eq!(&bytes[..initial.len()], initial);
                assert_eq!(&bytes[initial.len()..], extra);
            }
            assert_ne!(original, copy);
            vow_rt_drop(copy);
            vow_rt_drop(original);
        }
        assert_eq!(vow_rt_live_cells(), before);
    }
}

#[test]
fn decimal_append_preserves_prefix_and_all_digit_widths() {
    use std::mem::MaybeUninit;
    use vow_platform::support::{vow_str_append_int, StrValue};

    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let before = vow_rt_live_cells();
        for len in 0..=34 {
            let prefix = "é".repeat(len / 2) + if len % 2 == 1 { "x" } else { "" };
            let ptr = if prefix.is_empty() {
                std::ptr::null()
            } else {
                prefix.as_ptr()
            };
            for power in 0..=19 {
                let value = 10_u64.pow(power);
                for unsigned in [false, true] {
                    let bits = if unsigned {
                        value as i64
                    } else {
                        -(value as i64).saturating_abs()
                    };
                    let digits = if unsigned {
                        value.to_string()
                    } else {
                        bits.to_string()
                    };
                    let mut out = MaybeUninit::<StrValue>::uninit();
                    vow_str_append_int(ptr, len as u64, bits, unsigned as u8, out.as_mut_ptr());
                    let out = out.assume_init();
                    assert_eq!(
                        std::slice::from_raw_parts(out.ptr, out.len as usize),
                        format!("{prefix}{digits}").as_bytes()
                    );
                    vow_rt_drop(out.cell);
                }
            }
        }
        assert_eq!(vow_rt_live_cells(), before);
    }
}

#[test]
fn zero_sized_elements_only_count() {
    // Unit and empty structs have size zero, so their lists never allocate
    // a buffer. Every mutator must keep the length right without touching
    // the null data pointer (debug builds check copy preconditions).
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let before = vow_rt_live_cells();
        let unit = [0u8; 0];
        let src = unit.as_ptr();
        let mut out = [0u8; 0];
        let dst = out.as_mut_ptr();
        let mut a = vow_list_new(0, 0, 1, None);
        for _ in 0..3 {
            vow_list_push(&mut a, src);
        }
        assert_eq!(len(a), 3);
        vow_list_set(&mut a, 1, src);
        vow_list_insert(&mut a, 0, src);
        vow_list_swap(&mut a, 0, 2);
        assert_eq!(len(a), 4);
        vow_list_remove(&mut a, 1, dst);
        vow_list_pop(&mut a, dst);
        assert_eq!(len(a), 2);
        vow_rt_dup(a);
        let mut b = a;
        vow_list_push(&mut b, src);
        assert_ne!(a, b, "a shared list is copied before a write");
        assert_eq!((len(a), len(b)), (2, 3));
        let s = vow_list_slice(b, 1, 3);
        assert_eq!(len(s), 2);
        vow_list_truncate(&mut b, 1);
        assert_eq!(len(b), 1);
        for c in [a, b, s] {
            vow_rt_drop(c);
        }
        assert_eq!(vow_rt_live_cells(), before);
    }
}

#[test]
fn float_math_and_remainder() {
    unsafe {
        assert_eq!(
            vow_float_math(3, 2.5, 0.0),
            3.0,
            "round half away from zero"
        );
        assert_eq!(vow_float_math(16, 2.0, 10.0), 1024.0);
        assert_eq!(vow_float_math(18, 7.5, 2.0), 1.5);
        assert_eq!(vow_float_math(18, -7.5, 2.0), -1.5);
        assert!(vow_float_math(99, 1.0, 1.0).is_nan());
    }
}

#[test]
fn byte_extraction_retains_only_a_complete_buffer() {
    use vow_platform::support::{vow_int_to_str, vow_str_value_bytes, StrValue};
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let before = vow_rt_live_cells();
        let mut out = std::mem::MaybeUninit::uninit();
        vow_int_to_str(123, 0, out.as_mut_ptr());
        let s = out.assume_init();
        let whole = vow_str_value_bytes(&s);
        assert_eq!(whole, s.cell);
        let partial = vow_str_value_bytes(&StrValue { len: 2, ..s });
        assert_ne!(partial, whole);
        vow_rt_drop(s.cell);
        assert_eq!(len(whole), 3);
        assert_eq!(len(partial), 2);
        vow_rt_drop(whole);
        vow_rt_drop(partial);
        assert_eq!(vow_rt_live_cells(), before);
    }
}

#[test]
fn string_hash_preserves_the_seed_bytes_and_length() {
    unsafe {
        assert_eq!(
            vow_str_hash(std::ptr::null(), 0, 2166136261),
            2062021750465500607
        );
        let data = "x宇\0éy".as_bytes();
        assert_eq!(
            vow_str_hash(data.as_ptr().add(1), 6, -7),
            5997608148581290321
        );
    }
}

#[test]
fn strings_compare_by_bytes() {
    unsafe {
        let (a, b) = (b"abc", b"abd");
        assert_eq!(vow_str_cmp(a.as_ptr(), 3, b.as_ptr(), 3), -1);
        assert_eq!(vow_str_cmp(b.as_ptr(), 3, a.as_ptr(), 3), 1);
        assert_eq!(vow_str_cmp(a.as_ptr(), 2, a.as_ptr(), 3), -1);
        assert_eq!(vow_str_cmp(a.as_ptr(), 3, a.as_ptr(), 3), 0);
    }
}

#[test]
fn string_equality_checks_each_byte_in_unaligned_windows() {
    let a = [19; 18];
    for len in 0..=16 {
        let mut b = a;
        let p = a[1..].as_ptr();
        let q = b[2..].as_ptr();
        unsafe {
            assert_eq!(vow_str_eq(p, len, q, len), 1);
            assert_eq!(vow_str_eq(p, len, p, len + 1), 0);
            for i in 0..len as usize {
                b[i + 2] ^= 1;
                assert_eq!(vow_str_eq(p, len, b[2..].as_ptr(), len), 0);
                b[i + 2] ^= 1;
            }
        }
    }
}

#[test]
fn test_index_from_the_command_line() {
    let args = |xs: &[&[u8]]| -> i64 {
        let ptrs: Vec<*const u8> = xs.iter().map(|x| x.as_ptr()).collect();
        unsafe { vow_rt_test_index(ptrs.len() as i32, ptrs.as_ptr()) }
    };
    assert_eq!(args(&[b"prog\0", b"--vow-test\0", b"3\0"]), 3);
    assert_eq!(args(&[b"prog\0"]), -1);
    assert_eq!(args(&[b"prog\0", b"--other\0", b"3\0"]), -1);
    assert_eq!(args(&[b"prog\0", b"--vow-test\0", b"x\0"]), -1);
}
