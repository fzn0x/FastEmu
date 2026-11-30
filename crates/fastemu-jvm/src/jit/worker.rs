//! The compile thread: one for the process, which turns the IR the game's
//! threads build into machine code and installs it.
//!
//! A game's thread that finds a method hot checks it and builds its IR
//! with the VM lock held, since that reads the machine: its pool, its
//! classes, the methods it inlines. That is about a tenth of a compile.
//! Cranelift's own work, the other nine tenths, reads only the IR, so it
//! runs here while the game goes on. The thread loads the code into the
//! arena, checks the machine's code limit, and sets the method's code,
//! which the game's threads see at the method's next call, and a loop at
//! its next safepoint, where the interpreter looks for compiled loops.
//!
//! The queue holds at most [`QUEUE`] jobs from all machines. A method whose
//! job does not fit goes back to cold with fresh counts, and becomes hot
//! again later. A job holds its machine weakly: a machine freed before its
//! job runs drops it, and its own jobs leave the queue as it is freed.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

use cranelift_codegen::isa::OwnedTargetIsa;
use parking_lot::{Condvar, Mutex};

use super::lower::Built;
use crate::class::Method;
use crate::vm::VmShared;

/// The jobs the queue holds at most, from every machine of the process.
pub(crate) const QUEUE: usize = 64;

/// The host stack of the compile thread. Cranelift's passes walk the
/// function with stacks of their own, so a compile takes little of it.
const STACK: usize = 8 << 20;

/// A method to compile: its IR and what installing the code needs.
pub(crate) struct Job {
    pub(crate) built: Built,
    /// The settings it compiles with: the default's, or the single-pass
    /// allocator's for a long method.
    pub(crate) isa: &'static OwnedTargetIsa,
    pub(crate) method: Arc<Method>,
    pub(crate) machine: Weak<VmShared>,
}

/// Why a job did not go to the compile thread.
pub(crate) enum Refused {
    /// The queue is full.
    Full(Box<Job>),
    /// The system would not start the thread; the caller compiles.
    NoThread(Box<Job>),
}

struct Queue {
    jobs: Mutex<VecDeque<Box<Job>>>,
    ready: Condvar,
}

static JOBS: Queue = Queue {
    jobs: Mutex::new(VecDeque::new()),
    ready: Condvar::new(),
};

/// Whether the compile thread runs, started at the first job.
fn started() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| {
        std::thread::Builder::new()
            .name("fastemu-compile".to_owned())
            .stack_size(STACK)
            .spawn(run)
            .is_ok()
    })
}

/// Queues `job` for the compile thread.
pub(crate) fn submit(job: Box<Job>) -> Result<(), Refused> {
    if !started() {
        return Err(Refused::NoThread(job));
    }
    let mut jobs = JOBS.jobs.lock();
    if jobs.len() >= QUEUE {
        return Err(Refused::Full(job));
    }
    jobs.push_back(job);
    drop(jobs);
    JOBS.ready.notify_one();
    Ok(())
}

/// Takes the jobs of freed machines out of the queue, which frees their
/// IR and methods now rather than when the thread reaches them. A machine
/// runs this as it is freed.
pub(crate) fn forget_freed() {
    let freed: VecDeque<Box<Job>> = {
        let mut jobs = JOBS.jobs.lock();
        let (live, freed): (VecDeque<Box<Job>>, VecDeque<Box<Job>>) = std::mem::take(&mut *jobs)
            .into_iter()
            .partition(|job| job.machine.strong_count() > 0);
        *jobs = live;
        freed
    };
    drop(freed);
}

/// The compile thread: takes the jobs in order, for as long as the
/// process runs.
fn run() {
    loop {
        let job = {
            let mut jobs = JOBS.jobs.lock();
            loop {
                if !held()
                    && let Some(job) = jobs.pop_front()
                {
                    break job;
                }
                JOBS.ready.wait(&mut jobs);
            }
        };
        compile(job);
    }
}

/// Makes `job`'s machine code and installs it, unless its machine was
/// freed. A panic of Cranelift counts as a failed compile, and the thread
/// goes on with the next job.
fn compile(job: Box<Job>) {
    let Job {
        built,
        isa,
        method,
        machine,
    } = *job;
    if machine.strong_count() == 0 {
        return;
    }
    let start = Instant::now();
    let lowered = catch_unwind(AssertUnwindSafe(|| built.codegen(&**isa)));
    let Some(shared) = machine.upgrade() else {
        return;
    };
    let jit = &shared.jit;
    jit.spent(start);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        super::finish(&shared, &method, lowered);
    }));
    jit.waiting.fetch_sub(1, Ordering::Release);
}

#[cfg(not(test))]
fn held() -> bool {
    false
}

#[cfg(test)]
pub(crate) use hold::{Hold, held, queued};

#[cfg(test)]
mod hold {
    //! A test holds the compile thread so that jobs wait in the queue.

    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::JOBS;

    /// Tests holding the thread now.
    static HOLDS: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn held() -> bool {
        HOLDS.load(Ordering::Relaxed) > 0
    }

    /// While it lives, the compile thread takes no job.
    pub(crate) struct Hold(());

    impl Hold {
        pub(crate) fn new() -> Hold {
            let _jobs = JOBS.jobs.lock();
            HOLDS.fetch_add(1, Ordering::Relaxed);
            Hold(())
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            let jobs = JOBS.jobs.lock();
            HOLDS.fetch_sub(1, Ordering::Relaxed);
            drop(jobs);
            JOBS.ready.notify_all();
        }
    }

    /// The jobs in the queue whose machine is `machine`, or that of a
    /// freed machine for none.
    pub(crate) fn queued(machine: Option<&crate::Vm>) -> usize {
        let jobs = JOBS.jobs.lock();
        jobs.iter()
            .filter(|job| match machine {
                Some(vm) => std::ptr::eq(job.machine.as_ptr(), &raw const *vm.shared),
                None => job.machine.strong_count() == 0,
            })
            .count()
    }
}
