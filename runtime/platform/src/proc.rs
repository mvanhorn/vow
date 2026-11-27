//! Child processes, process exit and standard streams (`proc` and `io`
//! effects, spec 15). Arguments are passed as a list, never through a shell.
//! Waiting and pipe I/O run inside the blocking-call hooks.

use crate::blocking;
use crate::buf::{
    handle, into_handle, need, put, slice, slice_mut, tri, tri_io, utf8, VowBuf, VowStr,
};
use crate::error::{io_status, status, VowStatus, VOW_E_CLOSED, VOW_E_INVALID_INPUT, VOW_OK};
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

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

pub struct VowChild {
    child: Child,
    /// Set once `vow_child_wait` has collected the exit status.
    waited: bool,
}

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
        if nargs > isize::MAX as usize / std::mem::size_of::<VowStr>() {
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
    tri!(need(out));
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
    tri!(need(out));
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
    put(
        out,
        into_handle(VowChild {
            child,
            waited: false,
        }),
    );
    VOW_OK
}

/// Waits for the child to exit and stores its exit code (see `VowOutput`).
/// Closes the child's stdin first so a child reading it sees end of input.
#[no_mangle]
pub unsafe extern "C" fn vow_child_wait(c: *mut VowChild, code: *mut i32) -> VowStatus {
    let c = tri!(handle(c));
    drop(c.child.stdin.take());
    let s = tri_io!(blocking::run(|| c.child.wait()));
    c.waited = true;
    put(code, exit_code(s));
    VOW_OK
}

/// Forcibly ends the child (SIGKILL or TerminateProcess).
#[no_mangle]
pub unsafe extern "C" fn vow_child_kill(c: *mut VowChild) -> VowStatus {
    let c = tri!(handle(c));
    io_status(c.child.kill())
}

#[no_mangle]
pub unsafe extern "C" fn vow_child_id(c: *mut VowChild) -> u32 {
    c.as_ref().map_or(0, |c| c.child.id())
}

/// Writes all of `data` to the child's piped stdin.
#[no_mangle]
pub unsafe extern "C" fn vow_child_write_stdin(
    c: *mut VowChild,
    data: *const u8,
    len: usize,
) -> VowStatus {
    let c = tri!(handle(c));
    let Some(stdin) = c.child.stdin.as_mut() else {
        return status(VOW_E_CLOSED);
    };
    let data = tri!(slice(data, len));
    io_status(blocking::run(|| stdin.write_all(data)))
}

#[no_mangle]
pub unsafe extern "C" fn vow_child_close_stdin(c: *mut VowChild) -> VowStatus {
    let c = tri!(handle(c));
    drop(c.child.stdin.take());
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
    tri!(need(n));
    let dst = tri!(slice_mut(dst, cap));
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
    read_pipe(c.child.stdout.as_mut(), dst, cap, n)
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
    read_pipe(c.child.stderr.as_mut(), dst, cap, n)
}

/// Releases the handle without waiting or killing; the child keeps running.
/// A child that was never waited for is handed to a background reaper,
/// which collects its exit status when it ends, so it never lingers as a
/// zombie process.
#[no_mangle]
pub unsafe extern "C" fn vow_child_free(c: *mut VowChild) {
    if c.is_null() {
        return;
    }
    let mut c = Box::from_raw(c);
    if !c.waited {
        drop(c.child.stdin.take());
        reap_later(c.child);
    }
}

struct Reaper {
    children: Mutex<Vec<Child>>,
    wake: Condvar,
}

static REAPER: OnceLock<Reaper> = OnceLock::new();

fn reap_later(mut child: Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    let r = REAPER.get_or_init(|| Reaper {
        children: Mutex::new(Vec::new()),
        wake: Condvar::new(),
    });
    if !REAPER_RUNNING.swap(true, Ordering::AcqRel) {
        let spawned = std::thread::Builder::new()
            .name("vow-reaper".into())
            .spawn(move || reaper_loop(r));
        if spawned.is_err() {
            // No thread to reap with: wait for this child here rather than
            // leave a zombie, and try to start the reaper again next time.
            REAPER_RUNNING.store(false, Ordering::Release);
            let _ = blocking::run(|| child.wait());
            return;
        }
    }
    r.children
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(child);
    r.wake.notify_one();
}

static REAPER_RUNNING: AtomicBool = AtomicBool::new(false);

fn reaper_loop(r: &Reaper) {
    let mut list = r.children.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        list.retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_)) | Err(_)));
        list = if list.is_empty() {
            r.wake.wait(list).unwrap_or_else(|e| e.into_inner())
        } else {
            r.wake
                .wait_timeout(list, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0
        };
    }
}

/// Number of freed children the reaper has not collected yet. For tests.
#[no_mangle]
pub extern "C" fn vow_proc_reaper_pending() -> usize {
    REAPER.get().map_or(0, |r| {
        r.children.lock().unwrap_or_else(|e| e.into_inner()).len()
    })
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
    let data = tri!(slice(data, len));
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
