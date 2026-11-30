//! The virtual machine's wait queue: a condition variable whose wakes
//! reach only the threads they concern, with deadlines precise to about
//! a millisecond on every platform.
//!
//! Every blocked Java thread (in `sleep`, `wait`, `join`, a contended
//! monitor, `Ctx::wait_until`) and a host thread in `Vm::wait_finished`
//! wait on one [`WaitQueue`] per virtual machine. Each waiter says what
//! it waits for, its [`Topic`], and a wake goes only to the waiters of
//! its topic: a sleeping thread wakes for its deadline, an interrupt or a
//! stop, not for every repaint another thread asks for.
//!
//! It works as a condition variable does, but each thread waits on a
//! [`Signal`] of its own, the best wait each platform has:
//!
//! - On Linux and Android, a futex whose timed waits take an absolute
//!   deadline, so a wait reads no clock: on the Android emulator each read
//!   is a call into the kernel, and a sleeping game thread spent most of
//!   its time in them.
//! - On Windows, an event and a high-resolution timer, instead of the
//!   15.6 ms system tick that condition variables time out on there.
//! - Elsewhere, a mutex and a condition variable, whose timeouts are
//!   already precise.

#[cfg(any(target_os = "linux", target_os = "android"))]
mod futex;
#[cfg(any(test, not(any(target_os = "linux", target_os = "android"))))]
mod portable;
#[cfg(test)]
mod wakes;
// The Win32 event and timer calls are foreign functions.
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use parking_lot::{Mutex, MutexGuard};

use crate::thread::ThreadId;
use crate::value::ObjRef;

/// A flag one thread waits on and others raise.
enum Signal {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    Futex(futex::Signal),
    #[cfg(windows)]
    Windows(windows::Signal),
    /// On Linux and Android only in tests, which try every kind.
    #[cfg(any(test, not(any(target_os = "linux", target_os = "android"))))]
    Portable(portable::Signal),
}

impl Signal {
    fn new() -> Self {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        return Signal::Futex(futex::Signal::default());
        #[cfg(windows)]
        if let Some(signal) = windows::Signal::new() {
            return Signal::Windows(signal);
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        Signal::Portable(portable::Signal::default())
    }

    fn reset(&self) {
        match self {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Signal::Futex(s) => s.reset(),
            #[cfg(windows)]
            Signal::Windows(s) => s.reset(),
            #[cfg(any(test, not(any(target_os = "linux", target_os = "android"))))]
            Signal::Portable(s) => s.reset(),
        }
    }

    fn raise(&self) {
        match self {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Signal::Futex(s) => s.raise(),
            #[cfg(windows)]
            Signal::Windows(s) => s.raise(),
            #[cfg(any(test, not(any(target_os = "linux", target_os = "android"))))]
            Signal::Portable(s) => s.raise(),
        }
    }

    /// Returns whether `deadline` passed before a raise.
    fn wait(&self, deadline: Option<Instant>) -> bool {
        match self {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Signal::Futex(s) => s.wait(deadline),
            #[cfg(windows)]
            Signal::Windows(s) => s.wait(deadline),
            #[cfg(any(test, not(any(target_os = "linux", target_os = "android"))))]
            Signal::Portable(s) => s.wait(deadline),
        }
    }
}

thread_local! {
    /// The calling OS thread's signal, made on its first wait.
    static SIGNAL: Arc<Signal> = Arc::new(Signal::new());
}

/// What a waiter waits for. A wake reaches only the waiters of its
/// topic, besides the thread it names; [`WaitQueue::notify_all`], for a
/// stop, a pause and a resume, reaches every waiter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Topic {
    /// Nothing but what is meant for the waiting thread itself
    /// ([`WaitQueue::notify_thread`]): a `notify` that chose it, or an
    /// interrupt. `Thread.sleep`, `Object.wait` and a pause wait so.
    Own,
    /// The monitor of this object, given up by its owner
    /// ([`WaitQueue::notify_monitor`]).
    Monitor(ObjRef),
    /// Any change to the machine's state ([`WaitQueue::notify_changed`]):
    /// a task posted, a thread ended, a class initialized, or what a
    /// native announces with `Ctx::notify_waiters`. Natives in
    /// `Ctx::wait_until`, `Thread.join` and host threads wait so.
    Change,
}

/// Who waits, and for what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Interest {
    /// The Java thread that waits; `None` for a host thread.
    pub(crate) thread: Option<ThreadId>,
    pub(crate) topic: Topic,
}

impl Interest {
    /// A host thread that waits for any change, as `Vm::wait_finished`
    /// does.
    pub(crate) const HOST: Interest = Interest {
        thread: None,
        topic: Topic::Change,
    };
}

/// A thread in the queue.
struct Waiter {
    signal: Arc<Signal>,
    interest: Interest,
}

/// Threads waiting for a change to state behind a mutex, as with a
/// condition variable: [`WaitQueue::wait`] releases the lock, and a
/// notify wakes the waiters it concerns.
///
/// A waiter joins the queue before it releases the lock, so a change made
/// under the lock and then notified always wakes a waiter of its topic.
/// Wakeups are not precise: a woken thread checks its condition again.
#[derive(Default)]
pub(crate) struct WaitQueue {
    /// The threads waiting now. Taken only briefly, never while taking the
    /// lock a waiter released.
    waiters: Mutex<Vec<Waiter>>,
    /// Whether a notifier that could not take the lock first has woken
    /// the queue; see [`WaitQueue::notify_all_unlocked`].
    missed: AtomicBool,
}

impl WaitQueue {
    /// Joins the queue, as the first step of a wait that is about to
    /// release its lock. Returns the thread's signal, and whether a wake
    /// went by that this thread may not have seen: then it must not block.
    fn join(&self, interest: Interest) -> (Arc<Signal>, bool) {
        let signal = SIGNAL.with(Arc::clone);
        signal.reset();
        self.waiters.lock().push(Waiter {
            signal: Arc::clone(&signal),
            interest,
        });
        let missed = self.missed.swap(false, Ordering::AcqRel);
        (signal, missed)
    }

    fn leave(&self, signal: &Arc<Signal>) {
        let mut waiters = self.waiters.lock();
        if let Some(i) = waiters.iter().position(|w| Arc::ptr_eq(&w.signal, signal)) {
            waiters.swap_remove(i);
        }
    }

    /// Releases the lock `guard` holds until a notify that concerns
    /// `interest` or `deadline`, then takes it again. Returns whether the
    /// deadline passed. May also return early, as condition variables may.
    pub(crate) fn wait<T>(
        &self,
        guard: &mut MutexGuard<'_, T>,
        deadline: Option<Instant>,
        interest: Interest,
    ) -> bool {
        let (signal, missed) = self.join(interest);
        let timed_out = !missed && MutexGuard::unlocked(guard, || signal.wait(deadline));
        self.leave(&signal);
        timed_out
    }

    /// Like [`WaitQueue::wait`], but gives the lock up for good: the
    /// caller takes it again as it sees fit, a host thread for instance
    /// with a deadline of its own, since the lock may be held for ever.
    pub(crate) fn wait_released<T>(
        &self,
        guard: MutexGuard<'_, T>,
        deadline: Option<Instant>,
        interest: Interest,
    ) -> bool {
        let (signal, missed) = self.join(interest);
        drop(guard);
        let timed_out = !missed && signal.wait(deadline);
        self.leave(&signal);
        timed_out
    }

    /// Wakes the waiters `concerned` picks.
    fn notify_where(&self, concerned: impl Fn(Interest) -> bool) {
        for waiter in self.waiters.lock().iter() {
            if concerned(waiter.interest) {
                waiter.signal.raise();
            }
        }
    }

    /// Wakes every thread in [`WaitQueue::wait`], whatever it waits for.
    pub(crate) fn notify_all(&self) {
        self.notify_where(|_| true);
    }

    /// Wakes the threads that wait for any change ([`Topic::Change`]).
    pub(crate) fn notify_changed(&self) {
        self.notify_where(|i| i.topic == Topic::Change);
    }

    /// Wakes the threads waiting to enter the monitor of `obj`.
    pub(crate) fn notify_monitor(&self, obj: ObjRef) {
        self.notify_where(|i| i.topic == Topic::Monitor(obj));
    }

    /// Wakes the Java thread `tid`, whatever it waits for.
    pub(crate) fn notify_thread(&self, tid: ThreadId) {
        self.notify_where(|i| i.thread == Some(tid));
    }

    /// Wakes every thread in [`WaitQueue::wait`] for a notifier that
    /// could not take the lock they wait on, and so cannot tell whether a
    /// thread that holds it checked its condition before this change and
    /// has yet to join the queue. That thread's next wait returns at once
    /// instead of blocking, and checks again.
    pub(crate) fn notify_all_unlocked(&self) {
        self.missed.store(true, Ordering::Release);
        self.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// One signal of each kind this platform has.
    fn signals() -> Vec<Signal> {
        vec![
            Signal::Portable(portable::Signal::default()),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Signal::Futex(futex::Signal::default()),
            #[cfg(windows)]
            Signal::Windows(windows::Signal::new().expect("an event")),
        ]
    }

    #[test]
    fn a_raise_before_the_wait_is_kept_until_reset() {
        for signal in signals() {
            signal.raise();
            assert!(!signal.wait(Some(Instant::now() + Duration::from_secs(5))));
            signal.raise();
            signal.reset();
            assert!(signal.wait(Some(Instant::now() + Duration::from_millis(1))));
            assert!(signal.wait(Some(Instant::now())), "a past deadline");
        }
    }

    #[test]
    fn a_wake_without_the_lock_reaches_a_thread_that_waits_after_it() {
        let queue = WaitQueue::default();
        let lock = Mutex::new(());
        let mut guard = lock.lock();
        // This thread checked its condition under the lock. The notifier
        // could not take the lock, so its wake went out before this thread
        // joined the queue.
        queue.notify_all_unlocked();
        let start = Instant::now();
        let timed_out = queue.wait(
            &mut guard,
            Some(start + Duration::from_secs(10)),
            Interest::HOST,
        );
        assert!(!timed_out, "the wait returned at once");
        assert!(start.elapsed() < Duration::from_secs(5));
        // Only the wait that follows the wake returns early.
        let timed_out = queue.wait(
            &mut guard,
            Some(Instant::now() + Duration::from_millis(5)),
            Interest::HOST,
        );
        assert!(timed_out, "the next wait blocks until its deadline");
    }

    #[test]
    fn a_released_wait_leaves_the_lock_to_others_and_ends_at_its_deadline() {
        let queue = WaitQueue::default();
        let lock = Mutex::new(());
        let guard = lock.lock();
        let start = Instant::now();
        let timed_out = queue.wait_released(
            guard,
            Some(start + Duration::from_millis(5)),
            Interest::HOST,
        );
        assert!(timed_out);
        assert!(lock.try_lock().is_some(), "the guard was given up");
    }

    /// How long each of ten waits for `wait` took, sorted.
    fn timed(signal: &Signal, wait: Duration) -> Vec<Duration> {
        let mut took: Vec<Duration> = (0..10)
            .map(|_| {
                let start = Instant::now();
                assert!(signal.wait(Some(start + wait)), "nothing raised it");
                start.elapsed()
            })
            .collect();
        took.sort();
        took
    }

    #[test]
    fn deadlines_never_pass_much_early() {
        for signal in signals() {
            let took = timed(&signal, Duration::from_millis(2));
            assert!(took[0] >= Duration::from_micros(1500), "{took:?}");
        }
    }

    /// The medians of ten waits for `wait` and of ten host sleeps of the
    /// same length, taken in turn.
    fn medians_beside_sleeps(signal: &Signal, wait: Duration) -> (Duration, Duration) {
        let mut waits = Vec::new();
        let mut sleeps = Vec::new();
        for _ in 0..10 {
            let start = Instant::now();
            assert!(signal.wait(Some(start + wait)), "nothing raised it");
            waits.push(start.elapsed());
            let start = Instant::now();
            std::thread::sleep(wait);
            sleeps.push(start.elapsed());
        }
        waits.sort();
        sleeps.sort();
        (waits[5], sleeps[5])
    }

    #[test]
    fn deadlines_pass_close_to_on_time() {
        let signal = Signal::new();
        // Generous for loaded machines, and measured again while late, as
        // other tests share the machine; the Windows tick is 15.6 ms, so
        // waits on it are late every time. macOS coalesces timers, and on
        // CI's virtual machines its 5 ms waits take some 20 ms, so there
        // the test only catches waits that are far off.
        let late = if cfg!(target_os = "macos") {
            Duration::from_millis(45)
        } else {
            Duration::from_millis(9)
        };
        // A busy machine wakes every thread late, the host's own precise
        // sleeps too: under load both take 10 to 15 ms. So a round is late
        // only when its waits are also half again as long as the sleeps
        // taken between them. Waits on the tick fail both ways (15.6 ms
        // against about 5).
        let rounds: Vec<(Duration, Duration)> = (0..3)
            .map(|_| medians_beside_sleeps(&signal, Duration::from_millis(5)))
            .take_while(|&(wait, sleep)| wait >= late && wait >= sleep * 3 / 2)
            .collect();
        assert!(
            rounds.len() < 3,
            "late every time (waits, host sleeps): {rounds:?}"
        );
    }

    #[test]
    fn notify_all_wakes_every_waiter() {
        let state = Arc::new((Mutex::new(0), WaitQueue::default()));
        let threads: Vec<_> = (0..3)
            .map(|_| {
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    let (lock, queue) = &*state;
                    let mut guard = lock.lock();
                    *guard += 1;
                    while *guard < 10 {
                        queue.wait(&mut guard, None, Interest::HOST);
                    }
                })
            })
            .collect();
        let (lock, queue) = &*state;
        loop {
            let mut guard = lock.lock();
            if *guard == 3 {
                *guard = 10;
                break;
            }
            queue.wait(
                &mut guard,
                Some(Instant::now() + Duration::from_millis(1)),
                Interest::HOST,
            );
        }
        queue.notify_all();
        for t in threads {
            t.join().unwrap();
        }
        assert!(state.1.waiters.lock().is_empty());
    }

    /// Puts a waiter for `interest` in `queue` with a signal of its own,
    /// as a thread that joined and blocks would be, and returns the signal.
    fn waiter(queue: &WaitQueue, interest: Interest) -> Arc<Signal> {
        let signal = Arc::new(Signal::new());
        queue.waiters.lock().push(Waiter {
            signal: Arc::clone(&signal),
            interest,
        });
        signal
    }

    /// Whether `signal` was raised, and lowers it. A raised signal ends
    /// its wait at once; one not raised waits out a millisecond.
    fn raised(signal: &Signal) -> bool {
        !signal.wait(Some(Instant::now() + Duration::from_millis(1)))
    }

    #[test]
    fn a_notify_wakes_only_the_waiters_it_concerns() {
        let queue = WaitQueue::default();
        let (t1, t2) = (ThreadId(1), ThreadId(2));
        let (a, b) = (ObjRef::from_index(10), ObjRef::from_index(11));
        let of = |thread, topic| Interest {
            thread: Some(thread),
            topic,
        };
        let sleeper = waiter(&queue, of(t1, Topic::Own));
        let on_a = waiter(&queue, of(t2, Topic::Monitor(a)));
        let changes = waiter(&queue, Interest::HOST);
        let all = [&sleeper, &on_a, &changes];
        let woken = |notify: &dyn Fn()| {
            notify();
            all.map(|s| raised(s))
        };
        assert_eq!(woken(&|| queue.notify_changed()), [false, false, true]);
        assert_eq!(woken(&|| queue.notify_monitor(b)), [false, false, false]);
        assert_eq!(woken(&|| queue.notify_monitor(a)), [false, true, false]);
        assert_eq!(woken(&|| queue.notify_thread(t1)), [true, false, false]);
        // A thread is woken by its own wake whatever it waits for.
        assert_eq!(woken(&|| queue.notify_thread(t2)), [false, true, false]);
        assert_eq!(woken(&|| queue.notify_thread(ThreadId(3))), [false; 3]);
        assert_eq!(woken(&|| queue.notify_all()), [true; 3]);
    }

    #[test]
    fn a_wake_without_the_lock_reaches_a_thread_whatever_it_waits_for() {
        let queue = WaitQueue::default();
        let lock = Mutex::new(());
        let mut guard = lock.lock();
        queue.notify_all_unlocked();
        let own = Interest {
            thread: Some(ThreadId(1)),
            topic: Topic::Own,
        };
        let start = Instant::now();
        let timed_out = queue.wait(&mut guard, Some(start + Duration::from_secs(10)), own);
        assert!(!timed_out, "the wait returned at once");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
