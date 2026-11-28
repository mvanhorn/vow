use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Mutex;
use std::time::Duration;
use vow_platform::sched::{vow_sched_run, vow_sched_submit, VowSchedWorker};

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
