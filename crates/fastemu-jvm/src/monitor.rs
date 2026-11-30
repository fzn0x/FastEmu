//! Java monitors: `synchronized`, `wait`, `notify` and `notifyAll`.
//!
//! A monitor exists only while some thread owns it or waits on it. Every
//! blocked thread waits on the VM's one wait queue, which releases the VM
//! lock, and checks its own condition again when woken. A thread that
//! waits to enter wakes only when the monitor is given up, and one in
//! `wait` only when a `notify` chooses it, it is interrupted or its time
//! is up.

use std::time::Instant;

use crate::ctx::{Ctx, JResult};
use crate::thread::{Doing, ThreadId};
use crate::value::ObjRef;
use crate::wait::Topic;

#[derive(Debug, Default)]
pub(crate) struct Monitor {
    pub(crate) owner: Option<ThreadId>,
    /// How many times the owner entered.
    pub(crate) count: u32,
    /// Threads blocked trying to enter.
    pub(crate) entering: u32,
    /// Threads in `wait`, in arrival order.
    pub(crate) waiters: Vec<ThreadId>,
}

impl Monitor {
    fn is_idle(&self) -> bool {
        self.owner.is_none() && self.entering == 0 && self.waiters.is_empty()
    }
}

impl crate::vm::VmState {
    /// [`Ctx::may_skip_monitor`] for thread `tid`, which a native's leaf
    /// asks without a context.
    #[inline]
    pub(crate) fn may_skip_monitor(&self, tid: ThreadId, obj: ObjRef) -> bool {
        self.monitors.get(&obj).is_none_or(|m| m.owner == Some(tid))
    }
}

impl Ctx<'_> {
    /// Enters the monitor of `obj`, waiting while another thread owns it.
    pub fn monitor_enter(&mut self, obj: ObjRef) -> JResult<()> {
        let me = self.tid;
        loop {
            let m = self.state.monitors.entry(obj).or_default();
            match m.owner {
                None => {
                    m.owner = Some(me);
                    m.count = 1;
                    return Ok(());
                }
                Some(owner) if owner == me => {
                    m.count += 1;
                    return Ok(());
                }
                Some(_) => {
                    m.entering += 1;
                    let woke = self.wait_on(None, Topic::Monitor(obj), Doing::Blocked);
                    if let Some(m) = self.state.monitors.get_mut(&obj) {
                        m.entering -= 1;
                    }
                    woke?;
                }
            }
        }
    }

    /// Leaves the monitor of `obj`. Throws `IllegalMonitorStateException`
    /// if this thread does not own it.
    pub fn monitor_exit(&mut self, obj: ObjRef) -> JResult<()> {
        let me = self.tid;
        let Some(m) = self
            .state
            .monitors
            .get_mut(&obj)
            .filter(|m| m.owner == Some(me))
        else {
            return Err(self.new_exception("java/lang/IllegalMonitorStateException", None));
        };
        m.count -= 1;
        if m.count == 0 {
            m.owner = None;
            let wake = m.entering > 0;
            if m.is_idle() {
                self.state.monitors.remove(&obj);
            }
            if wake {
                self.shared.cond.notify_monitor(obj);
            }
        }
        Ok(())
    }

    fn owned_monitor(&mut self, obj: ObjRef) -> JResult<&mut Monitor> {
        let me = self.tid;
        if self
            .state
            .monitors
            .get(&obj)
            .is_some_and(|m| m.owner == Some(me))
        {
            Ok(self.state.monitors.get_mut(&obj).expect("checked above"))
        } else {
            Err(self.new_exception(
                "java/lang/IllegalMonitorStateException",
                Some("current thread is not owner"),
            ))
        }
    }

    /// `Object.wait`: releases the monitor of `obj` until notified,
    /// interrupted or past `deadline`, then takes it back.
    pub fn monitor_wait(&mut self, obj: ObjRef, deadline: Option<Instant>) -> JResult<()> {
        let me = self.tid;
        self.owned_monitor(obj)?;
        if self.take_interrupt() {
            return Err(self.new_exception("java/lang/InterruptedException", None));
        }
        let m = self.owned_monitor(obj)?;
        let saved = m.count;
        m.owner = None;
        m.count = 0;
        m.waiters.push(me);
        let wake_entering = m.entering > 0;
        if let Some(e) = self.state.threads.get_mut(&me) {
            e.notified = false;
        }
        if wake_entering {
            self.shared.cond.notify_monitor(obj);
        }
        let mut interrupted = false;
        let mut outcome = Ok(());
        // Whether the deadline passed, as the wait tells, so a wake reads
        // no clock of its own. A `notify` that comes as the time runs out
        // still counts, as it is checked first.
        let mut passed = false;
        loop {
            let entry = self
                .state
                .threads
                .get_mut(&me)
                .expect("a running thread has an entry");
            if entry.notified {
                break;
            }
            if entry.interrupted {
                entry.interrupted = false;
                interrupted = true;
                break;
            }
            if passed {
                break;
            }
            match self.wait_own(deadline) {
                Ok(timed_out) => passed = timed_out,
                Err(e) => {
                    outcome = Err(e);
                    break;
                }
            }
        }
        if let Some(m) = self.state.monitors.get_mut(&obj) {
            m.waiters.retain(|&t| t != me);
        }
        outcome?;
        // A wait that ends while paused parks before it takes the monitor
        // back, so a host thread may still enter it meanwhile.
        self.park_while_paused()?;
        // Take the monitor back before returning, as Java requires.
        loop {
            let m = self.state.monitors.entry(obj).or_default();
            if m.owner.is_none() {
                m.owner = Some(me);
                m.count = saved;
                break;
            }
            m.entering += 1;
            let woke = self.wait_on(None, Topic::Monitor(obj), Doing::Blocked);
            if let Some(m) = self.state.monitors.get_mut(&obj) {
                m.entering -= 1;
            }
            woke?;
        }
        if interrupted {
            return Err(self.new_exception("java/lang/InterruptedException", None));
        }
        Ok(())
    }

    /// `Object.notify` (`all` false) and `Object.notifyAll` (`all` true).
    pub fn monitor_notify(&mut self, obj: ObjRef, all: bool) -> JResult<()> {
        let m = self.owned_monitor(obj)?;
        let woken: Vec<ThreadId> = if all {
            std::mem::take(&mut m.waiters)
        } else if m.waiters.is_empty() {
            Vec::new()
        } else {
            vec![m.waiters.remove(0)]
        };
        if woken.is_empty() {
            return Ok(());
        }
        for tid in woken {
            if let Some(e) = self.state.threads.get_mut(&tid) {
                e.notified = true;
            }
            self.shared.cond.notify_thread(tid);
        }
        Ok(())
    }

    /// Whether a synchronized body that keeps the VM lock throughout may
    /// run on `obj` without entering its monitor: no thread owns the
    /// monitor and none waits for it or to enter it, or this thread owns
    /// it.
    ///
    /// The body must neither wait nor call Java, so no other thread runs
    /// until it is done. Entering and leaving a free monitor around it
    /// leaves the monitor as it was, and so does counting this thread's
    /// entry up and down: no thread can see whether it happened. A monitor
    /// another thread owns, or one that threads wait for, is entered as
    /// usual, which blocks until it is free.
    #[inline]
    pub(crate) fn may_skip_monitor(&self, obj: ObjRef) -> bool {
        self.state.may_skip_monitor(self.tid, obj)
    }

    /// Runs `f` holding the monitor of `obj`, as a `synchronized` method
    /// or block does. When `brief` says that `f` neither waits nor calls
    /// Java, and [`Ctx::may_skip_monitor`] allows it, `f` runs without
    /// entering the monitor.
    #[inline]
    pub(crate) fn synchronized<T>(
        &mut self,
        obj: ObjRef,
        brief: bool,
        f: impl FnOnce(&mut Self) -> JResult<T>,
    ) -> JResult<T> {
        if brief && self.may_skip_monitor(obj) {
            return f(self);
        }
        self.monitor_enter(obj)?;
        let result = f(self);
        // As the machine leaves a synchronized native's monitor: this
        // thread owns it, so leaving cannot fail.
        let _ = self.monitor_exit(obj);
        result
    }

    /// Whether this thread owns the monitor of `obj`.
    pub fn holds_lock(&self, obj: ObjRef) -> bool {
        self.state
            .monitors
            .get(&obj)
            .is_some_and(|m| m.owner == Some(self.tid))
    }
}

#[cfg(test)]
mod tests {
    use super::Monitor;
    use crate::thread::ThreadId;
    use crate::{MemorySource, Value, Vm, VmConfig};

    /// Which monitors a brief body may skip: a free one and one this
    /// thread owns, never one another thread owns or that threads wait
    /// for or wait to enter.
    #[test]
    fn only_a_free_monitor_or_this_threads_own_is_skipped() {
        let vm = Vm::new(
            VmConfig::default(),
            std::sync::Arc::new(MemorySource::new()),
            Vec::new(),
        );
        let skips = vm.attach("test", |ctx| {
            let obj = ctx.construct("java/lang/Object", "()V", &[]).unwrap();
            let other = Some(ThreadId(u32::MAX));
            let mut skips = vec![ctx.may_skip_monitor(obj)];
            ctx.monitor_enter(obj).unwrap();
            skips.push(ctx.may_skip_monitor(obj));
            ctx.monitor_exit(obj).unwrap();
            let held = [
                Monitor {
                    owner: other,
                    count: 1,
                    ..Monitor::default()
                },
                Monitor {
                    waiters: vec![ThreadId(u32::MAX)],
                    ..Monitor::default()
                },
                Monitor {
                    entering: 1,
                    ..Monitor::default()
                },
            ];
            for m in held {
                ctx.state.monitors.insert(obj, m);
                skips.push(ctx.may_skip_monitor(obj));
            }
            ctx.state.monitors.remove(&obj);
            skips
        });
        assert_eq!(skips, [true, true, false, false, false]);
    }

    /// A brief native on a free monitor leaves no monitor behind, and one
    /// inside this thread's own synchronized block leaves its count as it
    /// was.
    #[test]
    fn a_brief_native_leaves_the_monitor_as_it_found_it() {
        let vm = Vm::new(
            VmConfig::default(),
            std::sync::Arc::new(MemorySource::new()),
            Vec::new(),
        );
        let seen = vm.attach("test", |ctx| {
            let v = ctx.construct("java/util/Vector", "()V", &[]).unwrap();
            let add = "(Ljava/lang/Object;)V";
            ctx.call_virtual(v, "addElement", add, &[v.into()]).unwrap();
            let free = ctx.state.monitors.contains_key(&v);
            ctx.monitor_enter(v).unwrap();
            ctx.call_virtual(v, "addElement", add, &[Value::NULL])
                .unwrap();
            let size = ctx.call_virtual(v, "size", "()I", &[]).unwrap();
            let count = ctx.state.monitors.get(&v).map(|m| m.count);
            ctx.monitor_exit(v).unwrap();
            (free, size, count, ctx.state.monitors.contains_key(&v))
        });
        assert_eq!(seen, (false, Value::Int(2), Some(1), false));
    }
}
