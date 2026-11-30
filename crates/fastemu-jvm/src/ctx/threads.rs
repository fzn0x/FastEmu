//! Threads, waiting and posted work, for natives.

use std::time::{Duration, Instant};

use fastemu_core::LogLevel;

use super::{Ctx, JResult, Throw};
use crate::thread::{self, Starter};
use crate::value::ObjRef;

/// Why [`Ctx::wait_until`] returned. Wakeups are not precise: callers
/// check their own condition again, as with any condition variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// Another thread changed something: ended, posted a task,
    /// initialized a class, or called [`Ctx::notify_waiters`].
    Notified,
    /// The deadline passed.
    TimedOut,
    /// The thread was interrupted. The flag stays set.
    Interrupted,
    /// The virtual machine is paused.
    Paused,
}

impl Ctx<'_> {
    /// Releases the VM lock and waits for a change, until `deadline` if
    /// given. Returns `Err(Throw::Stop)` when the virtual machine stops.
    /// Rooted references stay valid; unrooted ones may not. A monitor
    /// given up and a `notify` do not end the wait: they wake only the
    /// threads waiting for them.
    pub fn wait_until(&mut self, deadline: Option<Instant>) -> JResult<Wake> {
        if self.is_interrupted() {
            return Ok(Wake::Interrupted);
        }
        if self.is_paused() {
            return Ok(Wake::Paused);
        }
        let timed_out = self.wait_raw(deadline)?;
        Ok(if self.is_interrupted() {
            Wake::Interrupted
        } else if self.is_paused() {
            Wake::Paused
        } else if timed_out {
            Wake::TimedOut
        } else {
            Wake::Notified
        })
    }

    /// Wakes every thread in [`Ctx::wait_until`], [`Ctx::wait_posted`]
    /// and `Thread.join`, so they check their conditions again. Threads in
    /// `Thread.sleep` and `Object.wait`, and threads waiting to enter a
    /// monitor, sleep on: nothing a native changes ends their waits.
    pub fn notify_waiters(&self) {
        self.shared.cond.notify_changed();
    }

    /// `Thread.sleep`: waits `duration`, throwing `InterruptedException`
    /// (and clearing the flag) if the thread is interrupted. Only the
    /// deadline, an interrupt, a stop, a pause or a resume wake it.
    pub fn sleep(&mut self, duration: Duration) -> JResult<()> {
        let deadline = Instant::now() + duration;
        // Whether the deadline passed. The wait tells, so the sleep reads
        // the clock once, here, and a wake costs no read of its own. On
        // Linux and Android the wait reads none either: it gives the
        // kernel the deadline itself, not the time left. On the Android
        // emulator each read is a call into the kernel. A sleep of no time
        // waits for nothing.
        let mut passed = duration.is_zero();
        loop {
            if self.take_interrupt() {
                return Err(
                    self.new_exception("java/lang/InterruptedException", Some("sleep interrupted"))
                );
            }
            if passed {
                break;
            }
            passed = self.wait_own(Some(deadline))?;
        }
        self.park_while_paused()
    }

    /// Whether tasks [`crate::Vm::post`] queued are waiting for
    /// [`Ctx::run_posted`].
    pub fn has_posted(&self) -> bool {
        !self.state.posted.is_empty()
    }

    /// Waits while the virtual machine is paused, so a sleep or wait that
    /// ends during a pause does not run Java until it resumes.
    pub(crate) fn park_while_paused(&mut self) -> JResult<()> {
        while self.is_paused() {
            self.wait_own(None)?;
        }
        Ok(())
    }

    /// Lets other threads run, as `Thread.yield` does; also a safepoint.
    pub fn yield_now(&mut self) -> JResult<()> {
        self.safepoint()
    }

    /// Whether this thread's interrupt flag is set.
    pub fn is_interrupted(&self) -> bool {
        self.state
            .threads
            .get(&self.tid)
            .is_some_and(|e| e.interrupted)
    }

    /// Sets this thread's interrupt flag, as
    /// `Thread.currentThread().interrupt()` does.
    pub(crate) fn interrupt_self(&mut self) {
        if let Some(e) = self.state.threads.get_mut(&self.tid) {
            e.interrupted = true;
        }
    }

    /// Clears the interrupt flag, returning whether it was set.
    pub fn take_interrupt(&mut self) -> bool {
        self.state
            .threads
            .get_mut(&self.tid)
            .is_some_and(|e| std::mem::take(&mut e.interrupted))
    }

    /// The `java.lang.Thread` object of this thread.
    pub fn current_thread(&mut self) -> ObjRef {
        let obj = self.state.threads[&self.tid].java_thread;
        self.root(obj)
    }

    /// Starts a Java thread whose body is `body`, as `Timer` threads are,
    /// and returns its `Thread` object. An exception the body returns is
    /// reported as uncaught. The closure must not capture [`ObjRef`]s; pass
    /// [`crate::GlobalRef`]s.
    ///
    /// The thread is one of the game's: it counts against
    /// [`crate::VmLimits::max_threads`], and past that this throws
    /// `OutOfMemoryError` at once. Unlike `Thread.start` and `new Timer()`,
    /// it never collects or waits for the threads of dropped timers to
    /// end, so it lets no other thread run.
    pub fn spawn_thread(
        &mut self,
        name: &str,
        body: impl FnOnce(&mut Ctx<'_>) -> JResult<()> + Send + 'static,
    ) -> JResult<ObjRef> {
        self.spawn_as(name, Box::new(body), Starter::Game)
    }

    /// Starts a Java thread like [`Ctx::spawn_thread`], for work the
    /// library does for a game and never hands to it, as MIDP's media
    /// events thread. It draws on the threads the host may have beyond
    /// `max_threads`, so a game that has started as many threads as it may
    /// still gets it.
    pub fn spawn_host_thread(
        &mut self,
        name: &str,
        body: impl FnOnce(&mut Ctx<'_>) -> JResult<()> + Send + 'static,
    ) -> JResult<ObjRef> {
        self.spawn_as(name, Box::new(body), Starter::Host)
    }

    fn spawn_as(
        &mut self,
        name: &str,
        body: thread::ThreadBody,
        starter: Starter,
    ) -> JResult<ObjRef> {
        match thread::spawn_with_new_object(self.shared, &mut self.state, name, body, starter) {
            Ok(obj) => Ok(self.root(obj)),
            Err(message) => Err(self.new_exception("java/lang/OutOfMemoryError", Some(&message))),
        }
    }

    /// Runs every task [`crate::Vm::post`] queued, in order, and returns
    /// how many ran. An exception a task throws is reported as uncaught
    /// and the next task runs.
    pub fn run_posted(&mut self) -> JResult<usize> {
        let mut ran = 0;
        while let Some(task) = self.state.posted.pop_front() {
            ran += 1;
            let result = self.local_frame(|ctx| task(ctx));
            match result {
                Ok(()) => {}
                Err(Throw::Stop) => return Err(Throw::Stop),
                Err(Throw::Exception(e)) => {
                    self.log(LogLevel::Err, "Exception in a posted task:");
                    crate::lang::throwable::print_stack_trace(self, e, LogLevel::Err);
                }
            }
        }
        Ok(ran)
    }

    /// Queues `task` for [`Ctx::run_posted`], as [`crate::Vm::post`] does.
    /// Natives use this one: `Vm::post` takes the VM lock, which the
    /// calling thread already holds. A task posted while
    /// [`crate::VmLimits::max_posted`] others wait is dropped, and the
    /// first one dropped logs a warning.
    pub fn post(&mut self, task: impl FnOnce(&mut Ctx<'_>) -> JResult<()> + Send + 'static) {
        if self
            .state
            .push_posted(self.shared, Box::new(task))
            .is_none()
        {
            self.shared.cond.notify_changed();
        }
    }

    /// Asks every thread to stop, as [`crate::Vm::stop`] does, from native
    /// code (which holds the VM lock `Vm::stop` would wait for). The
    /// calling native should then return `Err(Throw::Stop)`.
    pub fn stop_vm(&mut self) {
        self.shared
            .stopping
            .store(true, std::sync::atomic::Ordering::Release);
        self.shared.cond.notify_all();
    }

    /// Waits until a task is posted or `deadline` passes, and returns
    /// whether tasks are waiting.
    pub fn wait_posted(&mut self, deadline: Option<Instant>) -> JResult<bool> {
        while self.state.posted.is_empty() {
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Ok(false);
            }
            self.wait_raw(deadline)?;
        }
        Ok(true)
    }
}
