use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Mutex;
use std::time::Duration;
use vow_platform::sched::{vow_sched_run, vow_sched_submit, VowSchedWorker};

#[test]
fn join_runs_queued_children_once_and_handles_outlive_the_pool() {
    use vow_platform::sched::{
        vow_sched_spawn, vow_sched_task_done, vow_sched_task_drop, vow_sched_task_join,
        VowSchedTask,
    };
    struct State {
        count: AtomicUsize,
        outer: *const VowSchedTask,
    }
    extern "C" fn count(_: *const VowSchedWorker<'_>, arg: *mut c_void) {
        unsafe { &(*arg.cast::<State>()).count }.fetch_add(1, Ordering::Relaxed);
    }
    extern "C" fn nested(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        unsafe {
            let mut child = std::ptr::null();
            assert_eq!(vow_sched_spawn(worker, Some(count), arg, &mut child), 0);
            vow_sched_task_join(child);
            vow_sched_task_join(child);
            assert_eq!(vow_sched_task_done(child), 1);
            vow_sched_task_drop(child);
        }
    }
    extern "C" fn root(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        unsafe {
            let mut detached = std::ptr::null();
            assert_eq!(vow_sched_spawn(worker, Some(count), arg, &mut detached), 0);
            vow_sched_task_drop(detached);
            let mut outer = std::ptr::null();
            assert_eq!(vow_sched_spawn(worker, Some(nested), arg, &mut outer), 0);
            assert_eq!(vow_sched_task_done(outer), 0);
            vow_sched_task_join(outer);
            assert_eq!((*arg.cast::<State>()).count.load(Ordering::Relaxed), 1);
            (*arg.cast::<State>()).outer = outer;
        }
    }
    let mut state = State {
        count: AtomicUsize::new(0),
        outer: std::ptr::null(),
    };
    unsafe {
        assert_eq!(
            vow_sched_run(1, Some(root), std::ptr::from_mut(&mut state).cast()),
            0
        );
        assert_eq!(state.count.load(Ordering::Relaxed), 2);
        vow_sched_task_join(state.outer);
        vow_sched_task_drop(state.outer);
    }
}

#[test]
fn multiple_joiners_observe_a_running_tasks_result() {
    use std::sync::Barrier;
    use vow_platform::sched::{vow_sched_spawn, vow_sched_task_drop, vow_sched_task_join};
    struct State {
        started: Barrier,
        joiners: Barrier,
        result: AtomicUsize,
    }
    extern "C" fn body(_: *const VowSchedWorker<'_>, arg: *mut c_void) {
        let state = unsafe { &*arg.cast::<State>() };
        state.started.wait();
        state.joiners.wait();
        state.result.store(42, Ordering::Relaxed);
    }
    extern "C" fn root(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        let state = unsafe { &*arg.cast::<State>() };
        let mut task = std::ptr::null();
        assert_eq!(
            unsafe { vow_sched_spawn(worker, Some(body), arg, &mut task) },
            0
        );
        state.started.wait();
        let handle = unsafe { &*task };
        std::thread::scope(|threads| {
            for _ in 0..4 {
                threads.spawn(move || {
                    state.joiners.wait();
                    unsafe { vow_sched_task_join(handle) };
                    assert_eq!(state.result.load(Ordering::Relaxed), 42);
                });
            }
        });
        unsafe { vow_sched_task_drop(task) };
    }
    let state = State {
        started: Barrier::new(2),
        joiners: Barrier::new(5),
        result: AtomicUsize::new(0),
    };
    assert_eq!(
        unsafe { vow_sched_run(2, Some(root), std::ptr::from_ref(&state).cast_mut().cast()) },
        0
    );
}

#[test]
fn scope_waits_for_every_descendant_and_runs_each_job_once() {
    struct Counts {
        leaves: Vec<AtomicUsize>,
        next: AtomicUsize,
    }
    extern "C" fn leaf(_: *const VowSchedWorker<'_>, arg: *mut c_void) {
        unsafe { &*arg.cast::<AtomicUsize>() }.fetch_add(1, Ordering::Relaxed);
    }
    extern "C" fn parent(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        let counts = unsafe { &*arg.cast::<Counts>() };
        let base = counts.next.fetch_add(100, Ordering::Relaxed);
        for count in &counts.leaves[base..base + 100] {
            let addr = std::ptr::from_ref(count).cast_mut().cast();
            assert_eq!(unsafe { vow_sched_submit(worker, Some(leaf), addr) }, 0);
        }
    }
    extern "C" fn root(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        for _ in 0..100 {
            assert_eq!(unsafe { vow_sched_submit(worker, Some(parent), arg) }, 0);
        }
    }
    for workers in [1, 4] {
        let counts = Counts {
            leaves: (0..10_000).map(|_| AtomicUsize::new(0)).collect(),
            next: AtomicUsize::new(0),
        };
        let arg = std::ptr::from_ref(&counts).cast_mut().cast();
        assert_eq!(unsafe { vow_sched_run(workers, Some(root), arg) }, 0);
        assert!(counts.leaves.iter().all(|n| n.load(Ordering::Relaxed) == 1));
    }
}

#[test]
fn idle_worker_steals_from_an_occupied_submitter() {
    struct Rendezvous {
        sender: SyncSender<std::thread::ThreadId>,
        receiver: Mutex<Receiver<std::thread::ThreadId>>,
        stolen: AtomicUsize,
    }
    extern "C" fn child(_: *const VowSchedWorker<'_>, arg: *mut c_void) {
        let shared = unsafe { &*arg.cast::<Rendezvous>() };
        shared.sender.send(std::thread::current().id()).unwrap();
    }
    extern "C" fn root(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        let shared = unsafe { &*arg.cast::<Rendezvous>() };
        assert_eq!(unsafe { vow_sched_submit(worker, Some(child), arg) }, 0);
        if let Ok(id) = shared
            .receiver
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
        {
            shared.stolen.store(
                usize::from(id != std::thread::current().id()),
                Ordering::Relaxed,
            );
        }
    }
    let (sender, receiver) = sync_channel(1);
    let shared = Rendezvous {
        sender,
        receiver: Mutex::new(receiver),
        stolen: AtomicUsize::new(0),
    };
    let arg = std::ptr::from_ref(&shared).cast_mut().cast();
    assert_eq!(unsafe { vow_sched_run(2, Some(root), arg) }, 0);
    assert_eq!(shared.stolen.load(Ordering::Relaxed), 1);
}

#[test]
fn lexical_scope_runs_on_the_caller_and_joins_its_nested_work() {
    use vow_platform::sched::vow_task_scope;
    struct State(std::thread::ThreadId, AtomicUsize);
    extern "C" fn add(_: *const VowSchedWorker<'_>, arg: *mut c_void) {
        unsafe { &*arg.cast::<State>() }
            .1
            .fetch_add(1, Ordering::Relaxed);
    }
    extern "C" fn nested(
        worker: *const VowSchedWorker<'_>,
        context: *const c_void,
        _: *mut c_void,
    ) {
        let state = unsafe { &*context.cast::<State>() };
        assert_eq!(state.0, std::thread::current().id());
        for _ in 0..32 {
            assert_eq!(
                unsafe { vow_sched_submit(worker, Some(add), context.cast_mut()) },
                0
            );
        }
    }
    extern "C" fn outer(_: *const VowSchedWorker<'_>, context: *const c_void, out: *mut c_void) {
        unsafe { vow_task_scope(nested, context, out) };
        let state = unsafe { &*context.cast::<State>() };
        unsafe { out.cast::<usize>().write(state.1.load(Ordering::Relaxed)) };
    }
    let state = State(std::thread::current().id(), AtomicUsize::new(0));
    let mut result = 0usize;
    unsafe {
        vow_task_scope(
            outer,
            std::ptr::from_ref(&state).cast(),
            std::ptr::from_mut(&mut result).cast(),
        )
    };
    assert_eq!(result, 32);
}

#[test]
fn nested_scopes_join_descendants_without_draining_unrelated_work() {
    use vow_platform::sched::vow_sched_scope;
    extern "C" fn add(_: *const VowSchedWorker<'_>, arg: *mut c_void) {
        unsafe { &*arg.cast::<AtomicUsize>() }.fetch_add(1, Ordering::Relaxed);
    }
    extern "C" fn submit(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        for _ in 0..32 {
            assert_eq!(unsafe { vow_sched_submit(worker, Some(add), arg) }, 0);
        }
    }
    extern "C" fn inner(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        for _ in 0..16 {
            assert_eq!(unsafe { vow_sched_submit(worker, Some(submit), arg) }, 0);
        }
    }
    extern "C" fn scope_tree(worker: *const VowSchedWorker<'_>, _: *mut c_void) {
        let count = AtomicUsize::new(0);
        let arg = std::ptr::from_ref(&count).cast_mut().cast();
        assert_eq!(unsafe { vow_sched_scope(worker, Some(inner), arg) }, 0);
        assert_eq!(count.load(Ordering::Relaxed), 512);
    }
    extern "C" fn single(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        assert_eq!(unsafe { vow_sched_submit(worker, Some(add), arg) }, 0);
        assert_eq!(unsafe { vow_sched_scope(worker, Some(scope_tree), arg) }, 0);
        assert_eq!(
            unsafe { &*arg.cast::<AtomicUsize>() }.load(Ordering::Relaxed),
            0
        );
    }
    let unrelated = AtomicUsize::new(0);
    let arg = std::ptr::from_ref(&unrelated).cast_mut().cast();
    assert_eq!(unsafe { vow_sched_run(1, Some(single), arg) }, 0);
    assert_eq!(unrelated.load(Ordering::Relaxed), 1);
    extern "C" fn concurrent(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        for _ in 0..32 {
            assert_eq!(
                unsafe { vow_sched_submit(worker, Some(scope_tree), arg) },
                0
            );
        }
    }
    assert_eq!(unsafe { vow_sched_run(4, Some(concurrent), arg) }, 0);
}

#[test]
fn worker_and_nested_coroutines_restore_their_own_stack_limits() {
    use vow_platform::coro::{
        vow_coro_free, vow_coro_new, vow_coro_resume, vow_coro_suspend, VowCoro,
    };
    use vow_platform::stack::vow_rt_current_stack_limit;

    fn checked_limit() -> usize {
        let marker = 0u8;
        let limit = vow_rt_current_stack_limit();
        assert!(limit > 0 && limit < std::ptr::from_ref(&marker) as usize);
        limit
    }
    extern "C" fn body(_: *mut c_void, me: *mut VowCoro, nested: u64) -> u64 {
        let limit = checked_limit();
        if nested != 0 {
            exercise(0);
            assert_eq!(checked_limit(), limit);
        }
        unsafe { vow_coro_suspend(me, limit as u64) };
        assert_eq!(checked_limit(), limit);
        limit as u64
    }
    fn exercise(nested: u64) {
        let caller = checked_limit();
        let mut co = std::ptr::null_mut();
        let mut value = 0;
        let mut done = 0;
        unsafe {
            assert_eq!(
                vow_coro_new(0, Some(body), std::ptr::null_mut(), &mut co),
                0
            );
            assert_eq!(vow_coro_resume(co, nested, &mut value, &mut done), 0);
            assert_eq!(done, 0);
            let suspended = value;
            assert_ne!(suspended as usize, caller);
            assert_eq!(checked_limit(), caller);
            assert_eq!(vow_coro_resume(co, 0, &mut value, &mut done), 0);
            assert_eq!((value, done), (suspended, 1));
            vow_coro_free(co);
        }
        assert_eq!(checked_limit(), caller);
    }
    extern "C" fn nested(_: *const VowSchedWorker<'_>, _: *mut c_void) {
        exercise(1);
    }
    extern "C" fn root(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        for _ in 0..64 {
            assert_eq!(unsafe { vow_sched_submit(worker, Some(nested), arg) }, 0);
        }
    }
    assert_eq!(
        unsafe { vow_sched_run(4, Some(root), std::ptr::null_mut()) },
        0
    );
}
