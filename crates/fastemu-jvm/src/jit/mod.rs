//! The compiler of hot methods: Cranelift turns a method that runs often
//! into machine code that runs in the interpreter's own frame.
//!
//! The settings and the counters that tell when a method is hot are here
//! in every build. Cranelift and the executable memory come with the
//! `jit` feature, which is on by default. Without it, or where the system
//! refuses executable memory, the interpreter runs everything.
//!
//! A method is hot after [`JitConfig::call_threshold`] calls, or once the
//! safepoint budget ran out [`JitConfig::loop_threshold`] times while its
//! frame ran, which samples its loops: each time is 4096 backward
//! branches or calls. The counts take no locked instruction, since every
//! Java thread holds the VM lock. Nothing compiles yet: a hot method is
//! counted in [`JitStats`].

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

// Mapping memory and running code in it takes foreign functions and raw
// pointers. The compiler's `unsafe` code is in these two modules alone,
// and each block says why it is sound. The interpreter, the heap and the
// class table have none.
#[cfg(feature = "jit")]
#[allow(unsafe_code)]
pub(crate) mod code;
#[cfg(test)]
#[allow(unsafe_code)]
mod layout;

#[cfg(feature = "jit")]
mod isa;

/// When a virtual machine compiles methods to machine code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JitMode {
    /// Never: the interpreter runs everything.
    Off,
    /// Methods that run often, as [`JitConfig`]'s thresholds say.
    On,
    /// Every method at its first call, so that tests run compiled code.
    Eager,
}

impl JitMode {
    /// The mode a value of `FASTEMU_JIT` names.
    fn named(value: Option<&str>) -> JitMode {
        match value.map(str::trim) {
            Some(v) if v == "0" || v.eq_ignore_ascii_case("off") => JitMode::Off,
            Some(v) if v.eq_ignore_ascii_case("eager") => JitMode::Eager,
            _ => JitMode::On,
        }
    }
}

impl Default for JitMode {
    /// The mode the `FASTEMU_JIT` environment variable names, read once
    /// per process: `0` or `off` turns compiling off, `eager` compiles
    /// every method at its first call, and anything else, or no variable
    /// at all, is [`JitMode::On`]. Hosts and tests that build their
    /// [`crate::VmConfig`] from its default all follow it.
    fn default() -> Self {
        static MODE: OnceLock<JitMode> = OnceLock::new();
        *MODE.get_or_init(|| JitMode::named(std::env::var("FASTEMU_JIT").ok().as_deref()))
    }
}

/// How a virtual machine compiles methods to machine code; see
/// [`crate::VmConfig::jit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JitConfig {
    /// Whether methods compile, and when.
    pub mode: JitMode,
    /// Calls that make a method hot. 0 means calls never do.
    pub call_threshold: u32,
    /// Times the safepoint budget runs out while a method's frame runs,
    /// each after 4096 backward branches or calls, that make the method
    /// hot. 0 means its loops never do.
    pub loop_threshold: u32,
}

impl Default for JitConfig {
    fn default() -> Self {
        Self {
            mode: JitMode::default(),
            call_threshold: 1000,
            loop_threshold: 2,
        }
    }
}

/// What a machine's compiler has done so far; see
/// [`crate::Vm::jit_stats`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JitStats {
    /// The mode the machine runs in: its configured one, or
    /// [`JitMode::Off`] when the build has no compiler or the system
    /// refused executable memory.
    pub mode: JitMode,
    /// Methods that became hot by their calls.
    pub hot_by_calls: u64,
    /// Methods that became hot by their loops.
    pub hot_by_loops: u64,
}

/// The counts a new method starts with: what is left before it is hot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    calls: u32,
    loops: u32,
}

/// What the compiler keeps for one method: 12 bytes.
pub(crate) struct JitSlot {
    /// Calls left before the method is hot; 0 once it is, or when calls
    /// do not count.
    calls: AtomicU32,
    /// Runs of the safepoint budget left before it is hot, likewise.
    loops: AtomicU32,
    /// [`COLD`] or [`HOT`].
    state: AtomicU8,
}

/// A method that has not become hot.
const COLD: u8 = 0;
/// A method that became hot.
const HOT: u8 = 1;

/// What made a method hot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Heat {
    Calls,
    Loops,
}

impl JitSlot {
    pub(crate) fn new(counts: Counts) -> Self {
        Self {
            calls: AtomicU32::new(counts.calls),
            loops: AtomicU32::new(counts.loops),
            state: AtomicU8::new(COLD),
        }
    }

    /// Counts a call. True for the call that makes the method hot. Once
    /// it is, or when calls do not count, this is one load and a compare.
    #[inline]
    pub(crate) fn count_call(&self) -> bool {
        count_down(&self.calls)
    }

    /// Counts a run of the safepoint budget in the method's frame. True
    /// for the one that makes the method hot.
    #[inline]
    pub(crate) fn count_loop(&self) -> bool {
        count_down(&self.loops)
    }
}

/// Takes one off `left` unless it is 0, and says whether it reached 0.
/// Only threads that hold the VM lock count, so relaxed loads and stores
/// count exactly.
#[inline]
fn count_down(left: &AtomicU32) -> bool {
    let n = left.load(Ordering::Relaxed);
    if n == 0 {
        return false;
    }
    left.store(n - 1, Ordering::Relaxed);
    n == 1
}

/// A machine's compiler: its mode and what it has done.
pub(crate) struct Machine {
    mode: JitMode,
    counts: Counts,
    hot_by_calls: AtomicU64,
    hot_by_loops: AtomicU64,
}

impl Machine {
    /// The compiler of a new machine set up with `config`, and why it is
    /// off when the system refused it. The first machine of the process
    /// that compiles maps the memory for code and runs its self-test.
    pub(crate) fn new(config: &JitConfig) -> (Machine, Option<String>) {
        let (mode, refused) = usable(config.mode);
        let counts = match mode {
            JitMode::Off => Counts::default(),
            JitMode::On => Counts {
                calls: config.call_threshold,
                loops: config.loop_threshold,
            },
            JitMode::Eager => Counts {
                calls: 1,
                loops: config.loop_threshold,
            },
        };
        let machine = Machine {
            mode,
            counts,
            hot_by_calls: AtomicU64::new(0),
            hot_by_loops: AtomicU64::new(0),
        };
        (machine, refused)
    }

    /// The counts each method of the machine starts with.
    pub(crate) fn counts(&self) -> Counts {
        self.counts
    }

    /// Notes that `slot`'s method became hot. Nothing compiles yet.
    pub(crate) fn became_hot(&self, slot: &JitSlot, heat: Heat) {
        if slot.state.swap(HOT, Ordering::Relaxed) != COLD {
            return;
        }
        // Neither count goes on once the method is hot.
        slot.calls.store(0, Ordering::Relaxed);
        slot.loops.store(0, Ordering::Relaxed);
        let stat = match heat {
            Heat::Calls => &self.hot_by_calls,
            Heat::Loops => &self.hot_by_loops,
        };
        stat.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn stats(&self) -> JitStats {
        JitStats {
            mode: self.mode,
            hot_by_calls: self.hot_by_calls.load(Ordering::Relaxed),
            hot_by_loops: self.hot_by_loops.load(Ordering::Relaxed),
        }
    }
}

/// The mode a machine asked for `mode` can run in, and why it cannot
/// compile when the system refused it.
#[cfg(feature = "jit")]
fn usable(mode: JitMode) -> (JitMode, Option<String>) {
    if mode == JitMode::Off {
        return (JitMode::Off, None);
    }
    match code::arena() {
        Ok(_) => (mode, None),
        Err(why) => (JitMode::Off, Some(why)),
    }
}

/// A build without the compiler runs everything interpreted.
#[cfg(not(feature = "jit"))]
fn usable(_mode: JitMode) -> (JitMode, Option<String>) {
    (JitMode::Off, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fastemu_jit_names_the_mode() {
        for (value, mode) in [
            (None, JitMode::On),
            (Some("0"), JitMode::Off),
            (Some("off"), JitMode::Off),
            (Some(" OFF "), JitMode::Off),
            (Some("eager"), JitMode::Eager),
            (Some("1"), JitMode::On),
            (Some("on"), JitMode::On),
            (Some(""), JitMode::On),
        ] {
            assert_eq!(JitMode::named(value), mode, "{value:?}");
        }
    }

    #[test]
    fn hot_takes_1000_calls_or_2_loop_runs_and_a_game_gets_8_mib_of_code() {
        let config = JitConfig::default();
        assert_eq!((config.call_threshold, config.loop_threshold), (1000, 2));
        assert_eq!(crate::VmLimits::default().max_code_bytes, 8 << 20);
        assert_eq!(std::mem::size_of::<JitSlot>(), 12);
    }

    #[test]
    fn a_count_reaches_zero_once() {
        let slot = JitSlot::new(Counts { calls: 3, loops: 0 });
        assert_eq!(
            [slot.count_call(), slot.count_call(), slot.count_call()],
            [false, false, true]
        );
        assert!(!slot.count_call(), "a count stays at 0");
        assert!(!slot.count_loop(), "loops do not count at 0");
    }

    #[test]
    fn a_method_becomes_hot_once() {
        let config = JitConfig {
            mode: JitMode::Off,
            ..JitConfig::default()
        };
        let (machine, refused) = Machine::new(&config);
        assert_eq!(refused, None);
        assert_eq!(machine.counts(), Counts::default());
        let slot = JitSlot::new(Counts { calls: 1, loops: 1 });
        assert!(slot.count_call());
        machine.became_hot(&slot, Heat::Calls);
        machine.became_hot(&slot, Heat::Loops);
        assert!(!slot.count_loop(), "its loops count no more");
        let stats = machine.stats();
        assert_eq!((stats.hot_by_calls, stats.hot_by_loops), (1, 0));
    }
}
