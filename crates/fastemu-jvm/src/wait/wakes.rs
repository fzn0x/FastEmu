//! What wakes a waiting Java thread. Each test counts the wakes that
//! ended a thread's waits before their deadlines ([`Ctx::wakes`]), not
//! how long anything took, so a slow machine cannot fail them.
//!
//! A thread says it is about to wait with the VM lock held and gives the
//! lock up only in the wait, so once another thread sees it say so, the
//! waiter is in the queue and every change after that is one it could
//! have been woken by.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ctx::{Ctx, GlobalRef, JResult, Throw};
use crate::{MemorySource, Vm, VmConfig};

/// How a thread's wait ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// It returned: the deadline passed, a `notify` chose it, or it took
    /// the monitor it waited for.
    Done,
    /// It threw `InterruptedException`.
    Interrupted,
}

/// What the threads of a test tell each other, kept in the machine.
#[derive(Default)]
struct Board {
    /// The threads that are about to wait, or wait now.
    waiting: Vec<&'static str>,
    /// How each thread's wait ended, and how many wakes it took.
    ended: Vec<(&'static str, Outcome, u32)>,
    /// Tells a thread that holds a monitor to go on.
    release: bool,
}

fn board<'a>(ctx: &'a mut Ctx<'_>) -> &'a mut Board {
    ctx.extension_mut::<Board>().expect("the board is set up")
}

/// A machine with a board and a thread that runs posted tasks, as MIDP's
/// event thread does, so tasks posted to stir it are taken.
fn machine() -> Vm {
    let vm = Vm::new(VmConfig::default(), Arc::new(MemorySource::new()), vec![]);
    vm.attach("setup", |ctx| ctx.set_extension(Board::default()));
    vm.spawn("event", |ctx| {
        loop {
            ctx.wait_posted(None)?;
            ctx.run_posted()?;
        }
    })
    .unwrap();
    vm
}

/// Polls `done` until it holds; panics after ten seconds.
fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn is_waiting(vm: &Vm, name: &'static str) -> bool {
    vm.attach("look", |ctx| board(ctx).waiting.contains(&name))
}

/// How the wait of `name` ended, once it has.
fn ended(vm: &Vm, name: &'static str) -> Option<(Outcome, u32)> {
    vm.attach("look", |ctx| {
        board(ctx)
            .ended
            .iter()
            .find(|(n, ..)| *n == name)
            .map(|&(_, outcome, wakes)| (outcome, wakes))
    })
}

fn wait_ended(vm: &Vm, name: &'static str) -> (Outcome, u32) {
    let mut seen = None;
    eventually(name, || {
        seen = ended(vm, name);
        seen.is_some()
    });
    seen.expect("checked above")
}

/// Changes the machine in ways that concern other threads: posted
/// tasks, what a native announces, threads that start and end, a monitor
/// taken, notified and given up. None of them is for a thread that
/// sleeps, waits on another monitor, or waits to enter one.
fn stir(vm: &Vm) {
    for _ in 0..3 {
        vm.post(|_| Ok(()));
        vm.attach("notifier", |ctx| {
            ctx.notify_waiters();
            let obj = ctx.construct("java/lang/Object", "()V", &[]).unwrap();
            ctx.monitor_enter(obj).unwrap();
            ctx.monitor_notify(obj, true).unwrap();
            ctx.monitor_exit(obj).unwrap();
        });
    }
    vm.spawn("passing", |_| Ok(())).unwrap();
    settle(vm);
}

/// Gives the threads the changes woke time to look and wait again, so a
/// thread woken by mistake counts the wake before the test goes on.
fn settle(vm: &Vm) {
    std::thread::sleep(Duration::from_millis(5));
    eventually("the threads to wait again", || {
        vm.activity()
            .is_some_and(|a| a.running() == 0 && a.posted == 0)
    });
}

/// Stirs the machine until the wait of `name` ends, as [`stir`] does,
/// with `also` each time; panics after ten seconds.
fn stir_until_ended(vm: &Vm, name: &'static str, also: impl Fn()) -> (Outcome, u32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(seen) = ended(vm, name) {
            return seen;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {name}");
        stir(vm);
        also();
    }
}

/// Records how a wait ended, and the wakes this thread took since
/// `before`.
fn record(ctx: &mut Ctx<'_>, name: &'static str, result: JResult<()>, before: u32) -> JResult<()> {
    let outcome = match result {
        Ok(()) => Outcome::Done,
        Err(Throw::Exception(_)) => Outcome::Interrupted,
        Err(Throw::Stop) => return Err(Throw::Stop),
    };
    let wakes = ctx.wakes - before;
    board(ctx).ended.push((name, outcome, wakes));
    Ok(())
}

/// Starts a thread that sleeps `duration`, and returns its `Thread`.
fn sleeper(vm: &Vm, name: &'static str, duration: Duration) -> GlobalRef {
    vm.attach("start", |ctx| {
        let thread = ctx
            .spawn_thread(name, move |ctx| {
                let before = ctx.wakes;
                board(ctx).waiting.push(name);
                let slept = ctx.sleep(duration);
                record(ctx, name, slept, before)
            })
            .unwrap();
        ctx.new_global(thread)
    })
}

/// Starts a thread that waits on `obj` until `deadline`, and returns its
/// `Thread`.
fn waiter(vm: &Vm, name: &'static str, obj: &Shared, deadline: Option<Instant>) -> GlobalRef {
    let obj = Arc::clone(obj);
    vm.attach("start", |ctx| {
        let thread = ctx
            .spawn_thread(name, move |ctx| {
                let obj = obj.get(ctx);
                ctx.monitor_enter(obj)?;
                let before = ctx.wakes;
                board(ctx).waiting.push(name);
                let waited = ctx.monitor_wait(obj, deadline);
                record(ctx, name, waited, before)?;
                ctx.monitor_exit(obj)
            })
            .unwrap();
        ctx.new_global(thread)
    })
}

/// Starts a thread that enters the monitor of `obj`, calls `notify` on it
/// if asked, says so, and holds it until told to go on. Then it gives
/// the monitor up, or with `exits` false ends while it still holds it.
fn holder(vm: &Vm, obj: &Shared, notify: bool, exits: bool) {
    let obj = Arc::clone(obj);
    vm.attach("start", |ctx| {
        ctx.spawn_thread("holder", move |ctx| {
            let obj = obj.get(ctx);
            ctx.monitor_enter(obj)?;
            if notify {
                ctx.monitor_notify(obj, false)?;
            }
            board(ctx).waiting.push("holder");
            while !board(ctx).release {
                ctx.wait_until(None)?;
            }
            if exits {
                ctx.monitor_exit(obj)?;
            }
            Ok(())
        })
        .unwrap();
    });
}

/// Starts a thread that enters the monitor of `obj` and gives it up.
fn enterer(vm: &Vm, name: &'static str, obj: &Shared) {
    let obj = Arc::clone(obj);
    vm.attach("start", |ctx| {
        ctx.spawn_thread(name, move |ctx| {
            let obj = obj.get(ctx);
            let before = ctx.wakes;
            let entered = ctx.monitor_enter(obj);
            record(ctx, name, entered, before)?;
            ctx.monitor_exit(obj)
        })
        .unwrap();
    });
}

/// A new object, for its monitor, shared by the threads of a test.
type Shared = Arc<GlobalRef>;

fn object(vm: &Vm) -> Shared {
    vm.attach("make", |ctx| {
        let obj = ctx.construct("java/lang/Object", "()V", &[]).unwrap();
        Arc::new(ctx.new_global(obj))
    })
}

/// Takes the monitor of `obj`, calls `notify` or `notifyAll` on it and
/// gives it up.
fn notify(vm: &Vm, obj: &Shared, all: bool) {
    vm.attach("notifier", |ctx| {
        let obj = obj.get(ctx);
        ctx.monitor_enter(obj).unwrap();
        ctx.monitor_notify(obj, all).unwrap();
        ctx.monitor_exit(obj).unwrap();
    });
}

fn interrupt(vm: &Vm, thread: &GlobalRef) {
    vm.attach("interrupter", |ctx| {
        let t = thread.get(ctx);
        ctx.call_virtual(t, "interrupt", "()V", &[]).unwrap();
    });
}

fn release(vm: &Vm) {
    vm.attach("releaser", |ctx| {
        board(ctx).release = true;
        ctx.notify_waiters();
    });
}

fn finish(vm: Vm) {
    vm.stop();
    assert!(vm.wait_finished(Some(Duration::from_secs(10))));
}

#[test]
fn a_sleep_wakes_for_an_interrupt_and_nothing_else() {
    let vm = machine();
    let thread = sleeper(&vm, "sleeper", Duration::from_secs(60));
    eventually("the sleep", || is_waiting(&vm, "sleeper"));
    stir(&vm);
    interrupt(&vm, &thread);
    assert_eq!(wait_ended(&vm, "sleeper"), (Outcome::Interrupted, 1));
    finish(vm);
}

#[test]
fn a_sleep_ends_at_its_deadline_unwoken() {
    let vm = machine();
    let start = Instant::now();
    sleeper(&vm, "sleeper", Duration::from_millis(30));
    // Changes come for as long as it sleeps.
    let seen = stir_until_ended(&vm, "sleeper", || {});
    assert!(start.elapsed() >= Duration::from_millis(30));
    assert_eq!(seen, (Outcome::Done, 0));
    finish(vm);
}

#[test]
fn an_interrupt_before_the_sleep_is_not_lost() {
    let vm = machine();
    vm.attach("start", |ctx| {
        ctx.spawn_thread("sleeper", |ctx| {
            ctx.interrupt_self();
            let before = ctx.wakes;
            let slept = ctx.sleep(Duration::from_secs(60));
            record(ctx, "sleeper", slept, before)
        })
        .unwrap();
    });
    assert_eq!(wait_ended(&vm, "sleeper"), (Outcome::Interrupted, 0));
    finish(vm);
}

#[test]
fn a_monitor_wait_wakes_only_for_a_notify_that_chooses_it_or_an_interrupt() {
    let vm = machine();
    let (a, b) = (object(&vm), object(&vm));
    // The first to wait on `a` is the one `notify` chooses.
    waiter(&vm, "first", &a, None);
    eventually("the first wait", || is_waiting(&vm, "first"));
    waiter(&vm, "second", &a, None);
    let on_b = waiter(&vm, "on b", &b, None);
    eventually("the other waits", || {
        is_waiting(&vm, "second") && is_waiting(&vm, "on b")
    });
    stir(&vm);
    interrupt(&vm, &on_b);
    assert_eq!(wait_ended(&vm, "on b"), (Outcome::Interrupted, 1));
    stir(&vm);
    notify(&vm, &a, false);
    assert_eq!(wait_ended(&vm, "first"), (Outcome::Done, 1));
    stir(&vm);
    notify(&vm, &a, true);
    assert_eq!(wait_ended(&vm, "second"), (Outcome::Done, 1));
    finish(vm);
}

#[test]
fn a_timed_monitor_wait_ends_at_its_deadline_unwoken() {
    let vm = machine();
    let (a, b) = (object(&vm), object(&vm));
    waiter(&vm, "other", &b, None);
    eventually("the other wait", || is_waiting(&vm, "other"));
    waiter(
        &vm,
        "timed",
        &a,
        Some(Instant::now() + Duration::from_millis(30)),
    );
    // Another thread is notified, and others stirred, for as long as it
    // waits.
    let seen = stir_until_ended(&vm, "timed", || notify(&vm, &b, true));
    assert_eq!(seen, (Outcome::Done, 0));
    assert_eq!(wait_ended(&vm, "other"), (Outcome::Done, 1));
    finish(vm);
}

#[test]
fn a_notify_as_the_time_runs_out_is_taken_not_lost() {
    let vm = machine();
    let a = object(&vm);
    let deadline = Instant::now() + Duration::from_millis(300);
    waiter(&vm, "timed", &a, Some(deadline));
    eventually("the timed wait", || is_waiting(&vm, "timed"));
    waiter(&vm, "untimed", &a, None);
    eventually("the untimed wait", || is_waiting(&vm, "untimed"));
    // The timed wait's deadline passes while this thread holds the VM
    // lock, so its thread cannot leave the wait set before the notify.
    let raced = vm.attach("notifier", |ctx| {
        if board(ctx).ended.iter().any(|(n, ..)| *n == "timed") {
            // The machine took longer than the deadline to start the
            // second waiter: there is no race to see.
            return false;
        }
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        std::thread::sleep(Duration::from_millis(5));
        let obj = a.get(ctx);
        ctx.monitor_enter(obj).unwrap();
        ctx.monitor_notify(obj, false).unwrap();
        ctx.monitor_exit(obj).unwrap();
        true
    });
    assert_eq!(wait_ended(&vm, "timed").0, Outcome::Done);
    if raced {
        // The notify chose the thread whose time ran out, which returns,
        // as Java allows; the other waits on, for a notify of its own.
        stir(&vm);
        assert_eq!(ended(&vm, "untimed"), None);
        notify(&vm, &a, false);
    }
    assert_eq!(wait_ended(&vm, "untimed"), (Outcome::Done, 1));
    finish(vm);
}

/// A thread blocked on a monitor wakes when its owner gives it up, by
/// `monitorexit` or by ending while it holds it.
fn blocked_until_given_up(exits: bool) {
    let vm = machine();
    let m = object(&vm);
    holder(&vm, &m, false, exits);
    eventually("the holder", || is_waiting(&vm, "holder"));
    enterer(&vm, "enterer", &m);
    eventually("the enterer to block", || {
        vm.activity().is_some_and(|a| a.blocked == 1)
    });
    stir(&vm);
    release(&vm);
    assert_eq!(wait_ended(&vm, "enterer"), (Outcome::Done, 1));
    finish(vm);
}

#[test]
fn a_blocked_monitor_enter_wakes_only_when_the_monitor_is_given_up() {
    blocked_until_given_up(true);
}

#[test]
fn a_thread_that_ends_holding_a_monitor_wakes_the_threads_waiting_to_enter() {
    blocked_until_given_up(false);
}

#[test]
fn a_notified_wait_takes_the_monitor_back_once_it_is_given_up() {
    let vm = machine();
    let a = object(&vm);
    waiter(&vm, "waiter", &a, None);
    eventually("the wait", || is_waiting(&vm, "waiter"));
    // The holder notifies and keeps the monitor, so the waiter wakes and
    // blocks taking it back.
    holder(&vm, &a, true, true);
    eventually("the waiter to block", || {
        vm.activity().is_some_and(|a| a.blocked == 1)
    });
    stir(&vm);
    release(&vm);
    // One wake for the notify, one for the monitor.
    assert_eq!(wait_ended(&vm, "waiter"), (Outcome::Done, 2));
    finish(vm);
}

#[test]
fn a_stop_wakes_every_waiter() {
    let vm = machine();
    sleeper(&vm, "sleeper", Duration::from_secs(60));
    let a = object(&vm);
    waiter(&vm, "waiter", &a, None);
    eventually("the waits", || {
        is_waiting(&vm, "sleeper") && is_waiting(&vm, "waiter")
    });
    let m = object(&vm);
    holder(&vm, &m, false, true);
    eventually("the holder", || is_waiting(&vm, "holder"));
    enterer(&vm, "enterer", &m);
    eventually("the enterer to block", || {
        vm.activity().is_some_and(|a| a.blocked == 1)
    });
    vm.stop();
    assert!(vm.wait_finished(Some(Duration::from_secs(10))));
}
