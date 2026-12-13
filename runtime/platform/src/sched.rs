//! Work queues for runnable tasks. Only entries that have not started can be
//! stolen. A worker runs each entry outside the queue lock.

use crate::error::{from_io, status, VowStatus, VOW_E_INVALID_INPUT, VOW_OK};
use crate::rc::{
    payload, vow_rt_alloc, vow_rt_drop, vow_rt_dup, vow_rt_mark_shared, VowCell, VowCellType,
};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

pub type VowSchedEntry = extern "C" fn(*const VowSchedWorker<'_>, *mut c_void);

thread_local! {
    // Points into the synchronous invocation on this thread only.
    static WORKER: std::cell::Cell<*const c_void> = const { std::cell::Cell::new(std::ptr::null()) };
}

fn invoke(worker: &VowSchedWorker<'_>, entry: VowSchedEntry, arg: *mut c_void) {
    let previous = WORKER.replace(std::ptr::from_ref(worker).cast());
    entry(worker, arg);
    WORKER.set(previous);
}

#[derive(Default)]
struct Group {
    // Accessed under the pool state lock, shared by all entries in this scope.
    pending: AtomicUsize,
    changed: Condvar,
}

struct Job {
    group: Option<Arc<Group>>,
    completion: Option<Arc<VowSchedTask>>,
    entry: VowSchedEntry,
    arg: *mut c_void,
}

// SAFETY: submission transfers the argument to one worker. The ABI requires
// the submitter to keep its storage live and synchronize any shared accesses.
unsafe impl Send for Job {}

struct State {
    queues: Vec<VecDeque<Job>>,
    // Includes jobs currently executing, which may enqueue more work.
    pending: usize,
}

struct Pool {
    state: Mutex<State>,
    ready: Condvar,
}

pub struct VowSchedWorker<'a> {
    pool: &'a Pool,
    index: usize,
    group: Option<&'a Arc<Group>>,
}

#[derive(Default)]
pub struct VowSchedTask {
    done: Mutex<bool>,
    changed: Condvar,
}

fn execute(pool: &Pool, index: usize, job: Job) {
    let worker = VowSchedWorker {
        pool,
        index,
        group: job.group.as_ref(),
    };
    invoke(&worker, job.entry, job.arg);
    if let Some(task) = job.completion {
        *task.done.lock().unwrap() = true;
        task.changed.notify_all();
    }
    let mut state = pool.state.lock().unwrap();
    if let Some(group) = job.group {
        if group.pending.fetch_sub(1, Ordering::Relaxed) == 1 {
            group.changed.notify_one();
        }
    }
    state.pending -= 1;
    if state.pending == 0 {
        pool.ready.notify_all();
    }
}

fn work(pool: &Pool, index: usize, joining: Option<&Arc<Group>>) {
    let mut state = pool.state.lock().unwrap();
    loop {
        let pending = joining.map_or(state.pending, |g| g.pending.load(Ordering::Relaxed));
        if pending == 0 {
            return;
        }
        let n = state.queues.len();
        let job = (0..n).find_map(|offset| {
            let queue = &mut state.queues[(index + offset) % n];
            if let Some(group) = joining {
                // An unrelated entry may depend on this scope returning.
                let pos = queue
                    .iter()
                    .position(|job| job.group.as_ref().is_some_and(|g| Arc::ptr_eq(g, group)))?;
                queue.remove(pos)
            } else {
                queue.pop_front()
            }
        });
        if let Some(job) = job {
            drop(state);
            execute(pool, index, job);
            state = pool.state.lock().unwrap();
        } else {
            let signal = joining.map_or(&pool.ready, |group| &group.changed);
            state = signal.wait(state).unwrap();
        }
    }
}

/// Open a scope on the calling worker and help its children until all return.
#[no_mangle]
pub unsafe extern "C" fn vow_sched_scope(
    worker: *const VowSchedWorker<'_>,
    entry: Option<VowSchedEntry>,
    arg: *mut c_void,
) -> VowStatus {
    let (Some(parent), Some(entry)) = (worker.as_ref(), entry) else {
        return status(VOW_E_INVALID_INPUT);
    };
    let group = Arc::new(Group::default());
    let nested = VowSchedWorker {
        pool: parent.pool,
        index: parent.index,
        group: Some(&group),
    };
    invoke(&nested, entry, arg);
    work(parent.pool, parent.index, Some(&group));
    VOW_OK
}

/// Run the root entry and its descendants to completion. Worker startup is
/// transactional: the root is published only after every worker has started.
#[no_mangle]
pub unsafe extern "C" fn vow_sched_run(
    workers: usize,
    entry: Option<VowSchedEntry>,
    arg: *mut c_void,
) -> VowStatus {
    let Some(entry) = entry else {
        return status(VOW_E_INVALID_INPUT);
    };
    if workers == 0 {
        return status(VOW_E_INVALID_INPUT);
    }
    let pool = Pool {
        state: Mutex::new(State {
            queues: vec![VecDeque::new()],
            pending: 1,
        }),
        ready: Condvar::new(),
    };
    std::thread::scope(|scope| {
        for index in 1..workers {
            pool.state.lock().unwrap().queues.push(VecDeque::new());
            let pool = &pool;
            if let Err(error) = std::thread::Builder::new().spawn_scoped(scope, move || {
                crate::stack::set_active_limit(crate::stack::thread_limit());
                work(pool, index, None)
            }) {
                pool.state.lock().unwrap().pending = 0;
                pool.ready.notify_all();
                return from_io(&error);
            }
        }
        let root = VowSchedWorker {
            pool: &pool,
            index: 0,
            group: None,
        };
        let limit = crate::stack::vow_rt_current_stack_limit();
        if limit == 0 {
            crate::stack::set_active_limit(crate::stack::thread_limit());
        }
        invoke(&root, entry, arg);
        pool.state.lock().unwrap().pending -= 1;
        pool.ready.notify_all();
        work(&pool, 0, None);
        crate::stack::set_active_limit(limit);
        VOW_OK
    })
}

/// Invoke a compiler-generated adapter on the calling thread. Its closure
/// and result slot can be borrowed until the scope returns.
pub type VowScopeBody = extern "C" fn(*const VowSchedWorker<'_>, *const c_void, *mut c_void);

#[no_mangle]
pub unsafe extern "C" fn vow_task_scope(
    body: VowScopeBody,
    closure: *const c_void,
    out: *mut c_void,
) {
    struct Frame(VowScopeBody, *const c_void, *mut c_void);
    extern "C" fn enter(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        let frame = unsafe { &*arg.cast::<Frame>() };
        (frame.0)(worker, frame.1, frame.2);
    }
    let mut frame = Frame(body, closure, out);
    let arg = std::ptr::from_mut(&mut frame).cast();
    let parent = WORKER.get();
    let status = if parent.is_null() {
        let workers = std::thread::available_parallelism().map_or(1, usize::from);
        vow_sched_run(workers, Some(enter), arg)
    } else {
        vow_sched_scope(parent.cast(), Some(enter), arg)
    };
    if status != VOW_OK {
        crate::alloc::vow_panic("could not start task scope");
    }
}

/// Queue a new entry while the submitting entry still owns a worker context.
#[no_mangle]
pub unsafe extern "C" fn vow_sched_submit(
    worker: *const VowSchedWorker<'_>,
    entry: Option<VowSchedEntry>,
    arg: *mut c_void,
) -> VowStatus {
    let (Some(worker), Some(entry)) = (worker.as_ref(), entry) else {
        return status(VOW_E_INVALID_INPUT);
    };
    enqueue(worker, entry, arg, None);
    VOW_OK
}

fn enqueue(
    worker: &VowSchedWorker<'_>,
    entry: VowSchedEntry,
    arg: *mut c_void,
    completion: Option<Arc<VowSchedTask>>,
) {
    let mut state = worker.pool.state.lock().unwrap();
    if let Some(group) = worker.group {
        group.pending.fetch_add(1, Ordering::Relaxed);
        group.changed.notify_one();
    }
    state.queues[worker.index].push_back(Job {
        group: worker.group.cloned(),
        completion,
        entry,
        arg,
    });
    state.pending += 1;
    drop(state);
    worker.pool.ready.notify_one();
}

/// Queue one task and return an owned completion handle. The queued entry
/// holds its own reference so dropping the handle never cancels the job.
#[no_mangle]
pub unsafe extern "C" fn vow_sched_spawn(
    worker: *const VowSchedWorker<'_>,
    entry: Option<VowSchedEntry>,
    arg: *mut c_void,
    out: *mut *const VowSchedTask,
) -> VowStatus {
    let (Some(worker), Some(entry)) = (worker.as_ref(), entry) else {
        return status(VOW_E_INVALID_INPUT);
    };
    if out.is_null() {
        return status(VOW_E_INVALID_INPUT);
    }
    let task = Arc::new(VowSchedTask::default());
    enqueue(worker, entry, arg, Some(task.clone()));
    out.write(Arc::into_raw(task));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_sched_task_done(task: *const VowSchedTask) -> u8 {
    u8::from(*(*task).done.lock().unwrap())
}

/// If the target is still queued here, run it directly. This also permits
/// nested joins on a single worker without executing unrelated entries.
#[no_mangle]
pub unsafe extern "C" fn vow_sched_task_join(task: *const VowSchedTask) {
    if vow_sched_task_done(task) != 0 {
        return;
    }
    if let Some(worker) = WORKER.get().cast::<VowSchedWorker<'_>>().as_ref() {
        let job = {
            let mut state = worker.pool.state.lock().unwrap();
            state.queues.iter_mut().find_map(|q| {
                let pos = q.iter().position(|j| {
                    j.completion
                        .as_ref()
                        .is_some_and(|c| Arc::as_ptr(c) == task)
                })?;
                q.remove(pos)
            })
        };
        if let Some(job) = job {
            execute(worker.pool, worker.index, job);
            return;
        }
    }
    let task = &*task;
    drop(
        task.changed
            .wait_while(task.done.lock().unwrap(), |done| !*done)
            .unwrap(),
    );
}

#[no_mangle]
pub unsafe extern "C" fn vow_sched_task_drop(task: *const VowSchedTask) {
    drop(Arc::from_raw(task));
}

struct TaskValue {
    completion: Arc<VowSchedTask>,
    result: *mut VowCell,
}

extern "C" fn release_task_value(data: *mut c_void) {
    // The worker owns a reference until the result is fully initialized.
    let value = unsafe { data.cast::<TaskValue>().read() };
    unsafe { vow_rt_drop(value.result) };
}

static TASK_TYPE: VowCellType = VowCellType {
    children: None,
    finalize: Some(release_task_value),
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VowTaskClosure {
    code: *const c_void,
    env: *mut VowCell,
}

/// The caller lends the closure. The job owns a shared reference to its
/// environment, and publishes its complete result graph before waking joiners.
#[no_mangle]
pub unsafe extern "C" fn vow_task_spawn(
    worker: *const VowSchedWorker<'_>,
    body: VowScopeBody,
    closure: *const VowTaskClosure,
    result_type: *const VowCellType,
    size: u64,
) -> *mut VowCell {
    struct Invocation {
        body: VowScopeBody,
        closure: VowTaskClosure,
        handle: *mut VowCell,
    }
    extern "C" fn run(worker: *const VowSchedWorker<'_>, arg: *mut c_void) {
        unsafe {
            let job = Box::from_raw(arg.cast::<Invocation>());
            let value = &*payload(job.handle).cast::<TaskValue>();
            (job.body)(
                worker,
                std::ptr::from_ref(&job.closure).cast(),
                payload(value.result),
            );
            vow_rt_mark_shared(value.result);
            if !job.closure.env.is_null() {
                vow_rt_drop(job.closure.env);
            }
            vow_rt_drop(job.handle);
        }
    }
    let closure = *closure;
    if !closure.env.is_null() {
        vow_rt_mark_shared(closure.env);
        vow_rt_dup(closure.env);
    }
    let completion = Arc::new(VowSchedTask::default());
    let handle = vow_rt_alloc(&TASK_TYPE, std::mem::size_of::<TaskValue>() as u64);
    payload(handle).cast::<TaskValue>().write(TaskValue {
        completion: completion.clone(),
        result: vow_rt_alloc(result_type, size),
    });
    vow_rt_mark_shared(handle);
    vow_rt_dup(handle);
    let job = Box::new(Invocation {
        body,
        closure,
        handle,
    });
    enqueue(&*worker, run, Box::into_raw(job).cast(), Some(completion));
    handle
}

#[no_mangle]
pub unsafe extern "C" fn vow_task_join(task: *mut VowCell) -> *const c_void {
    let value = &*payload(task).cast::<TaskValue>();
    vow_sched_task_join(Arc::as_ptr(&value.completion));
    payload(value.result)
}

#[no_mangle]
pub unsafe extern "C" fn vow_task_done(task: *mut VowCell) -> u8 {
    let value = &*payload(task).cast::<TaskValue>();
    vow_sched_task_done(Arc::as_ptr(&value.completion))
}
