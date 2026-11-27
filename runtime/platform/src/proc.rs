//! Child processes, process exit and standard streams (`proc` and `io`
//! effects, spec 15). Arguments are passed as a list, never through a shell.
//! Waiting and pipe I/O run inside the blocking-call hooks.

use crate::blocking;
use crate::buf::{bytes, free_handle, handle, into_handle, put, tri, tri_io, utf8, VowBuf, VowStr};
use crate::error::{io_status, status, VowStatus, VOW_E_CLOSED, VOW_E_INVALID_INPUT, VOW_OK};
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};

pub const VOW_SPAWN_PIPE_STDIN: u32 = 1;
pub const VOW_SPAWN_PIPE_STDOUT: u32 = 2;
pub const VOW_SPAWN_PIPE_STDERR: u32 = 4;
/// Without a pipe flag a stream is inherited; with this flag the streams
/// without a pipe are connected to the null device instead.
pub const VOW_SPAWN_NULL_UNPIPED: u32 = 8;

/// Result of `vow_proc_run`.
#[repr(C)]
#[derive(Debug)]
pub struct VowOutput {
    /// Exit code, or `-signal` when a Unix signal ended the process.
    pub code: i32,
    pub stdout: VowBuf,
    pub stderr: VowBuf,
}

pub struct VowChild(Child);

unsafe fn command(
    cmd: VowStr,
    args: *const VowStr,
    nargs: usize,
    cwd: VowStr,
) -> Result<Command, VowStatus> {
    let mut c = Command::new(utf8(cmd.ptr, cmd.len)?);
    if nargs != 0 {
        if args.is_null() {
            return Err(status(VOW_E_INVALID_INPUT));
        }
        for a in std::slice::from_raw_parts(args, nargs) {
            c.arg(utf8(a.ptr, a.len)?);
        }
    }
    if cwd.len != 0 {
        c.current_dir(utf8(cwd.ptr, cwd.len)?);
    }
    Ok(c)
}

fn exit_code(s: std::process::ExitStatus) -> i32 {
    if let Some(c) = s.code() {
        return c;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = s.signal() {
            return -sig;
        }
    }
    -1
}

/// Runs a command to completion with its output captured. `cwd` with length
/// 0 inherits the current directory. A command that cannot be found is
/// `VOW_E_NOT_FOUND`; a nonzero exit is not an error.
#[no_mangle]
pub unsafe extern "C" fn vow_proc_run(
    cmd: VowStr,
    args: *const VowStr,
    nargs: usize,
    cwd: VowStr,
    out: *mut VowOutput,
) -> VowStatus {
    let mut c = tri!(command(cmd, args, nargs, cwd));
    c.stdin(Stdio::null());
    let o = tri_io!(blocking::run(|| c.output()));
    put(
        out,
        VowOutput {
            code: exit_code(o.status),
            stdout: VowBuf::from_vec(o.stdout),
            stderr: VowBuf::from_vec(o.stderr),
        },
    );
    VOW_OK
}

/// Starts a command without waiting. `flags` combines `VOW_SPAWN_*`.
#[no_mangle]
pub unsafe extern "C" fn vow_proc_spawn(
    cmd: VowStr,
    args: *const VowStr,
    nargs: usize,
    cwd: VowStr,
    flags: u32,
    out: *mut *mut VowChild,
) -> VowStatus {
    let mut c = tri!(command(cmd, args, nargs, cwd));
    let pick = |bit: u32| {
        if flags & bit != 0 {
            Stdio::piped()
        } else if flags & VOW_SPAWN_NULL_UNPIPED != 0 {
            Stdio::null()
        } else {
            Stdio::inherit()
        }
    };
    c.stdin(pick(VOW_SPAWN_PIPE_STDIN))
        .stdout(pick(VOW_SPAWN_PIPE_STDOUT))
        .stderr(pick(VOW_SPAWN_PIPE_STDERR));
    let child = tri_io!(c.spawn());
    put(out, into_handle(VowChild(child)));
    VOW_OK
}

/// Waits for the child to exit and stores its exit code (see `VowOutput`).
/// Closes the child's stdin first so a child reading it sees end of input.
#[no_mangle]
pub unsafe extern "C" fn vow_child_wait(c: *mut VowChild, code: *mut i32) -> VowStatus {
    let c = tri!(handle(c));
    drop(c.0.stdin.take());
    let s = tri_io!(blocking::run(|| c.0.wait()));
    put(code, exit_code(s));
    VOW_OK
}

/// Forcibly ends the child (SIGKILL or TerminateProcess).
#[no_mangle]
pub unsafe extern "C" fn vow_child_kill(c: *mut VowChild) -> VowStatus {
    let c = tri!(handle(c));
    io_status(c.0.kill())
}

#[no_mangle]
pub unsafe extern "C" fn vow_child_id(c: *mut VowChild) -> u32 {
    c.as_ref().map_or(0, |c| c.0.id())
}

/// Writes all of `data` to the child's piped stdin.
#[no_mangle]
pub unsafe extern "C" fn vow_child_write_stdin(
    c: *mut VowChild,
    data: *const u8,
    len: usize,
) -> VowStatus {
    let c = tri!(handle(c));
    let Some(stdin) = c.0.stdin.as_mut() else {
        return status(VOW_E_CLOSED);
    };
    io_status(blocking::run(|| stdin.write_all(bytes(data, len))))
}

#[no_mangle]
pub unsafe extern "C" fn vow_child_close_stdin(c: *mut VowChild) -> VowStatus {
    let c = tri!(handle(c));
    drop(c.0.stdin.take());
    VOW_OK
}

unsafe fn read_pipe(
    r: Option<&mut impl Read>,
    dst: *mut u8,
    cap: usize,
    n: *mut usize,
) -> VowStatus {
    let Some(r) = r else {
        return status(VOW_E_CLOSED);
    };
    let dst: &mut [u8] = if cap == 0 {
        &mut []
    } else {
        std::slice::from_raw_parts_mut(dst, cap)
    };
    put(n, tri_io!(blocking::run(|| r.read(dst))));
    VOW_OK
}

/// Reads from the child's piped stdout; `*n` is 0 at end of stream.
#[no_mangle]
pub unsafe extern "C" fn vow_child_read_stdout(
    c: *mut VowChild,
    dst: *mut u8,
    cap: usize,
    n: *mut usize,
) -> VowStatus {
    let c = tri!(handle(c));
    read_pipe(c.0.stdout.as_mut(), dst, cap, n)
}

/// Reads from the child's piped stderr; `*n` is 0 at end of stream.
#[no_mangle]
pub unsafe extern "C" fn vow_child_read_stderr(
    c: *mut VowChild,
    dst: *mut u8,
    cap: usize,
    n: *mut usize,
) -> VowStatus {
    let c = tri!(handle(c));
    read_pipe(c.0.stderr.as_mut(), dst, cap, n)
}

/// Releases the handle without waiting or killing; the child keeps running.
#[no_mangle]
pub unsafe extern "C" fn vow_child_free(c: *mut VowChild) {
    free_handle(c);
}

#[no_mangle]
pub extern "C" fn vow_proc_pid() -> u32 {
    std::process::id()
}

/// Flushes standard output and error and ends the process. Handles are not
/// released (spec 3.9).
#[no_mangle]
pub extern "C" fn vow_proc_exit(code: i32) -> ! {
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    std::process::exit(code)
}

/// Writes all of `data` to standard output (`fd` 1) or standard error (2).
#[no_mangle]
pub unsafe extern "C" fn vow_io_write(fd: u32, data: *const u8, len: usize) -> VowStatus {
    let data = bytes(data, len);
    match fd {
        1 => io_status(std::io::stdout().lock().write_all(data)),
        2 => io_status(std::io::stderr().lock().write_all(data)),
        _ => status(VOW_E_INVALID_INPUT),
    }
}

/// Flushes standard output.
#[no_mangle]
pub extern "C" fn vow_io_flush() -> VowStatus {
    io_status(std::io::stdout().flush())
}

/// Reads up to `cap` bytes of standard input; `*n` is 0 at end of input.
#[no_mangle]
pub unsafe extern "C" fn vow_io_read_stdin(dst: *mut u8, cap: usize, n: *mut usize) -> VowStatus {
    let mut stdin = std::io::stdin().lock();
    read_pipe(Some(&mut stdin), dst, cap, n)
}
