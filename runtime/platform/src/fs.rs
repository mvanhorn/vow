//! Files and directories (`fs` effect, spec 15). Every call that touches the
//! file system runs inside the blocking-call hooks.

use crate::blocking;
use crate::buf::{
    free_handle, into_handle, need, put, shared, slice, slice_mut, tri, tri_io, utf8, VowBuf,
    VowStr,
};
use crate::error::{io_status, VowStatus, VOW_OK};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::UNIX_EPOCH;

pub const VOW_OPEN_READ: u32 = 1;
pub const VOW_OPEN_WRITE: u32 = 2;
pub const VOW_OPEN_APPEND: u32 = 4;
pub const VOW_OPEN_CREATE: u32 = 8;
pub const VOW_OPEN_TRUNCATE: u32 = 16;
pub const VOW_OPEN_CREATE_NEW: u32 = 32;

pub const VOW_FILE_KIND_OTHER: u8 = 0;
pub const VOW_FILE_KIND_FILE: u8 = 1;
pub const VOW_FILE_KIND_DIR: u8 = 2;
pub const VOW_FILE_KIND_SYMLINK: u8 = 3;

/// Result of `vow_fs_metadata`.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct VowMetadata {
    pub size: u64,
    /// Nanoseconds since the Unix epoch; 0 when the OS does not report it.
    pub modified_ns: i64,
    /// One of the `VOW_FILE_KIND_*` values.
    pub kind: u8,
    pub readonly: u8,
}

/// An open file handle.
pub struct VowFile(File);

unsafe fn path<'a>(p: *const u8, len: usize) -> Result<&'a Path, VowStatus> {
    utf8(p, len).map(Path::new)
}

/// Reads a whole file into `*out`.
#[no_mangle]
pub unsafe extern "C" fn vow_fs_read(p: *const u8, len: usize, out: *mut VowBuf) -> VowStatus {
    tri!(need(out));
    let p = tri!(path(p, len));
    let data = tri_io!(blocking::run(|| fs::read(p)));
    put(out, VowBuf::from_vec(data));
    VOW_OK
}

/// Creates or truncates a file and writes `data` to it.
#[no_mangle]
pub unsafe extern "C" fn vow_fs_write(
    p: *const u8,
    len: usize,
    data: *const u8,
    data_len: usize,
) -> VowStatus {
    let p = tri!(path(p, len));
    let data = tri!(slice(data, data_len));
    io_status(blocking::run(|| fs::write(p, data)))
}

/// Appends `data` to a file, creating it if needed.
#[no_mangle]
pub unsafe extern "C" fn vow_fs_append(
    p: *const u8,
    len: usize,
    data: *const u8,
    data_len: usize,
) -> VowStatus {
    let p = tri!(path(p, len));
    let data = tri!(slice(data, data_len));
    io_status(blocking::run(|| {
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(p)?
            .write_all(data)
    }))
}

/// Sets `*out` to 1 if something exists at the path, else 0. Fails only for
/// errors other than "not found" (for example permission denied).
#[no_mangle]
pub unsafe extern "C" fn vow_fs_exists(p: *const u8, len: usize, out: *mut u8) -> VowStatus {
    tri!(need(out));
    let p = tri!(path(p, len));
    let found = tri_io!(blocking::run(|| p.try_exists()));
    put(out, found as u8);
    VOW_OK
}

/// Reads metadata without following a final symbolic link.
#[no_mangle]
pub unsafe extern "C" fn vow_fs_metadata(
    p: *const u8,
    len: usize,
    out: *mut VowMetadata,
) -> VowStatus {
    tri!(need(out));
    let p = tri!(path(p, len));
    let m = tri_io!(blocking::run(|| fs::symlink_metadata(p)));
    let ft = m.file_type();
    let kind = if ft.is_symlink() {
        VOW_FILE_KIND_SYMLINK
    } else if ft.is_dir() {
        VOW_FILE_KIND_DIR
    } else if ft.is_file() {
        VOW_FILE_KIND_FILE
    } else {
        VOW_FILE_KIND_OTHER
    };
    let modified_ns = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos().min(i64::MAX as u128) as i64);
    put(
        out,
        VowMetadata {
            size: m.len(),
            modified_ns,
            kind,
            readonly: m.permissions().readonly() as u8,
        },
    );
    VOW_OK
}

/// Lists a directory's entry names, sorted by bytes, each followed by a NUL
/// byte, into `*out`. `.` and `..` are not included.
#[no_mangle]
pub unsafe extern "C" fn vow_fs_list_dir(p: *const u8, len: usize, out: *mut VowBuf) -> VowStatus {
    tri!(need(out));
    let p = tri!(path(p, len));
    let names = tri_io!(blocking::run(|| -> std::io::Result<Vec<Vec<u8>>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(p)? {
            names.push(entry?.file_name().as_encoded_bytes().to_vec());
        }
        names.sort();
        Ok(names)
    }));
    let mut flat = Vec::with_capacity(names.iter().map(|n| n.len() + 1).sum());
    for n in names {
        flat.extend_from_slice(&n);
        flat.push(0);
    }
    put(out, VowBuf::from_vec(flat));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_fs_create_dir(p: *const u8, len: usize) -> VowStatus {
    let p = tri!(path(p, len));
    io_status(blocking::run(|| fs::create_dir(p)))
}

#[no_mangle]
pub unsafe extern "C" fn vow_fs_create_dir_all(p: *const u8, len: usize) -> VowStatus {
    let p = tri!(path(p, len));
    io_status(blocking::run(|| fs::create_dir_all(p)))
}

/// Removes a file, a symbolic link or an empty directory.
#[no_mangle]
pub unsafe extern "C" fn vow_fs_remove(p: *const u8, len: usize) -> VowStatus {
    let p = tri!(path(p, len));
    io_status(blocking::run(|| {
        if fs::symlink_metadata(p)?.is_dir() {
            fs::remove_dir(p)
        } else {
            fs::remove_file(p)
        }
    }))
}

#[no_mangle]
pub unsafe extern "C" fn vow_fs_remove_dir_all(p: *const u8, len: usize) -> VowStatus {
    let p = tri!(path(p, len));
    io_status(blocking::run(|| fs::remove_dir_all(p)))
}

#[no_mangle]
pub unsafe extern "C" fn vow_fs_rename(from: VowStr, to: VowStr) -> VowStatus {
    let from = tri!(path(from.ptr, from.len));
    let to = tri!(path(to.ptr, to.len));
    io_status(blocking::run(|| fs::rename(from, to)))
}

/// Copies a file's contents and permissions.
#[no_mangle]
pub unsafe extern "C" fn vow_fs_copy(from: VowStr, to: VowStr) -> VowStatus {
    let from = tri!(path(from.ptr, from.len));
    let to = tri!(path(to.ptr, to.len));
    io_status(blocking::run(|| fs::copy(from, to).map(|_| ())))
}

/// Writes the system temporary directory's path into `*out`.
#[no_mangle]
pub unsafe extern "C" fn vow_fs_temp_dir(out: *mut VowBuf) -> VowStatus {
    tri!(need(out));
    let dir = std::env::temp_dir();
    put(
        out,
        VowBuf::from_vec(dir.into_os_string().into_encoded_bytes()),
    );
    VOW_OK
}

/// Opens a file with a combination of `VOW_OPEN_*` flags.
#[no_mangle]
pub unsafe extern "C" fn vow_file_open(
    p: *const u8,
    len: usize,
    flags: u32,
    out: *mut *mut VowFile,
) -> VowStatus {
    tri!(need(out));
    let p = tri!(path(p, len));
    let mut o = OpenOptions::new();
    o.read(flags & VOW_OPEN_READ != 0)
        .write(flags & VOW_OPEN_WRITE != 0)
        .append(flags & VOW_OPEN_APPEND != 0)
        .create(flags & VOW_OPEN_CREATE != 0)
        .truncate(flags & VOW_OPEN_TRUNCATE != 0)
        .create_new(flags & VOW_OPEN_CREATE_NEW != 0);
    let f = tri_io!(blocking::run(|| o.open(p)));
    put(out, into_handle(VowFile(f)));
    VOW_OK
}

/// Reads up to `cap` bytes into `dst`; `*n` is 0 at end of file.
#[no_mangle]
pub unsafe extern "C" fn vow_file_read(
    f: *mut VowFile,
    dst: *mut u8,
    cap: usize,
    n: *mut usize,
) -> VowStatus {
    tri!(need(n));
    let f = tri!(shared(f));
    let dst = tri!(slice_mut(dst, cap));
    let got = tri_io!(blocking::run(|| (&f.0).read(dst)));
    put(n, got);
    VOW_OK
}

/// Writes all of `data`.
#[no_mangle]
pub unsafe extern "C" fn vow_file_write(f: *mut VowFile, data: *const u8, len: usize) -> VowStatus {
    let f = tri!(shared(f));
    let data = tri!(slice(data, len));
    io_status(blocking::run(|| (&f.0).write_all(data)))
}

/// Flushes buffered writes to the operating system. File handles are not
/// buffered in the platform layer, so this only reports earlier errors.
#[no_mangle]
pub unsafe extern "C" fn vow_file_flush(f: *mut VowFile) -> VowStatus {
    let f = tri!(shared(f));
    io_status((&f.0).flush())
}

/// Waits until the file's contents and metadata reach the disk.
#[no_mangle]
pub unsafe extern "C" fn vow_file_sync(f: *mut VowFile) -> VowStatus {
    let f = tri!(shared(f));
    io_status(blocking::run(|| f.0.sync_all()))
}

/// Closes a file handle. Null is a no-op.
#[no_mangle]
pub unsafe extern "C" fn vow_file_close(f: *mut VowFile) {
    free_handle(f);
}
