//! Helpers shared by the C ABI tests. The tests declare the functions they
//! call in `extern "C"` blocks, as C code would, and link the library with
//! `use vow_platform as _`, so every call goes through the exported symbol.

#![allow(dead_code)]

use std::process::Command;
pub use vow_platform::buf::{VowBuf, VowStr};

pub fn vs(s: &str) -> VowStr {
    VowStr {
        ptr: s.as_ptr(),
        len: s.len(),
    }
}

extern "C" {
    pub fn vow_buf_free(buf: VowBuf);
    pub fn vow_last_os_error() -> i32;
}

/// Copies a returned buffer into a `Vec` and frees it through the ABI.
pub fn take(b: VowBuf) -> Vec<u8> {
    let v = if b.ptr.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(b.ptr, b.len) }.to_vec()
    };
    unsafe { vow_buf_free(b) };
    v
}

pub fn take_str(b: VowBuf) -> String {
    String::from_utf8(take(b)).expect("utf-8")
}

/// Splits a NUL-terminated list.
pub fn nul_list(b: VowBuf) -> Vec<String> {
    take_str(b)
        .split_terminator('\0')
        .map(str::to_owned)
        .collect()
}

/// A fresh scratch directory under the system temp dir.
pub fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "vow-platform-{}-{}-{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Re-runs the current test binary on one test with `VOW_CHILD=<mode>`, for
/// behavior that ends the process (panics, exit). Returns (code, stderr).
pub fn run_child(test: &str, mode: &str) -> (i32, String) {
    let exe = std::env::current_exe().unwrap();
    let out = Command::new(exe)
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env("VOW_CHILD", mode)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The child mode this process was started in: `VOW_CHILD=<mode>` in the
/// environment, or a `vow-child-<mode>` argument (which libtest treats as one
/// more name filter, matching nothing).
pub fn child_mode() -> Option<String> {
    std::env::args()
        .find_map(|a| a.strip_prefix("vow-child-").map(str::to_owned))
        .or_else(|| std::env::var("VOW_CHILD").ok())
}
