//! Work queues for runnable tasks. Only entries that have not started can be
//! stolen. A worker runs each entry outside the queue lock.

use crate::error::{from_io, status, VowStatus, VOW_E_INVALID_INPUT, VOW_OK};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Condvar, Mutex};

pub type VowSchedEntry = extern "C" fn(*const VowSchedWorker<'_>, *mut c_void);

struct Job {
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
}

fn work(pool: &Pool, index: usize) {
    let worker = VowSchedWorker { pool, index };
    let mut state = pool.state.lock().unwrap();
    loop {
        if state.pending == 0 {
            return;
        }
        let n = state.queues.len();
        let job = state.queues[index]
            .pop_front()
            .or_else(|| (1..n).find_map(|offset| state.queues[(index + offset) % n].pop_front()));
        if let Some(job) = job {
            drop(state);
            (job.entry)(&worker, job.arg);
            state = pool.state.lock().unwrap();
            state.pending -= 1;
            if state.pending == 0 {
                pool.ready.notify_all();
            }
        } else {
            state = pool.ready.wait(state).unwrap();
        }
    }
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
            if let Err(error) =
                std::thread::Builder::new().spawn_scoped(scope, move || work(pool, index))
            {
                pool.state.lock().unwrap().pending = 0;
                pool.ready.notify_all();
                return from_io(&error);
            }
        }
        pool.state.lock().unwrap().queues[0].push_back(Job { entry, arg });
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
    state.queues[worker.index].push_back(Job { entry, arg });
    state.pending += 1;
    drop(state);
    worker.pool.ready.notify_one();
    VOW_OK
}
