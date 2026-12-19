//! Support for compiled Vow code (plan U14): lists, strings, number
//! formatting, and panics with a Vow stack trace.
//!
//! The functions here implement the IR intrinsics that are too large to
//! inline. Bounds and overflow checks stay in generated code, so a failure
//! reports the Vow source location; these functions assume their inputs are
//! valid.
//!
//! # Layouts
//!
//! A list (and a string buffer or builder, which is a list of bytes) is one
//! cell whose payload is [`ListPayload`]. Lists with separate buffers use [`LIST_TYPE`],
//! which visits their elements and frees the buffer. Small inline byte
//! buffers have neither children nor a separate buffer to free.
//!
//! A string value is [`StrValue`]: the buffer cell (null for a string
//! constant), a pointer to the first byte, and a length.
//!
//! # Traces
//!
//! Generated code keeps frame pointers. A panic raised by generated code
//! passes the frame pointer of the generated function that raised it; this
//! module walks the frame chain and maps each return address through the
//! table the compiler embeds in the program (plan KTD5), so the trace is the
//! same on every operating system.

use crate::alloc::{vow_alloc, vow_free, vow_realloc};
use crate::rc::{
    vow_rt_alloc, vow_rt_drop, vow_rt_dup, vow_rt_is_unique, vow_rt_live_cells, VowCell,
    VowCellType, VowVisit, VOW_CELL_HEADER,
};
use std::ffi::c_void;
use std::fmt::Write as _;
use std::io::Write;
use std::sync::atomic::{AtomicPtr, Ordering};

#[allow(dead_code)]
#[path = "../../../compiler/vow_ir/src/fmt.rs"]
mod fmt;

#[path = "../../../compiler/vow_ir/src/text_file.rs"]
mod text_file;

/// Visits the cells held by one element: `visit` is called once for each.
pub type VowElemVisit = extern "C" fn(elem: *mut c_void, visit: VowVisit);

/// Payload of a list cell.
#[repr(C)]
pub struct ListPayload {
    pub len: u64,
    pub cap: u64,
    pub data: *mut u8,
    pub elem_size: u32,
    pub elem_align: u32,
    /// Null when elements hold no cells.
    pub elem_visit: Option<VowElemVisit>,
}

/// A string value as generated code stores it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct StrValue {
    pub cell: *mut VowCell,
    pub ptr: *const u8,
    pub len: u64,
}

extern "C" fn list_children(payload: *mut c_void, visit: VowVisit) {
    // SAFETY: only list cells carry LIST_TYPE.
    let p = unsafe { &*(payload as *const ListPayload) };
    if let Some(f) = p.elem_visit {
        for i in 0..p.len {
            // SAFETY: the first `len` elements are initialized.
            f(
                unsafe { p.data.add((i * p.elem_size as u64) as usize) }.cast(),
                visit,
            );
        }
    }
}

extern "C" fn list_finalize(payload: *mut c_void) {
    // SAFETY: only list cells carry LIST_TYPE.
    let p = unsafe { &*(payload as *const ListPayload) };
    if !p.data.is_null() {
        let size = (p.cap * p.elem_size as u64) as usize;
        // SAFETY: allocated by `grow` with this size and alignment.
        unsafe { vow_free(p.data.cast(), size, p.elem_align as usize) };
    }
}

static LIST_TYPE: VowCellType = VowCellType {
    children: Some(list_children),
    finalize: Some(list_finalize),
};

fn payload(c: *mut VowCell) -> *mut ListPayload {
    // SAFETY: the payload follows the header.
    unsafe { c.cast::<u8>().add(VOW_CELL_HEADER).cast() }
}

// Short byte buffers fit after ListPayload in the same cell. They own no
// separate allocation until a write grows them beyond their initial capacity.
static INLINE_BYTES_TYPE: VowCellType = VowCellType {
    children: None,
    finalize: None,
};
const MAX_INLINE_BYTES: u64 = 32;

/// A new empty list with room for `cap` elements.
#[no_mangle]
pub extern "C" fn vow_list_new(
    cap: u64,
    elem_size: u32,
    elem_align: u32,
    elem_visit: Option<VowElemVisit>,
) -> *mut VowCell {
    let inline = (1..=MAX_INLINE_BYTES).contains(&cap)
        && elem_size == 1
        && elem_align == 1
        && elem_visit.is_none();
    let inline_cap = if inline { cap.max(4) } else { 0 };
    let ty = if inline {
        &INLINE_BYTES_TYPE
    } else {
        &LIST_TYPE
    };
    let c = vow_rt_alloc(ty, std::mem::size_of::<ListPayload>() as u64 + inline_cap);
    let p = payload(c);
    // SAFETY: the cell contains the header and, for inline storage, the bytes after it.
    unsafe {
        p.write(ListPayload {
            len: 0,
            cap: inline_cap,
            data: if inline {
                p.add(1).cast()
            } else {
                std::ptr::null_mut()
            },
            elem_size,
            elem_align: elem_align.max(1),
            elem_visit,
        });
    }
    if cap > inline_cap {
        grow(c, cap);
    }
    c
}

/// Makes room for at least `want` elements. The cell must be unique.
fn grow(c: *mut VowCell, want: u64) {
    if want > unsafe { (*payload(c)).cap } {
        grow_allocation(c, want);
    }
}

#[cold]
fn grow_allocation(c: *mut VowCell, want: u64) {
    // SAFETY: the caller owns the unique cell.
    let p = unsafe { &mut *payload(c) };
    let new_cap = want.max(p.cap.saturating_mul(2)).max(4);
    let es = p.elem_size as u64;
    let Some(bytes) = new_cap.checked_mul(es).filter(|b| *b <= isize::MAX as u64) else {
        crate::alloc::vow_panic("out of memory")
    };
    if es == 0 {
        p.cap = new_cap;
        return;
    }
    let a = p.elem_align as usize;
    p.data = if unsafe { std::ptr::eq((*c).ty, &INLINE_BYTES_TYPE) } {
        let data = vow_alloc(bytes as usize, a).cast();
        // SAFETY: the unique byte cell owns its inline data and the new
        // allocation fits all live bytes. Its finalizer now owns that allocation.
        unsafe {
            std::ptr::copy_nonoverlapping(p.data, data, p.len as usize);
            (*c).ty = &LIST_TYPE;
        }
        data
    } else if p.data.is_null() {
        vow_alloc(bytes as usize, a).cast()
    } else {
        // SAFETY: data was allocated with cap * es bytes and alignment a.
        unsafe { vow_realloc(p.data.cast(), (p.cap * es) as usize, a, bytes as usize).cast() }
    };
    p.cap = new_cap;
}

/// Makes `*cell` unique, copying it when shared: the copy holds new
/// references to every element, and the old cell loses one reference.
#[no_mangle]
pub unsafe extern "C" fn vow_list_unique(cell: *mut *mut VowCell) {
    let c = *cell;
    if vow_rt_is_unique(c) == 0 {
        copy_shared_list(cell, c);
    }
}

#[inline(never)]
unsafe fn copy_shared_list(cell: *mut *mut VowCell, c: *mut VowCell) {
    let p = &*payload(c);
    let n = vow_list_new(p.len, p.elem_size, p.elem_align, p.elem_visit);
    let q = &mut *payload(n);
    let bytes = (p.len * p.elem_size as u64) as usize;
    if bytes > 0 {
        std::ptr::copy_nonoverlapping(p.data, q.data, bytes);
    }
    q.len = p.len;
    if let Some(f) = p.elem_visit {
        for i in 0..q.len {
            f(
                q.data.add((i * q.elem_size as u64) as usize).cast(),
                dup_visit,
            );
        }
    }
    vow_rt_drop(c);
    *cell = n;
}

extern "C" fn dup_visit(c: *mut VowCell) {
    // SAFETY: called on a live child cell.
    unsafe { vow_rt_dup(c) }
}

extern "C" fn drop_visit(c: *mut VowCell) {
    // SAFETY: called on a live child cell the caller releases.
    unsafe { vow_rt_drop(c) }
}

/// The address of element `i`. Lists of zero-sized elements have no
/// buffer (`data` stays null), so callers skip it for them and only
/// update the length; such elements never carry an `elem_visit`.
unsafe fn elem(p: &ListPayload, i: u64) -> *mut u8 {
    p.data.add((i * p.elem_size as u64) as usize)
}

/// The compiler selects the entry point for the list's exact element type.
/// Equal built-in integers have identical representations.
unsafe fn sort_integer_list<T: Ord>(cell: *mut *mut VowCell) {
    if (*payload(*cell)).len < 2 {
        return;
    }
    vow_list_unique(cell);
    let p = &mut *payload(*cell);
    std::slice::from_raw_parts_mut(p.data.cast::<T>(), p.len as usize).sort_unstable();
}

#[no_mangle]
pub unsafe extern "C" fn vow_list_sort_i8(cell: *mut *mut VowCell) {
    sort_integer_list::<i8>(cell);
}

#[no_mangle]
pub unsafe extern "C" fn vow_list_sort_i16(cell: *mut *mut VowCell) {
    sort_integer_list::<i16>(cell);
}

#[no_mangle]
pub unsafe extern "C" fn vow_list_sort_i32(cell: *mut *mut VowCell) {
    sort_integer_list::<i32>(cell);
}

#[no_mangle]
pub unsafe extern "C" fn vow_list_sort_i64(cell: *mut *mut VowCell) {
    sort_integer_list::<i64>(cell);
}

#[no_mangle]
pub unsafe extern "C" fn vow_list_sort_u8(cell: *mut *mut VowCell) {
    sort_integer_list::<u8>(cell);
}

#[no_mangle]
pub unsafe extern "C" fn vow_list_sort_u16(cell: *mut *mut VowCell) {
    sort_integer_list::<u16>(cell);
}

#[no_mangle]
pub unsafe extern "C" fn vow_list_sort_u32(cell: *mut *mut VowCell) {
    sort_integer_list::<u32>(cell);
}

#[no_mangle]
pub unsafe extern "C" fn vow_list_sort_u64(cell: *mut *mut VowCell) {
    sort_integer_list::<u64>(cell);
}

/// Appends the element at `src` (moved in).
#[no_mangle]
pub unsafe extern "C" fn vow_list_push(cell: *mut *mut VowCell, src: *const u8) {
    vow_list_unique(cell);
    let c = *cell;
    let len = (*payload(c)).len;
    grow(c, len + 1);
    let p = &mut *payload(c);
    if p.elem_size > 0 {
        std::ptr::copy_nonoverlapping(src, elem(p, p.len), p.elem_size as usize);
    }
    p.len += 1;
}

/// Removes the last element into `dst`. The list must not be empty.
#[no_mangle]
pub unsafe extern "C" fn vow_list_pop(cell: *mut *mut VowCell, dst: *mut u8) {
    vow_list_unique(cell);
    let p = &mut *payload(*cell);
    p.len -= 1;
    if p.elem_size > 0 {
        std::ptr::copy_nonoverlapping(elem(p, p.len), dst, p.elem_size as usize);
    }
}

/// Replaces element `i` (in bounds) with the one at `src`, releasing the old.
#[no_mangle]
pub unsafe extern "C" fn vow_list_set(cell: *mut *mut VowCell, i: u64, src: *const u8) {
    vow_list_unique(cell);
    let p = &mut *payload(*cell);
    if p.elem_size == 0 {
        return;
    }
    let e = elem(p, i);
    if let Some(f) = p.elem_visit {
        f(e.cast(), drop_visit);
    }
    std::ptr::copy_nonoverlapping(src, e, p.elem_size as usize);
}

/// Inserts the element at `src` before index `i` (at most the length).
#[no_mangle]
pub unsafe extern "C" fn vow_list_insert(cell: *mut *mut VowCell, i: u64, src: *const u8) {
    vow_list_unique(cell);
    let c = *cell;
    let len = (*payload(c)).len;
    grow(c, len + 1);
    let p = &mut *payload(c);
    let es = p.elem_size as usize;
    if es > 0 {
        let at = elem(p, i);
        std::ptr::copy(at, at.add(es), (p.len - i) as usize * es);
        std::ptr::copy_nonoverlapping(src, at, es);
    }
    p.len += 1;
}

/// Removes element `i` (in bounds) into `dst`.
#[no_mangle]
pub unsafe extern "C" fn vow_list_remove(cell: *mut *mut VowCell, i: u64, dst: *mut u8) {
    vow_list_unique(cell);
    let p = &mut *payload(*cell);
    let es = p.elem_size as usize;
    if es > 0 {
        let at = elem(p, i);
        std::ptr::copy_nonoverlapping(at, dst, es);
        std::ptr::copy(at.add(es), at, (p.len - i - 1) as usize * es);
    }
    p.len -= 1;
}

/// Shortens the list to `n` elements, releasing the rest.
#[no_mangle]
pub unsafe extern "C" fn vow_list_truncate(cell: *mut *mut VowCell, n: i64) {
    vow_list_unique(cell);
    let p = &mut *payload(*cell);
    let n = n.max(0) as u64;
    if n >= p.len {
        return;
    }
    if let Some(f) = p.elem_visit {
        for i in n..p.len {
            f(elem(p, i).cast(), drop_visit);
        }
    }
    p.len = n;
}

/// Swaps elements `i` and `j` (both in bounds).
#[no_mangle]
pub unsafe extern "C" fn vow_list_swap(cell: *mut *mut VowCell, i: u64, j: u64) {
    vow_list_unique(cell);
    let p = &mut *payload(*cell);
    if i != j && p.elem_size > 0 {
        std::ptr::swap_nonoverlapping(elem(p, i), elem(p, j), p.elem_size as usize);
    }
}

/// A new list holding new references to elements `s..e` (in bounds).
#[no_mangle]
pub unsafe extern "C" fn vow_list_slice(c: *mut VowCell, s: u64, e: u64) -> *mut VowCell {
    let p = &*payload(c);
    let n = vow_list_new(e - s, p.elem_size, p.elem_align, p.elem_visit);
    let q = &mut *payload(n);
    let es = p.elem_size as usize;
    if e > s && es > 0 {
        std::ptr::copy_nonoverlapping(elem(p, s), q.data, (e - s) as usize * es);
    }
    q.len = e - s;
    if let Some(f) = q.elem_visit {
        for i in 0..q.len {
            f(elem(q, i).cast(), dup_visit);
        }
    }
    n
}

/// A new byte list holding a copy of `len` bytes.
fn bytes_list(b: &[u8]) -> *mut VowCell {
    let c = vow_list_new(b.len() as u64, 1, 1, None);
    // SAFETY: the new cell has room for the bytes.
    unsafe {
        let p = &mut *payload(c);
        if !b.is_empty() {
            std::ptr::copy_nonoverlapping(b.as_ptr(), p.data, b.len());
        }
        p.len = b.len() as u64;
    }
    c
}

/// A string value owning a new buffer with these bytes.
fn new_str(b: &[u8]) -> StrValue {
    let c = bytes_list(b);
    // SAFETY: c is a byte list.
    let p = unsafe { &*payload(c) };
    StrValue {
        cell: c,
        ptr: p.data,
        len: p.len,
    }
}

static PROGRAM_ARGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

#[repr(C)]
pub struct ByteFileResult {
    status: i64,
    bytes: *mut VowCell,
}

#[no_mangle]
pub unsafe extern "C" fn vow_fs_bytes(
    op: i64,
    path: *const u8,
    path_len: u64,
    input: *mut VowCell,
    out: *mut ByteFileResult,
) {
    let path = std::str::from_utf8(bytes(path, path_len)).expect("Vow Str is UTF-8");
    let list = &*payload(input);
    let input = bytes(list.data, list.len);
    let (status, value) = crate::blocking::run(|| text_file::execute_bytes(op != 0, path, input));
    out.write(ByteFileResult {
        status,
        bytes: bytes_list(&value),
    });
}

#[repr(C)]
pub struct TextFileResult {
    status: i64,
    value: StrValue,
}

#[no_mangle]
pub unsafe extern "C" fn vow_fs_text(
    op: i64,
    path: *const u8,
    path_len: u64,
    text: *const u8,
    text_len: u64,
    out: *mut TextFileResult,
) {
    let path = std::str::from_utf8(bytes(path, path_len)).expect("Vow Str is UTF-8");
    let text = bytes(text, text_len);
    let (status, value) = crate::blocking::run(|| text_file::execute(op, path, text));
    out.write(TextFileResult {
        status,
        value: new_str(value.as_bytes()),
    });
}

/// Capture the process arguments before user code runs. On Windows the
/// CRT's narrow argv can lose Unicode, so read the original wide arguments.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_set_args(argc: i32, argv: *const *const std::ffi::c_char) {
    PROGRAM_ARGS.get_or_init(|| {
        #[cfg(windows)]
        {
            let _ = argv;
            std::env::args_os()
                .take(argc.max(0) as usize)
                .map(|s| s.to_string_lossy().into_owned())
                .collect()
        }
        #[cfg(not(windows))]
        {
            (0..argc)
                .map(|i| {
                    std::ffi::CStr::from_ptr(*argv.add(i as usize))
                        .to_string_lossy()
                        .into_owned()
                })
                .collect()
        }
    });
}

#[no_mangle]
pub extern "C" fn vow_program_arg_count() -> i64 {
    PROGRAM_ARGS.get().map_or(0, |args| args.len() as i64)
}

#[no_mangle]
pub unsafe extern "C" fn vow_program_arg(index: i64, out: *mut StrValue) {
    let value = PROGRAM_ARGS.get().and_then(|args| args.get(index as usize));
    out.write(new_str(value.map_or(&[], |s| s.as_bytes())));
}

/// Appends `len` bytes to a byte list (a string builder).
#[no_mangle]
pub unsafe extern "C" fn vow_bytes_push(cell: *mut *mut VowCell, src: *const u8, len: u64) {
    if len == 0 {
        return;
    }
    vow_list_unique(cell);
    let c = *cell;
    let n = (*payload(c)).len;
    grow(c, n + len);
    let p = &mut *payload(c);
    let dst = p.data.add(p.len as usize);
    copy_bytes(src, dst, len as usize);
    p.len += len;
}

// Short dynamic copies avoid an out-of-line memcpy on targets where libc
// does not inline them. A zero-length slice may have a null data pointer.
#[inline]
unsafe fn copy_bytes(src: *const u8, dst: *mut u8, len: usize) {
    match len {
        0 => (),
        1 => *dst = *src,
        2..=3 => copy_ends::<2>(src, dst, len),
        4..=7 => copy_ends::<4>(src, dst, len),
        8..=16 => copy_ends::<8>(src, dst, len),
        _ => std::ptr::copy_nonoverlapping(src, dst, len),
    }
}

// Each fixed-size copy stays within the slice. For N <= len <= 2*N
// the two writes cover every byte, even when the ends overlap.
unsafe fn copy_ends<const N: usize>(src: *const u8, dst: *mut u8, len: usize) {
    std::ptr::copy_nonoverlapping(src, dst, N);
    std::ptr::copy_nonoverlapping(src.add(len - N), dst.add(len - N), N);
}

unsafe fn bytes<'a>(p: *const u8, len: u64) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(p, len as usize)
    }
}

#[path = "../../../compiler/vow_ir/src/hash.rs"]
mod hash;

/// Mix the bytes of a string slice and its length into the supplied hash state.
#[no_mangle]
pub unsafe extern "C" fn vow_str_hash(p: *const u8, n: u64, seed: i64) -> i64 {
    hash::string(bytes(p, n), seed)
}

/// Compares two strings by bytes: -1, 0 or 1.
#[no_mangle]
pub unsafe extern "C" fn vow_str_cmp(a: *const u8, an: u64, b: *const u8, bn: u64) -> i64 {
    bytes(a, an).cmp(bytes(b, bn)) as i8 as i64
}

/// Checks byte equality without ordering the strings. Small strings can be
/// compared with two overlapping word loads, including unaligned slices.
#[no_mangle]
pub unsafe extern "C" fn vow_str_eq(a: *const u8, an: u64, b: *const u8, bn: u64) -> u8 {
    if an != bn {
        return 0;
    }
    if a == b || an == 0 {
        return 1;
    }
    if (4..=8).contains(&an) {
        let end = an as usize - 4;
        let word = |p: *const u8| p.cast::<u32>().read_unaligned();
        return ((word(a) == word(b)) & (word(a.add(end)) == word(b.add(end)))) as u8;
    }
    (bytes(a, an) == bytes(b, bn)) as u8
}

/// A byte list with a copy of the string's bytes.
#[no_mangle]
pub unsafe extern "C" fn vow_str_bytes(p: *const u8, n: u64) -> *mut VowCell {
    bytes_list(bytes(p, n))
}

/// Return an owned byte list. A whole buffer can be shared because list
/// mutation detaches it. Literals and partial windows need their own list.
#[no_mangle]
pub unsafe extern "C" fn vow_str_value_bytes(value: *const StrValue) -> *mut VowCell {
    let s = &*value;
    if !s.cell.is_null() {
        let buffer = &*payload(s.cell);
        if buffer.data.cast_const() == s.ptr && buffer.len == s.len {
            vow_rt_dup(s.cell);
            return s.cell;
        }
    }
    vow_str_bytes(s.ptr, s.len)
}

/// Upper- (`upper` nonzero) or lower-case mapping of a string.
#[no_mangle]
pub unsafe extern "C" fn vow_str_case(p: *const u8, n: u64, upper: u8, out: *mut StrValue) {
    let s = String::from_utf8_lossy(bytes(p, n));
    let r = if upper != 0 {
        s.to_uppercase()
    } else {
        s.to_lowercase()
    };
    out.write(new_str(r.as_bytes()));
}

/// Whether every character is in `class` (see `fmt::char_class`).
#[no_mangle]
pub unsafe extern "C" fn vow_str_class(p: *const u8, n: u64, class: i64) -> u8 {
    let s = String::from_utf8_lossy(bytes(p, n));
    fmt::all_in_class(&s, class) as u8
}

/// Appends a decimal integer without constructing an intermediate Str.
#[no_mangle]
pub unsafe extern "C" fn vow_builder_push_int(cell: *mut *mut VowCell, x: i64, unsigned_value: u8) {
    let mut buf = [0; 20];
    let digits = fmt::integer(x, unsigned_value != 0, &mut buf);
    vow_bytes_push(cell, digits.as_ptr(), digits.len() as u64);
}

/// Allocate one finished string for a UTF-8 prefix followed by decimal digits.
#[no_mangle]
pub unsafe extern "C" fn vow_str_append_int(
    prefix: *const u8,
    len: u64,
    x: i64,
    unsigned_value: u8,
    out: *mut StrValue,
) {
    let mut buf = [0; 20];
    let digits = fmt::integer(x, unsigned_value != 0, &mut buf);
    let size = len
        .checked_add(digits.len() as u64)
        .unwrap_or_else(|| crate::alloc::vow_panic("out of memory"));
    let cell = vow_list_new(size, 1, 1, None);
    let p = &mut *payload(cell);
    copy_bytes(prefix, p.data, len as usize);
    copy_bytes(digits.as_ptr(), p.data.add(len as usize), digits.len());
    p.len = size;
    out.write(StrValue {
        cell,
        ptr: p.data,
        len: size,
    });
}

/// Formats the 64-bit bit pattern as a signed or unsigned decimal.
#[no_mangle]
pub unsafe extern "C" fn vow_int_to_str(x: i64, unsigned_value: u8, out: *mut StrValue) {
    out.write(new_str(fmt::integer(x, unsigned_value != 0, &mut [0; 20])));
}

/// The printed form of a float (spec 2.17).
#[no_mangle]
pub unsafe extern "C" fn vow_float_to_str(x: f64, is32: u8, out: *mut StrValue) {
    out.write(new_str(fmt::float(x, is32 != 0).as_bytes()));
}

/// A float with `digits` digits after the point.
#[no_mangle]
pub unsafe extern "C" fn vow_float_fixed(x: f64, digits: i64, out: *mut StrValue) {
    let d = digits.clamp(0, 64) as usize;
    out.write(new_str(fmt::fixed(x, d).as_bytes()));
}

/// Parses a float; NaN with `*ok` 0 when the text is not one.
#[no_mangle]
pub unsafe extern "C" fn vow_str_to_float(p: *const u8, n: u64, ok: *mut u8) -> f64 {
    let s = String::from_utf8_lossy(bytes(p, n));
    match fmt::parse_float(&s) {
        Some(x) => {
            *ok = 1;
            x
        }
        None => {
            *ok = 0;
            f64::NAN
        }
    }
}

/// Float math by operation number, in the order of the IR's `FloatFn`.
#[no_mangle]
pub extern "C" fn vow_float_math(op: u32, x: f64, y: f64) -> f64 {
    match op {
        0 => x.sqrt(),
        1 => x.floor(),
        2 => x.ceil(),
        3 => x.round(),
        4 => x.trunc(),
        5 => x.abs(),
        6 => x.exp(),
        7 => x.ln(),
        8 => x.log10(),
        9 => x.log2(),
        10 => x.sin(),
        11 => x.cos(),
        12 => x.tan(),
        13 => x.asin(),
        14 => x.acos(),
        15 => x.atan(),
        16 => x.powf(y),
        17 => x.atan2(y),
        18 => x % y,
        _ => f64::NAN,
    }
}

/// One line, including its terminator. Empty output signals EOF.
#[no_mangle]
pub unsafe extern "C" fn vow_read_stdin_line(out: *mut StrValue) {
    let mut line = Vec::new();
    let _ = std::io::BufRead::read_until(&mut std::io::stdin().lock(), b'\n', &mut line);
    out.write(new_str(String::from_utf8_lossy(&line).as_bytes()));
}

/// All of standard input as a string.
#[no_mangle]
pub unsafe extern "C" fn vow_read_stdin_all(out: *mut StrValue) {
    let mut b = Vec::new();
    let _ = std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut b);
    out.write(new_str(&b));
}

// ---- Traces --------------------------------------------------------------

/// One range of generated code and the source location it belongs to.
#[repr(C)]
pub struct TraceRange {
    pub func: *const u8,
    pub start: u32,
    pub end: u32,
    pub loc: u32,
    pub _pad: u32,
}

/// A source location in a trace.
#[repr(C)]
pub struct TraceLoc {
    pub func: *const u8,
    pub func_len: u32,
    pub line: u32,
    pub file: *const u8,
    pub file_len: u32,
    pub col: u32,
}

/// The table the compiler embeds in a program.
#[repr(C)]
pub struct TraceTable {
    pub n_ranges: u64,
    pub ranges: *const TraceRange,
    pub n_locs: u64,
    pub locs: *const TraceLoc,
}

static TABLE: AtomicPtr<TraceTable> = AtomicPtr::new(std::ptr::null_mut());

/// Registers the program's trace table; generated `main` calls it first.
#[no_mangle]
pub extern "C" fn vow_rt_set_trace_table(t: *const TraceTable) {
    TABLE.store(t as *mut TraceTable, Ordering::SeqCst);
}

/// The trace table's ranges as absolute addresses sorted by start, so a
/// frame's location is a binary search: an overflow trace walks every frame
/// of a full stack, and a linear scan per frame is frames x ranges. The
/// compiler emits each function's located spans (disjoint) and then one
/// range over the whole function with location 0, which covers what the
/// spans do not; those go in `funcs`.
struct Index {
    spans: Vec<(usize, usize, u32)>,
    funcs: Vec<(usize, usize, u32)>,
}

impl Index {
    unsafe fn new(t: &TraceTable) -> Index {
        let raw = std::slice::from_raw_parts(t.ranges, t.n_ranges as usize);
        let (mut spans, mut funcs): (Vec<_>, Vec<_>) = raw
            .iter()
            .map(|r| {
                let base = r.func as usize;
                (base + r.start as usize, base + r.end as usize, r.loc)
            })
            .partition(|r| r.2 != 0);
        spans.sort_unstable_by_key(|r| r.0);
        funcs.sort_unstable_by_key(|r| r.0);
        Index { spans, funcs }
    }

    fn find(v: &[(usize, usize, u32)], addr: usize) -> Option<u32> {
        let i = v.partition_point(|r| r.0 <= addr).checked_sub(1)?;
        let (_, end, loc) = v[i];
        (addr < end).then_some(loc)
    }

    unsafe fn lookup<'a>(&self, t: &'a TraceTable, addr: usize) -> Option<&'a TraceLoc> {
        let loc = Self::find(&self.spans, addr).or_else(|| Self::find(&self.funcs, addr))?;
        t.locs.add(loc as usize).as_ref()
    }
}

unsafe fn text<'a>(p: *const u8, n: u32) -> &'a str {
    std::str::from_utf8(bytes(p, n as u64)).unwrap_or("?")
}

/// The trace lines for the frames from `fp` up: one per generated frame
/// whose return address maps to a source location.
unsafe fn trace(fp: *const usize) -> String {
    let t = TABLE.load(Ordering::SeqCst);
    if t.is_null() {
        return String::new();
    }
    let t = &*t;
    let index = Index::new(t);
    let mut frames = Vec::new();
    let mut first = true;
    // Deep recursion repeats a few return addresses.
    let mut last: Option<(usize, &TraceLoc)> = None;
    let mut visit = |ret: usize| {
        let loc = match last {
            Some((a, loc)) if a == ret => loc,
            _ => {
                let Some(loc) = index.lookup(t, ret.wrapping_sub(1)) else {
                    return false;
                };
                last = Some((ret, loc));
                loc
            }
        };
        if loc.line != 0 && !(first && text(loc.file, loc.file_len) == "<caller>") {
            frames.push(loc);
        }
        first = false;
        true
    };
    if fp.is_null() {
        #[cfg(windows)]
        walk_windows_frames(&mut visit);
    } else {
        let mut fp = fp;
        while visit(*fp.add(1)) {
            let next = *fp as *const usize;
            if next.is_null() || next <= fp {
                break;
            }
            fp = next;
        }
    }
    let mut s = String::new();
    for (i, loc) in frames.iter().enumerate() {
        match elide(i, frames.len()) {
            Elide::Show => {
                let _ = writeln!(
                    s,
                    "  at {} ({}:{}:{})",
                    text(loc.func, loc.func_len),
                    text(loc.file, loc.file_len),
                    loc.line,
                    loc.col
                );
            }
            Elide::Mark => s.push_str("  ...\n"),
            Elide::Skip => {}
        }
    }
    s
}

/// LLVM uses Windows unwind metadata for both supported architectures.
#[cfg(windows)]
fn walk_windows_frames(mut visit: impl FnMut(usize) -> bool) {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        RtlCaptureContext, RtlLookupFunctionEntry, RtlVirtualUnwind, CONTEXT,
    };

    #[repr(C, align(16))]
    struct AlignedContext(CONTEXT);

    #[cfg(target_arch = "x86_64")]
    let position = |ctx: &CONTEXT| (ctx.Rip, ctx.Rsp);
    #[cfg(target_arch = "aarch64")]
    let position = |ctx: &CONTEXT| (ctx.Pc as usize, ctx.Sp as usize);

    let mut context = AlignedContext(CONTEXT::default());
    // SAFETY: Windows writes this thread's register state into an aligned CONTEXT.
    unsafe { RtlCaptureContext(&mut context.0) };
    let mut started = false;
    loop {
        let (pc, sp) = position(&context.0);
        if pc == 0 {
            break;
        }
        if visit(pc as usize) {
            started = true;
        } else if started {
            break;
        }

        let mut base = 0;
        // SAFETY: pc comes from the current thread's context. The lookup
        // supplies the image base and metadata for precisely this frame.
        let entry = unsafe { RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut()) };
        if entry.is_null() {
            break;
        }
        let mut handler = std::ptr::null_mut();
        let mut frame = 0;
        unsafe {
            RtlVirtualUnwind(
                0,
                base,
                pc,
                entry,
                &mut context.0,
                &mut handler,
                &mut frame,
                std::ptr::null_mut(),
            );
        }
        let (next_pc, next_sp) = position(&context.0);
        if next_sp < sp || (next_sp == sp && next_pc == pc) {
            break;
        }
    }
}

/// Frames kept at each end of a long panic trace (spec 10.5).
pub const TRACE_KEEP: usize = 16;

/// What happens to frame `i` of a trace of `n` frames: a trace of more than
/// twice [`TRACE_KEEP`] frames shows the innermost and outermost
/// `TRACE_KEEP` with one `  ...` line between them.
pub enum Elide {
    Show,
    Mark,
    Skip,
}

pub fn elide(i: usize, n: usize) -> Elide {
    if n <= 2 * TRACE_KEEP || i < TRACE_KEEP || i >= n - TRACE_KEEP {
        Elide::Show
    } else if i == TRACE_KEEP {
        Elide::Mark
    } else {
        Elide::Skip
    }
}

/// Raises a Vow panic from generated code. `fp` is the frame pointer of the
/// generated function that called this one's caller-side wrapper; `kind`
/// picks the message:
///
/// 0 `msg`; 1 integer overflow; 2 division by zero; 3 index `a` out of
/// bounds for length `b`; 4 slice `a..b` out of bounds for length `c`;
/// 5 slice `a..b` is not on a character boundary; 6 shift out of range;
/// 7 value out of range for `msg`; 8 float out of range for `msg`;
/// 9 stack overflow.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_trap(
    kind: u32,
    a: i64,
    b: i64,
    c: i64,
    msg: *const u8,
    msg_len: u64,
    fp: *const usize,
) -> ! {
    let m = String::from_utf8_lossy(bytes(msg, msg_len)).into_owned();
    let text = match kind {
        0 => m,
        1 => "integer overflow".to_owned(),
        2 => "division by zero".to_owned(),
        3 => format!("index {a} out of bounds for length {b}"),
        4 => format!("slice {a}..{b} out of bounds for length {c}"),
        5 => format!("slice {a}..{b} is not on a character boundary"),
        6 => "shift out of range".to_owned(),
        7 => format!("value out of range for {m}"),
        8 => format!("float out of range for {m}"),
        _ => "stack overflow".to_owned(),
    };
    let _ = std::io::stdout().flush();
    let t = trace(fp);
    let mut err = std::io::stderr().lock();
    let _ = write!(err, "panic: {text}\n{t}");
    let _ = err.flush();
    std::process::exit(101)
}

/// End of a program: flushes standard output and, when `VOW_LEAK_CHECK` is
/// set, checks that every cell was released. Returns the exit code.
#[no_mangle]
pub extern "C" fn vow_rt_finish(code: i32) -> i32 {
    let _ = std::io::stdout().flush();
    if code == 0 && std::env::var_os("VOW_LEAK_CHECK").is_some() {
        let n = vow_rt_live_cells();
        if n != 0 {
            let _ = writeln!(
                std::io::stderr(),
                "leak check: {n} cells still allocated at exit"
            );
            return 3;
        }
    }
    code
}

/// For `vow test`: the index of the test to run when the program was started
/// as `<program> --vow-test <index>`, otherwise -1.
#[no_mangle]
pub unsafe extern "C" fn vow_rt_test_index(argc: i32, argv: *const *const u8) -> i64 {
    if argc < 3 || argv.is_null() {
        return -1;
    }
    let arg = |i: usize| std::ffi::CStr::from_ptr((*argv.add(i)).cast()).to_bytes();
    if arg(1) != b"--vow-test" {
        return -1;
    }
    std::str::from_utf8(arg(2))
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(-1)
}
