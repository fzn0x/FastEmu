//! A wakeup signal on a futex, for Linux and Android, whose timed waits
//! read no clock.
//!
//! The portable signal's condition variable waits in parking_lot's timed
//! park, which reads the clock before each futex wait, to make its
//! deadline relative, and again after it, to see whether the deadline
//! passed: two reads for a wait that times out, more for one woken early.
//! On the Android emulator each read is a call into the kernel, 7 to 100
//! microseconds when the host is busy, and under `Thread.sleep` they took
//! most of a game thread's time (#143).
//!
//! `FUTEX_WAIT_BITSET` takes its deadline as a time of `CLOCK_MONOTONIC`,
//! the clock `Instant` reads on Linux and Android, and the kernel tells
//! when it passed, so a wait that times out reads no clock. Rust's own
//! `std` waits so too. The calls are rustix's safe wrappers.

use std::num::NonZeroU32;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::thread::futex;
use rustix::time::{ClockId, Timespec, clock_gettime};

/// The flag is down, and its thread does not wait on it.
const LOWERED: u32 = 0;
/// The flag is up: the next wait takes it and returns at once.
const RAISED: u32 = 1;
/// The flag is down, and its thread waits on it or is about to: a raise
/// must wake it.
const WAITING: u32 = 2;

/// A futex wait woken by any wake, as `FUTEX_WAIT` is.
const ANY: NonZeroU32 = NonZeroU32::MAX;

/// A flag one thread waits on and others raise.
#[derive(Default)]
pub(super) struct Signal {
    word: AtomicU32,
}

impl Signal {
    /// Lowers the flag, forgetting a raise no wait took.
    pub(super) fn reset(&self) {
        self.word.store(LOWERED, Ordering::Relaxed);
    }

    /// Raises the flag: wakes the waiting thread, or makes its next wait
    /// return at once.
    pub(super) fn raise(&self) {
        if self.word.swap(RAISED, Ordering::Release) == WAITING {
            // Only the thread the signal belongs to waits on it. A wake
            // that fails leaves the flag up, which the thread sees as soon
            // as its wait returns.
            let _ = futex::wake(&self.word, futex::Flags::PRIVATE, 1);
        }
    }

    /// Waits until the flag is raised, and lowers it, or until `deadline`
    /// passes. Returns whether the deadline passed first.
    pub(super) fn wait(&self, deadline: Option<Instant>) -> bool {
        // A deadline past what a timespec holds is centuries away: the
        // wait takes none.
        let until = deadline.and_then(monotonic);
        loop {
            if let Err(RAISED) =
                self.word
                    .compare_exchange(LOWERED, WAITING, Ordering::Acquire, Ordering::Acquire)
            {
                self.word.store(LOWERED, Ordering::Relaxed);
                return false;
            }
            match futex::wait_bitset(
                &self.word,
                futex::Flags::PRIVATE,
                WAITING,
                until.as_ref(),
                ANY,
            ) {
                // The deadline passed, by the kernel's clock. A raise that
                // came as it did still counts, as the portable signal's.
                Err(Errno::TIMEDOUT) => return self.lower_at_deadline(),
                // Woken, raised before the wait began, or a signal handler
                // ran: the flag says which.
                Ok(()) | Err(Errno::AGAIN | Errno::INTR) => {}
                // The kernel has no other answer for this call. Should one
                // come all the same, the wait polls the flag and the clock,
                // so that it neither spins nor waits for ever.
                Err(_) => {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        return self.lower_at_deadline();
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    /// Lowers the flag once the deadline passed. Returns whether the wait
    /// timed out: not if a raise came first.
    fn lower_at_deadline(&self) -> bool {
        self.word.swap(LOWERED, Ordering::Acquire) != RAISED
    }
}

/// An instant, and the time `CLOCK_MONOTONIC` read just after it. That is
/// the clock `Instant` reads on Linux and Android, so any instant's time
/// on it is this time moved by the instant's distance from this one.
struct Base {
    instant: Instant,
    clock: Duration,
}

/// Taken on the first timed wait of the process.
static BASE: LazyLock<Base> = LazyLock::new(|| {
    // The instant's own time lies between the reads before and after it.
    // Taking the one after makes every deadline fall due on or after its
    // instant, late by at most the time between the reads, the least of
    // three tries.
    (0..3)
        .map(|_| {
            let before = clock_now();
            let instant = Instant::now();
            let clock = clock_now();
            (clock.saturating_sub(before), Base { instant, clock })
        })
        .min_by_key(|(gap, _)| *gap)
        .map(|(_, base)| base)
        .expect("three tries")
});

/// What `CLOCK_MONOTONIC` reads now.
fn clock_now() -> Duration {
    Duration::try_from(clock_gettime(ClockId::Monotonic)).unwrap_or_default()
}

/// The time of `CLOCK_MONOTONIC` at `deadline`, or a few microseconds
/// after it; `None` past what a timespec holds.
fn monotonic(deadline: Instant) -> Option<Timespec> {
    let base = &*BASE;
    let at = match deadline.checked_duration_since(base.instant) {
        Some(after) => base.clock.checked_add(after)?,
        None => base
            .clock
            .saturating_sub(base.instant.duration_since(deadline)),
    };
    Timespec::try_from(at).ok()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn as_duration(t: Timespec) -> Duration {
        Duration::try_from(t).expect("a time after boot")
    }

    #[test]
    fn a_deadline_falls_due_at_its_time_on_the_monotonic_clock() {
        for ahead in [Duration::ZERO, Duration::from_millis(10)] {
            let before = clock_now();
            let deadline = Instant::now() + ahead;
            let after = clock_now();
            let at = as_duration(monotonic(deadline).expect("a deadline that fits"));
            assert!(at >= before + ahead, "{at:?} before {before:?} + {ahead:?}");
            // Late by the time between two reads at most, which a busy
            // machine can stretch.
            let late = after + ahead + Duration::from_millis(50);
            assert!(at <= late, "{at:?} after {late:?}");
        }
    }

    #[test]
    fn a_deadline_before_the_base_falls_due_before_it() {
        let base = &*BASE;
        let Some(earlier) = base.instant.checked_sub(Duration::from_millis(5)) else {
            return;
        };
        let at = as_duration(monotonic(earlier).expect("a past deadline fits"));
        assert_eq!(at + Duration::from_millis(5), base.clock);
    }

    #[test]
    fn a_raise_wakes_the_thread_that_waits() {
        let signal = Arc::new(Signal::default());
        let waiter = {
            let signal = Arc::clone(&signal);
            std::thread::spawn(move || {
                let start = Instant::now();
                let timed_out = signal.wait(Some(start + Duration::from_secs(30)));
                (timed_out, start.elapsed())
            })
        };
        // Raise only once the thread blocks, so the raise must wake it.
        while signal.word.load(Ordering::Acquire) != WAITING {
            std::thread::yield_now();
        }
        signal.raise();
        let (timed_out, took) = waiter.join().unwrap();
        assert!(!timed_out);
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert_eq!(signal.word.load(Ordering::Relaxed), LOWERED);
    }

    #[test]
    fn a_wait_that_times_out_leaves_the_flag_down() {
        let signal = Signal::default();
        assert!(signal.wait(Some(Instant::now() + Duration::from_millis(2))));
        assert_eq!(signal.word.load(Ordering::Relaxed), LOWERED);
        signal.raise();
        assert_eq!(
            signal.word.load(Ordering::Relaxed),
            RAISED,
            "no waiter to wake"
        );
        assert!(!signal.wait(None), "the raise is taken at once");
    }
}
