//! Processes, standard streams, environment, time, threads, parkers and
//! coroutines through the C ABI. Child processes are this test binary itself,
//! re-run in a child mode, so the tests need no shell or external tool and
//! behave the same on every OS.

#![allow(improper_ctypes)]

mod common;

use common::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use vow_platform as _;
use vow_platform::coro::VowCoro;
use vow_platform::proc::{VowChild, VowOutput};
use vow_platform::thread::{VowParker, VowThread};

extern "C" {
    fn vow_platform_abi_version() -> u32;
    fn vow_proc_run(
        cmd: VowStr,
        args: *const VowStr,
        n: usize,
        cwd: VowStr,
        out: *mut VowOutput,
    ) -> i32;
    fn vow_proc_spawn(
        cmd: VowStr,
        args: *const VowStr,
        n: usize,
        cwd: VowStr,
        flags: u32,
        out: *mut *mut VowChild,
    ) -> i32;
    fn vow_child_wait(c: *mut VowChild, code: *mut i32) -> i32;
    fn vow_child_kill(c: *mut VowChild) -> i32;
    fn vow_child_id(c: *mut VowChild) -> u32;
    fn vow_child_write_stdin(c: *mut VowChild, d: *const u8, len: usize) -> i32;
    fn vow_child_close_stdin(c: *mut VowChild) -> i32;
    fn vow_child_read_stdout(c: *mut VowChild, dst: *mut u8, cap: usize, n: *mut usize) -> i32;
    fn vow_child_read_stderr(c: *mut VowChild, dst: *mut u8, cap: usize, n: *mut usize) -> i32;
    fn vow_child_free(c: *mut VowChild);
    fn vow_proc_pid() -> u32;
    fn vow_proc_exit(code: i32) -> !;
    fn vow_io_write(fd: u32, d: *const u8, len: usize) -> i32;
    fn vow_io_flush() -> i32;
    fn vow_io_read_stdin(dst: *mut u8, cap: usize, n: *mut usize) -> i32;
    fn vow_env_get(name: *const u8, len: usize, out: *mut VowBuf) -> i32;
    fn vow_env_set(name: *const u8, len: usize, v: *const u8, vl: usize) -> i32;
    fn vow_env_remove(name: *const u8, len: usize) -> i32;
    fn vow_env_vars(out: *mut VowBuf) -> i32;
    fn vow_env_args(out: *mut VowBuf) -> i32;
    fn vow_env_cwd(out: *mut VowBuf) -> i32;
    fn vow_time_monotonic_ns() -> u64;
    fn vow_time_wall_ns() -> i64;
    fn vow_time_sleep_ns(ns: u64);
    fn vow_thread_spawn(
        entry: Option<extern "C" fn(*mut c_void)>,
        arg: *mut c_void,
        stack: usize,
        out: *mut *mut VowThread,
    ) -> i32;
    fn vow_thread_join(t: *mut VowThread) -> i32;
    fn vow_thread_available_parallelism() -> usize;
    fn vow_thread_current_id() -> u64;
    fn vow_thread_yield();
    fn vow_parker_new() -> *mut VowParker;
    fn vow_parker_park(p: *mut VowParker, timeout_ns: u64, woken: *mut u8) -> i32;
    fn vow_parker_unpark(p: *mut VowParker) -> i32;
    fn vow_parker_free(p: *mut VowParker);
    fn vow_coro_new(
        stack: usize,
        entry: Option<extern "C" fn(*mut c_void, *mut VowCoro, u64) -> u64>,
        arg: *mut c_void,
        out: *mut *mut VowCoro,
    ) -> i32;
    fn vow_coro_new_child(
        parent: *mut VowCoro,
        stack: usize,
        entry: Option<extern "C" fn(*mut c_void, *mut VowCoro, u64) -> u64>,
        arg: *mut c_void,
        out: *mut *mut VowCoro,
    ) -> i32;
    fn vow_coro_resume(c: *mut VowCoro, input: u64, value: *mut u64, done: *mut u8) -> i32;
    fn vow_coro_suspend(c: *mut VowCoro, value: u64) -> u64;
    fn vow_coro_current() -> *mut VowCoro;
    fn vow_coro_cancel(c: *mut VowCoro);
    fn vow_coro_cancelled() -> u8;
    fn vow_coro_is_done(c: *mut VowCoro) -> u8;
    fn vow_coro_free(c: *mut VowCoro);
}

const OK: i32 = 0;
const NOT_FOUND: i32 = 1;
const INVALID_INPUT: i32 = 4;

/// Child mode: echo stdin and arguments, write to stderr, exit 7.
fn echo_child() -> ! {
    let mut input = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let mut n = 0;
        assert_eq!(
            unsafe { vow_io_read_stdin(chunk.as_mut_ptr(), chunk.len(), &mut n) },
            OK
        );
        if n == 0 {
            break;
        }
        input.extend_from_slice(&chunk[..n]);
    }
    let mut args = VowBuf::EMPTY;
    unsafe { vow_env_args(&mut args) };
    let args = nul_list(args);
    let msg = format!(
        "<<{}|{}>>",
        String::from_utf8_lossy(&input),
        args[1..].join(",")
    );
    unsafe {
        vow_io_write(1, msg.as_ptr(), msg.len());
        vow_io_write(2, b"to-stderr".as_ptr(), 9);
        vow_io_flush();
        vow_proc_exit(7)
    }
}

fn between(s: &str) -> &str {
    let a = s.find("<<").expect("marker") + 2;
    let b = s.rfind(">>").expect("marker");
    &s[a..b]
}

fn self_cmd(test: &str, mode: &str) -> (String, Vec<String>) {
    let exe = std::env::current_exe()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    (
        exe,
        vec![
            test.to_owned(),
            "--exact".to_owned(),
            "--nocapture".to_owned(),
            format!("vow-child-{mode}"),
            "two words".to_owned(),
            "quote\"d".to_owned(),
        ],
    )
}

#[test]
fn abi_version() {
    assert_eq!(unsafe { vow_platform_abi_version() }, 3);
}

#[test]
fn proc_run_captures_output_and_exit_code() {
    if child_mode().as_deref() == Some("echo") {
        echo_child();
    }
    let (exe, args) = self_cmd("proc_run_captures_output_and_exit_code", "echo");
    let argv: Vec<VowStr> = args.iter().map(|a| vs(a)).collect();
    let mut out = VowOutput {
        code: -99,
        stdout: VowBuf::EMPTY,
        stderr: VowBuf::EMPTY,
    };
    let st = unsafe { vow_proc_run(vs(&exe), argv.as_ptr(), argv.len(), vs(""), &mut out) };
    assert_eq!(st, OK);
    assert_eq!(out.code, 7);
    let stdout = take_str(out.stdout);
    assert_eq!(
        between(&stdout),
        "|proc_run_captures_output_and_exit_code,--exact,--nocapture,vow-child-echo,two words,quote\"d"
    );
    assert!(take_str(out.stderr).contains("to-stderr"));
}

#[test]
fn proc_spawn_pipes() {
    if child_mode().as_deref() == Some("echo") {
        echo_child();
    }
    let (exe, args) = self_cmd("proc_spawn_pipes", "echo");
    let argv: Vec<VowStr> = args.iter().map(|a| vs(a)).collect();
    let mut child: *mut VowChild = std::ptr::null_mut();
    unsafe {
        let st = vow_proc_spawn(
            vs(&exe),
            argv.as_ptr(),
            argv.len(),
            vs(""),
            1 | 2 | 4,
            &mut child,
        );
        assert_eq!(st, OK);
        assert_ne!(vow_child_id(child), 0);
        assert_eq!(vow_child_write_stdin(child, b"ping".as_ptr(), 4), OK);
        assert_eq!(vow_child_close_stdin(child), OK);
        let mut stdout = Vec::new();
        let mut chunk = [0u8; 256];
        loop {
            let mut n = 0;
            assert_eq!(
                vow_child_read_stdout(child, chunk.as_mut_ptr(), 256, &mut n),
                OK
            );
            if n == 0 {
                break;
            }
            stdout.extend_from_slice(&chunk[..n]);
        }
        let mut n = 0;
        assert_eq!(
            vow_child_read_stderr(child, chunk.as_mut_ptr(), 256, &mut n),
            OK
        );
        let mut code = 0;
        assert_eq!(vow_child_wait(child, &mut code), OK);
        assert_eq!(code, 7);
        vow_child_free(child);
        let s = String::from_utf8(stdout).unwrap();
        assert!(between(&s).starts_with("ping|proc_spawn_pipes"), "{s}");
    }
}

#[test]
fn proc_spawn_kill_and_missing_command() {
    if child_mode().as_deref() == Some("sleep") {
        std::thread::sleep(std::time::Duration::from_secs(60));
        std::process::exit(0);
    }
    let (exe, mut args) = self_cmd("proc_spawn_kill_and_missing_command", "sleep");
    args.truncate(4);
    let argv: Vec<VowStr> = args.iter().map(|a| vs(a)).collect();
    unsafe {
        let mut child: *mut VowChild = std::ptr::null_mut();
        let st = vow_proc_spawn(vs(&exe), argv.as_ptr(), argv.len(), vs(""), 8, &mut child);
        assert_eq!(st, OK);
        assert_eq!(vow_child_kill(child), OK);
        let mut code = 0;
        assert_eq!(vow_child_wait(child, &mut code), OK);
        assert_ne!(code, 0);
        vow_child_free(child);
        let mut out = VowOutput {
            code: 0,
            stdout: VowBuf::EMPTY,
            stderr: VowBuf::EMPTY,
        };
        let st = vow_proc_run(
            vs("vow-no-such-command-xyz"),
            std::ptr::null(),
            0,
            vs(""),
            &mut out,
        );
        assert_eq!(st, NOT_FOUND);
        assert!(vow_proc_pid() > 0);
    }
}

#[test]
fn environment() {
    let k = "VOW_PLATFORM_TEST_VAR";
    let mut out = VowBuf::EMPTY;
    unsafe {
        assert_eq!(vow_env_get(k.as_ptr(), k.len(), &mut out), NOT_FOUND);
        assert_eq!(
            vow_env_set(k.as_ptr(), k.len(), "värde".as_ptr(), "värde".len()),
            OK
        );
        assert_eq!(vow_env_get(k.as_ptr(), k.len(), &mut out), OK);
        assert_eq!(take_str(out), "värde");
        let mut out = VowBuf::EMPTY;
        let mut all = VowBuf::EMPTY;
        assert_eq!(vow_env_vars(&mut all), OK);
        let all = nul_list(all);
        assert!(all.contains(&format!("{k}=värde")));
        let mut sorted = all.clone();
        sorted.sort();
        assert_eq!(all, sorted);
        assert_eq!(vow_env_remove(k.as_ptr(), k.len()), OK);
        assert_eq!(vow_env_get(k.as_ptr(), k.len(), &mut out), NOT_FOUND);
        assert_eq!(
            vow_env_set(b"A=B".as_ptr(), 3, b"x".as_ptr(), 1),
            INVALID_INPUT
        );
        assert_eq!(vow_env_get(std::ptr::null(), 0, &mut out), INVALID_INPUT);
        let mut cwd = VowBuf::EMPTY;
        assert_eq!(vow_env_cwd(&mut cwd), OK);
        assert_eq!(
            take_str(cwd),
            std::env::current_dir().unwrap().to_str().unwrap()
        );
    }
}

#[test]
fn clocks() {
    unsafe {
        let a = vow_time_monotonic_ns();
        vow_time_sleep_ns(20_000_000);
        let b = vow_time_monotonic_ns();
        assert!(b - a >= 15_000_000, "slept {} ns", b - a);
        let wall = vow_time_wall_ns();
        // After 2026-01-01 and before 2100.
        assert!(wall > 1_767_225_600_000_000_000 && wall < 4_102_444_800_000_000_000);
    }
}

static THREAD_SUM: AtomicU64 = AtomicU64::new(0);
extern "C" fn add_entry(arg: *mut c_void) {
    THREAD_SUM.fetch_add(arg as u64, Ordering::SeqCst);
    unsafe { vow_thread_yield() };
}

#[test]
fn threads() {
    unsafe {
        assert!(vow_thread_available_parallelism() >= 1);
        let me = vow_thread_current_id();
        assert_ne!(me, 0);
        assert_eq!(me, vow_thread_current_id());
        let mut hs = Vec::new();
        for i in 1..=10u64 {
            let mut t: *mut VowThread = std::ptr::null_mut();
            assert_eq!(
                vow_thread_spawn(Some(add_entry), i as *mut c_void, 0, &mut t),
                OK
            );
            hs.push(t);
        }
        for t in hs {
            assert_eq!(vow_thread_join(t), OK);
        }
        assert_eq!(
            vow_thread_spawn(None, std::ptr::null_mut(), 0, &mut std::ptr::null_mut()),
            INVALID_INPUT
        );
    }
    assert_eq!(THREAD_SUM.load(Ordering::SeqCst), 55);
}

#[test]
fn parker() {
    unsafe {
        let p = vow_parker_new();
        let mut woken = 9u8;
        assert_eq!(vow_parker_park(p, 1_000_000, &mut woken), OK);
        assert_eq!(woken, 0, "timed out");
        assert_eq!(vow_parker_unpark(p), OK);
        assert_eq!(vow_parker_park(p, 0, &mut woken), OK);
        assert_eq!(woken, 1, "permit given before park is kept");
        struct P(*mut VowParker);
        unsafe impl Send for P {}
        let pp = P(p);
        let h = std::thread::spawn(move || {
            let pp = pp;
            std::thread::sleep(std::time::Duration::from_millis(20));
            vow_parker_unpark(pp.0)
        });
        assert_eq!(vow_parker_park(p, 0, &mut woken), OK);
        assert_eq!(woken, 1);
        assert_eq!(h.join().unwrap(), OK);
        vow_parker_free(p);
    }
}

extern "C" fn counter_body(arg: *mut c_void, me: *mut VowCoro, input: u64) -> u64 {
    assert_eq!(unsafe { vow_coro_current() }, me);
    let mut total = input;
    for i in 0..(arg as u64) {
        // Use a little stack to exercise the coroutine's own stack.
        std::hint::black_box([i as u8; 512]);
        total += unsafe { vow_coro_suspend(me, total) };
    }
    total
}

#[test]
fn coroutines_suspend_resume_and_return() {
    unsafe {
        let mut c: *mut VowCoro = std::ptr::null_mut();
        assert_eq!(
            vow_coro_new(0, Some(counter_body), 3 as *mut c_void, &mut c),
            OK
        );
        assert!(vow_coro_current().is_null());
        let (mut v, mut done) = (0u64, 0u8);
        assert_eq!(vow_coro_resume(c, 10, &mut v, &mut done), OK);
        assert_eq!((v, done), (10, 0));
        assert_eq!(vow_coro_resume(c, 1, &mut v, &mut done), OK);
        assert_eq!((v, done), (11, 0));
        assert_eq!(vow_coro_resume(c, 2, &mut v, &mut done), OK);
        assert_eq!((v, done), (13, 0));
        assert_eq!(vow_coro_resume(c, 3, &mut v, &mut done), OK);
        assert_eq!((v, done), (16, 1));
        assert_eq!(vow_coro_is_done(c), 1);
        assert_eq!(vow_coro_resume(c, 0, &mut v, &mut done), INVALID_INPUT);
        assert!(vow_coro_current().is_null());
        vow_coro_free(c);
    }
}

#[test]
fn cancelling_before_first_resume_is_local_to_that_coroutine() {
    extern "C" fn observe(_: *mut c_void, _: *mut VowCoro, _: u64) -> u64 {
        u64::from(unsafe { vow_coro_cancelled() })
    }

    unsafe {
        for requested in [true, false] {
            let mut coro = std::ptr::null_mut();
            assert_eq!(
                vow_coro_new(0, Some(observe), std::ptr::null_mut(), &mut coro),
                OK
            );
            if requested {
                vow_coro_cancel(coro);
            }
            let mut value = u64::MAX;
            let mut done = 0;
            assert_eq!(vow_coro_resume(coro, 0, &mut value, &mut done), OK);
            assert_eq!((value, done), (u64::from(requested), 1));
            vow_coro_free(coro);
        }
    }
}

#[test]
fn cancellation_follows_ancestry_across_handle_lifetimes() {
    extern "C" fn observe(_: *mut c_void, _: *mut VowCoro, _: u64) -> u64 {
        u64::from(unsafe { vow_coro_cancelled() })
    }

    unsafe {
        let new_child = |parent| {
            let mut child = std::ptr::null_mut();
            assert_eq!(
                vow_coro_new_child(parent, 0, Some(observe), std::ptr::null_mut(), &mut child),
                OK
            );
            child
        };
        let finish = |coro, expected| {
            let mut value = u64::MAX;
            let mut done = 0;
            assert_eq!(vow_coro_resume(coro, 0, &mut value, &mut done), OK);
            assert_eq!((value, done), (expected, 1));
            vow_coro_free(coro);
        };
        let mut root = std::ptr::null_mut();
        assert_eq!(
            vow_coro_new(0, Some(observe), std::ptr::null_mut(), &mut root),
            OK
        );
        let parent = new_child(root);
        let early = new_child(parent);
        vow_coro_cancel(parent);
        let late = new_child(parent);
        finish(parent, 1);
        finish(early, 1);
        finish(late, 1);
        finish(new_child(root), 0);
        let child = new_child(root);
        let grandchild = new_child(child);
        vow_coro_cancel(root);
        finish(root, 1);
        finish(child, 1);
        finish(grandchild, 1);
    }
}

#[test]
fn cancellation_reaches_running_coroutine_and_stays_set_after_suspend() {
    use std::sync::Barrier;
    struct Handle(*mut VowCoro);
    // Only the cancellation flag is written remotely, while the handle is live.
    unsafe impl Send for Handle {}
    extern "C" fn poll(arg: *mut c_void, me: *mut VowCoro, _: u64) -> u64 {
        unsafe {
            let initial = vow_coro_cancelled();
            (&*arg.cast::<Barrier>()).wait();
            if initial != 0 {
                return 2;
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while vow_coro_cancelled() == 0 && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            vow_coro_suspend(me, u64::from(vow_coro_cancelled()));
            u64::from(vow_coro_cancelled())
        }
    }
    let barrier = Barrier::new(2);
    unsafe {
        let mut c = std::ptr::null_mut();
        assert_eq!(
            vow_coro_new(
                0,
                Some(poll),
                std::ptr::from_ref(&barrier).cast_mut().cast(),
                &mut c
            ),
            OK
        );
        let handle = Handle(c);
        let mut value = 0;
        let mut done = 0;
        std::thread::scope(|scope| {
            let ready = &barrier;
            scope.spawn(move || {
                let handle = handle;
                ready.wait();
                vow_coro_cancel(handle.0);
                vow_coro_cancel(handle.0);
            });
            assert_eq!(vow_coro_resume(c, 0, &mut value, &mut done), OK);
            assert_eq!((value, done), (1, 0));
        });
        assert_eq!(vow_coro_cancelled(), 0);
        assert_eq!(vow_coro_resume(c, 0, &mut value, &mut done), OK);
        assert_eq!((value, done), (1, 1));
        vow_coro_free(c);
    }
}

#[test]
fn completion_can_be_observed_while_another_worker_resumes() {
    struct Handle(*mut VowCoro);
    // The observer only reads the published completion state. The handle
    // stays alive until the observer joins and only this thread resumes it.
    unsafe impl Send for Handle {}
    unsafe {
        let mut c = std::ptr::null_mut();
        let rounds = 2048;
        assert_eq!(
            vow_coro_new(0, Some(counter_body), rounds as *mut c_void, &mut c),
            OK
        );
        let observer = Handle(c);
        let ready = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let barrier = &ready;
            let observed = scope.spawn(move || {
                let handle = observer;
                assert_eq!(vow_coro_is_done(handle.0), 0);
                barrier.wait();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                while vow_coro_is_done(handle.0) == 0 {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "completion was never published"
                    );
                    std::thread::yield_now();
                }
                assert_eq!(vow_coro_is_done(handle.0), 1);
            });
            ready.wait();
            for i in 0..=rounds {
                let mut done = 0;
                assert_eq!(vow_coro_resume(c, 0, std::ptr::null_mut(), &mut done), OK);
                assert_eq!(done, u8::from(i == rounds));
            }
            observed.join().unwrap();
        });
        vow_coro_free(c);
    }
}

#[test]
fn coroutines_migrate_between_threads_and_free_while_suspended() {
    struct P(*mut VowCoro);
    unsafe impl Send for P {}
    unsafe {
        let mut c: *mut VowCoro = std::ptr::null_mut();
        assert_eq!(
            vow_coro_new(64 * 1024, Some(counter_body), 1000 as *mut c_void, &mut c),
            OK
        );
        let mut p = P(c);
        let mut expected = 0u64;
        for round in 0..20u64 {
            // Resume on a different OS thread each round, as work stealing does.
            p = std::thread::spawn(move || {
                let p = p;
                let (mut v, mut done) = (0u64, 0u8);
                assert_eq!(vow_coro_resume(p.0, round, &mut v, &mut done), OK);
                assert_eq!(done, 0);
                p
            })
            .join()
            .unwrap();
            expected += round;
        }
        let (mut v, mut done) = (0u64, 0u8);
        assert_eq!(vow_coro_resume(p.0, 0, &mut v, &mut done), OK);
        assert_eq!((v, done), (expected, 0));
        // Freed mid-run: the stack is discarded.
        vow_coro_free(p.0);
        // Many coroutines alive at once, as with thousands of tasks.
        let cs: Vec<*mut VowCoro> = (0..2000)
            .map(|_| {
                let mut c = std::ptr::null_mut();
                assert_eq!(
                    vow_coro_new(16 * 1024, Some(counter_body), 2 as *mut c_void, &mut c),
                    OK
                );
                c
            })
            .collect();
        for &c in &cs {
            let (mut v, mut done) = (0u64, 0u8);
            assert_eq!(vow_coro_resume(c, 1, &mut v, &mut done), OK);
        }
        for c in cs {
            vow_coro_free(c);
        }
    }
}

extern "C" {
    fn vow_proc_reaper_pending() -> usize;
    fn vow_fs_read(p: *const u8, len: usize, out: *mut VowBuf) -> i32;
}

// Review finding 5: a child freed without a wait is reaped, not left a
// zombie.
#[test]
fn freed_unwaited_children_are_reaped() {
    if child_mode().as_deref() == Some("quick") {
        std::process::exit(0);
    }
    let (exe, mut args) = self_cmd("freed_unwaited_children_are_reaped", "quick");
    args.truncate(4);
    let argv: Vec<VowStr> = args.iter().map(|a| vs(a)).collect();
    let mut pids = Vec::new();
    unsafe {
        for _ in 0..3 {
            let mut child: *mut VowChild = std::ptr::null_mut();
            let st = vow_proc_spawn(vs(&exe), argv.as_ptr(), argv.len(), vs(""), 8, &mut child);
            assert_eq!(st, OK);
            pids.push(vow_child_id(child));
            vow_child_free(child);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while vow_proc_reaper_pending() != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "children never reaped"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    #[cfg(unix)]
    for pid in pids {
        // A zombie still answers kill(pid, 0); a reaped child does not.
        let r = unsafe { libc::kill(pid as i32, 0) };
        let e = std::io::Error::last_os_error().raw_os_error();
        assert!(r == -1 && e == Some(libc::ESRCH), "pid {pid} not reaped");
    }
    #[cfg(not(unix))]
    let _ = pids;
}

static OTHER: std::sync::atomic::AtomicPtr<VowCoro> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
static NESTED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

// A resumes B; B tries to resume A, which is still active.
extern "C" fn resume_other(_arg: *mut c_void, _me: *mut VowCoro, _input: u64) -> u64 {
    let b = OTHER.load(Ordering::SeqCst);
    let (mut v, mut d) = (0u64, 0u8);
    assert_eq!(unsafe { vow_coro_resume(b, 0, &mut v, &mut d) }, OK);
    assert_eq!(d, 1);
    1
}
extern "C" fn resume_back(arg: *mut c_void, _me: *mut VowCoro, _input: u64) -> u64 {
    let a = arg.cast::<VowCoro>();
    let (mut v, mut d) = (0u64, 0u8);
    NESTED.store(
        unsafe { vow_coro_resume(a, 0, &mut v, &mut d) },
        Ordering::SeqCst,
    );
    2
}

// Review finding 3: resuming an active coroutine is an error, not a
// corrupted return path.
#[test]
fn resuming_an_active_coroutine_is_invalid() {
    unsafe {
        let mut a: *mut VowCoro = std::ptr::null_mut();
        let mut b: *mut VowCoro = std::ptr::null_mut();
        assert_eq!(
            vow_coro_new(0, Some(resume_other), std::ptr::null_mut(), &mut a),
            OK
        );
        assert_eq!(vow_coro_new(0, Some(resume_back), a.cast(), &mut b), OK);
        OTHER.store(b, Ordering::SeqCst);
        let (mut v, mut d) = (0u64, 0u8);
        assert_eq!(vow_coro_resume(a, 0, &mut v, &mut d), OK);
        assert_eq!((v, d), (1, 1));
        assert_eq!(NESTED.load(Ordering::SeqCst), INVALID_INPUT);
        assert!(vow_coro_current().is_null());
        vow_coro_free(a);
        vow_coro_free(b);
    }
}

// Review finding 8: an impossible stack size is rejected up front.
#[test]
fn oversized_coroutine_stacks_are_invalid() {
    unsafe {
        for size in [usize::MAX, usize::MAX - 4095, (1usize << 30) + 1] {
            let mut c: *mut VowCoro = std::ptr::null_mut();
            assert_eq!(
                vow_coro_new(size, Some(counter_body), std::ptr::null_mut(), &mut c),
                INVALID_INPUT,
                "{size}"
            );
            assert!(c.is_null());
        }
    }
}

// Review finding 7: required outputs are checked before anything is made.
#[test]
fn null_required_outputs_are_invalid_input() {
    unsafe {
        assert_eq!(
            vow_coro_new(
                0,
                Some(counter_body),
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            INVALID_INPUT
        );
        let k = "PATH";
        assert_eq!(
            vow_env_get(k.as_ptr(), k.len(), std::ptr::null_mut()),
            INVALID_INPUT
        );
        assert_eq!(vow_env_vars(std::ptr::null_mut()), INVALID_INPUT);
        assert_eq!(vow_env_cwd(std::ptr::null_mut()), INVALID_INPUT);
        let p = std::env::current_exe().unwrap();
        let p = p.to_str().unwrap();
        assert_eq!(
            vow_fs_read(p.as_ptr(), p.len(), std::ptr::null_mut()),
            INVALID_INPUT
        );
        assert_eq!(
            vow_thread_spawn(
                Some(add_entry),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut()
            ),
            INVALID_INPUT
        );
        let mut n = 0;
        assert_eq!(
            vow_io_read_stdin(std::ptr::null_mut(), 4, &mut n),
            INVALID_INPUT
        );
        assert_eq!(vow_io_write(1, std::ptr::null(), 4), INVALID_INPUT);
        let mut out = VowBuf::EMPTY;
        assert_eq!(vow_env_get(std::ptr::null(), 3, &mut out), INVALID_INPUT);
    }
}

// Review finding 2: one parker unparked from many threads while parked.
#[test]
fn parker_is_safe_to_share_between_threads() {
    unsafe {
        let p = vow_parker_new();
        #[derive(Clone, Copy)]
        struct P(*mut VowParker);
        unsafe impl Send for P {}
        let pp = P(p);
        let wakers: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(move || {
                    let pp = pp;
                    for _ in 0..500 {
                        assert_eq!(vow_parker_unpark(pp.0), OK);
                    }
                })
            })
            .collect();
        let mut woken = 0u8;
        for _ in 0..100 {
            assert_eq!(vow_parker_park(p, 1_000_000, &mut woken), OK);
        }
        for w in wakers {
            w.join().unwrap();
        }
        vow_parker_free(p);
    }
}

// Review finding 5: after vow_rt_init, writing to a pipe whose reader has
// gone is VOW_E_CLOSED, not death by SIGPIPE. Runs in a child process with
// SIGPIPE restored to its default action, as in a C or Vow main. (Sockets
// are covered by std itself; tests/c/smoke.c checks the same from C.)
#[test]
fn write_to_closed_pipe_is_closed_not_sigpipe() {
    match child_mode().as_deref() {
        Some("exit-now") => std::process::exit(0),
        Some("sigpipe") => {}
        _ => {
            let (code, err) = run_child("write_to_closed_pipe_is_closed_not_sigpipe", "sigpipe");
            assert_eq!(code, 0, "child died: {err}");
            assert!(err.contains("<<sigpipe-ok>>"), "{err}");
            return;
        }
    }
    extern "C" {
        fn vow_rt_init();
    }
    unsafe {
        #[cfg(unix)]
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        vow_rt_init();
        let (exe, mut args) = self_cmd("write_to_closed_pipe_is_closed_not_sigpipe", "exit-now");
        args.truncate(4);
        let argv: Vec<VowStr> = args.iter().map(|a| vs(a)).collect();
        let mut child: *mut VowChild = std::ptr::null_mut();
        let st = vow_proc_spawn(
            vs(&exe),
            argv.as_ptr(),
            argv.len(),
            vs(""),
            1 | 8,
            &mut child,
        );
        assert_eq!(st, OK);
        std::thread::sleep(std::time::Duration::from_millis(500));
        let chunk = [7u8; 4096];
        let mut last = OK;
        for _ in 0..1000 {
            last = vow_child_write_stdin(child, chunk.as_ptr(), chunk.len());
            if last != OK {
                break;
            }
        }
        assert_eq!(last, 11, "VOW_E_CLOSED");
        let mut code = -1;
        assert_eq!(vow_child_wait(child, &mut code), OK);
        vow_child_free(child);
    }
    eprintln!("<<sigpipe-ok>>");
}
