//! Environment variables, arguments and the working directory (`env`
//! effect, spec 15).

use crate::buf::{need, put, tri, tri_io, utf8, VowBuf};
use crate::error::{status, VowStatus, VOW_E_INVALID_INPUT, VOW_E_NOT_FOUND, VOW_OK};
use std::sync::Mutex;

/// Serializes `set` and `remove`: changing the environment while another
/// thread reads it is undefined behavior in libc on Unix.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn valid_name(n: &str) -> bool {
    !n.is_empty() && !n.contains('=') && !n.contains('\0')
}

/// Reads a variable into `*out`. Missing variables are `VOW_E_NOT_FOUND`;
/// values that are not UTF-8 are `VOW_E_INVALID_INPUT`.
#[no_mangle]
pub unsafe extern "C" fn vow_env_get(name: *const u8, len: usize, out: *mut VowBuf) -> VowStatus {
    tri!(need(out));
    let name = tri!(utf8(name, len));
    if !valid_name(name) {
        return status(VOW_E_INVALID_INPUT);
    }
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match std::env::var(name) {
        Ok(v) => {
            put(out, VowBuf::from_vec(v.into_bytes()));
            VOW_OK
        }
        Err(std::env::VarError::NotPresent) => status(VOW_E_NOT_FOUND),
        Err(std::env::VarError::NotUnicode(_)) => status(VOW_E_INVALID_INPUT),
    }
}

#[no_mangle]
pub unsafe extern "C" fn vow_env_set(
    name: *const u8,
    len: usize,
    value: *const u8,
    value_len: usize,
) -> VowStatus {
    let name = tri!(utf8(name, len));
    let value = tri!(utf8(value, value_len));
    if !valid_name(name) || value.contains('\0') {
        return status(VOW_E_INVALID_INPUT);
    }
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: serialized with every other environment access in this library.
    #[allow(unused_unsafe)]
    unsafe {
        std::env::set_var(name, value)
    };
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_env_remove(name: *const u8, len: usize) -> VowStatus {
    let name = tri!(utf8(name, len));
    if !valid_name(name) {
        return status(VOW_E_INVALID_INPUT);
    }
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    #[allow(unused_unsafe)]
    unsafe {
        std::env::remove_var(name)
    };
    VOW_OK
}

/// All variables as `NAME=value` entries, each followed by a NUL byte,
/// sorted by bytes. Entries that are not UTF-8 are skipped.
#[no_mangle]
pub unsafe extern "C" fn vow_env_vars(out: *mut VowBuf) -> VowStatus {
    tri!(need(out));
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    vars.sort();
    let mut flat = Vec::new();
    for (k, v) in vars {
        flat.extend_from_slice(k.as_bytes());
        flat.push(b'=');
        flat.extend_from_slice(v.as_bytes());
        flat.push(0);
    }
    put(out, VowBuf::from_vec(flat));
    VOW_OK
}

/// The program's arguments, the program name first, each followed by a NUL
/// byte. Arguments that are not UTF-8 are converted lossily.
#[no_mangle]
pub unsafe extern "C" fn vow_env_args(out: *mut VowBuf) -> VowStatus {
    tri!(need(out));
    let mut flat = Vec::new();
    for a in std::env::args_os() {
        flat.extend_from_slice(a.to_string_lossy().as_bytes());
        flat.push(0);
    }
    put(out, VowBuf::from_vec(flat));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_env_cwd(out: *mut VowBuf) -> VowStatus {
    tri!(need(out));
    let d = tri_io!(std::env::current_dir());
    put(
        out,
        VowBuf::from_vec(d.into_os_string().into_encoded_bytes()),
    );
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_env_set_cwd(p: *const u8, len: usize) -> VowStatus {
    let p = tri!(utf8(p, len));
    tri_io!(std::env::set_current_dir(p));
    VOW_OK
}
