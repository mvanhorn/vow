//! Work queues for runnable tasks. Only entries that have not started can be
//! stolen. A worker runs each entry outside the queue lock.

use crate::error::{from_io, status, VowStatus, VOW_E_INVALID_INPUT, VOW_OK};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

pub type VowSchedEntry = extern "C" fn(*const VowSchedWorker<'_>, *mut c_void);

#[derive(Default)]
struct Group {
    // Accessed under the pool state lock, shared by all entries in this scope.
    pending: AtomicUsize,
    changed: Condvar,
}

struct Job {
    group: Option<Arc<Group>>,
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
            let worker = VowSchedWorker {
                pool,
                index,
                group: job.group.as_ref(),
            };
            (job.entry)(&worker, job.arg);
            state = pool.state.lock().unwrap();
            if let Some(group) = job.group {
                if group.pending.fetch_sub(1, Ordering::Relaxed) == 1 {
                    group.changed.notify_one();
                }
            }
            state.pending -= 1;
            if state.pending == 0 {
                pool.ready.notify_all();
            }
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
    entry(&nested, arg);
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
            queues: Vec::new(),
            pending: 1,
        }),
        ready: Condvar::new(),
    };
    std::thread::scope(|scope| {
        for index in 0..workers {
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
        pool.state.lock().unwrap().queues[0].push_back(Job {
            group: None,
            entry,
            arg,
        });
        pool.ready.notify_one();
        VOW_OK
    })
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
    let mut state = worker.pool.state.lock().unwrap();
    if let Some(group) = worker.group {
        group.pending.fetch_add(1, Ordering::Relaxed);
        group.changed.notify_one();
    }
    state.queues[worker.index].push_back(Job {
        group: worker.group.cloned(),
        entry,
        arg,
    });
    state.pending += 1;
    drop(state);
    worker.pool.ready.notify_one();
    VOW_OK
}
