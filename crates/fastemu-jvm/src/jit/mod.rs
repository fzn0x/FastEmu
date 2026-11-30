//! The compiler of hot methods: Cranelift turns a method that runs often
//! into machine code that runs in the interpreter's own frame.
//!
//! The settings, the counters that tell when a method is hot and the
//! entry points the interpreter calls are here in every build. Cranelift
//! and the executable memory come with the `jit` feature, which is on by
//! default. Without it, or where the system refuses executable memory,
//! the interpreter runs everything.
//!
//! A method is hot after [`JitConfig::call_threshold`] calls, or once the
//! safepoint budget ran out [`JitConfig::loop_threshold`] times while its
//! frame ran, which samples its loops: each time is 4096 backward
//! branches or calls. The counts take no locked instruction, since every
//! Java thread holds the VM lock. A hot method that passes the type check
//! has its IR built at once, on the thread that found it hot, with the
//! lock held, since that reads the machine. Cranelift then makes its
//! machine code on the process's compile thread (`worker`) while the game
//! goes on, or on the same thread, which waits, in [`JitMode::Eager`] and
//! with `FASTEMU_JIT_STRICT=1`. The code runs from the method's next call
//! once it is installed, and the interpreter enters a loop of it when the
//! budget runs out on the loop's backward branch.

use std::sync::OnceLock;
#[cfg(feature = "jit")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

#[cfg(feature = "jit")]
use cranelift_codegen::isa::OwnedTargetIsa;

use crate::class::Method;
use crate::ctx::{Ctx, JResult};
use crate::interp::Fault;
use crate::interp::exec::Called;
use crate::value::Value;
#[cfg(feature = "jit")]
use crate::vm::VmShared;

// Mapping memory and running code in it takes foreign functions and raw
// pointers. The compiler's `unsafe` code is in these modules alone, and
// each block says why it is sound. The interpreter, the heap and the
// class table have none.
#[cfg(feature = "jit")]
#[allow(unsafe_code)]
pub(crate) mod code;
#[cfg(feature = "jit")]
#[allow(unsafe_code)]
mod enter;
#[cfg(test)]
#[allow(unsafe_code)]
mod layout;

#[cfg(feature = "jit")]
mod isa;
#[cfg(feature = "jit")]
mod lower;
#[cfg(all(test, feature = "jit"))]
mod tests_compiled;
#[cfg(feature = "jit")]
mod worker;

#[cfg(feature = "jit")]
use enter::Outcome;

/// A compiled method's code. A build without the compiler has none.
#[cfg(feature = "jit")]
pub(crate) use enter::Compiled;
#[cfg(not(feature = "jit"))]
pub(crate) enum Compiled {}

#[cfg(not(feature = "jit"))]
impl Compiled {
    pub(crate) fn loop_entry(&self, _insn: u32) -> Option<u32> {
        match *self {}
    }
}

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
    /// The instructions a hot method may have and compile; a longer one
    /// stays interpreted. With no limit, Stick Fight's main loop and its
    /// largest drawing method, 3278 and 4219 instructions, compiled too
    /// and raised the game's peak memory 12 percent over v0.2.0's,
    /// against 5 with this one.
    pub max_insns: usize,
    /// The instructions above which a method compiles with Cranelift's
    /// single-pass register allocator and no optimization: about twice as
    /// fast to compile, on the game's thread, into code 2.6 to 2.8 times
    /// larger that runs loops 2 to 4 times slower. A game's longest
    /// methods, its main loop and its drawing, spend their time in the
    /// library, not in their own loops.
    pub fast_above: usize,
    /// Whether a hot method's machine code is made on the process's compile
    /// thread while the game goes on, as a player runs it: the game's
    /// thread only checks the method and builds its IR, a tenth of the
    /// work. When false, the thread that found the method hot makes the
    /// code and waits for it, as [`JitMode::Eager`] and
    /// `FASTEMU_JIT_STRICT=1` always do, so a test sees the code at once.
    pub background: bool,
}

impl Default for JitConfig {
    fn default() -> Self {
        Self {
            mode: JitMode::default(),
            call_threshold: 10_000,
            loop_threshold: 2,
            max_insns: 2000,
            fast_above: 500,
            background: true,
        }
    }
}

/// Whether a method that passed the type check and then did not compile
/// panics, from `FASTEMU_JIT_STRICT=1`, read once per process. Tests set it
/// with `FASTEMU_JIT=eager`, so that every method they run is compiled
/// code.
#[cfg(feature = "jit")]
fn strict() -> bool {
    static STRICT: OnceLock<bool> = OnceLock::new();
    *STRICT.get_or_init(|| std::env::var("FASTEMU_JIT_STRICT").is_ok_and(|v| v.trim() == "1"))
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
    /// Hot methods compiled to machine code.
    pub compiled: u64,
    /// Hot methods that stay interpreted: the type check refused them, or
    /// they hold what the compiler does not take, or the machine's code
    /// is at its limit.
    pub refused: u64,
    /// Hot methods Cranelift failed to compile, which is a bug.
    pub failed: u64,
    /// Times compiled code left a method for the interpreter, before an
    /// instruction it does not run.
    pub exits: u64,
    /// Times the interpreter went on in the compiled code of a loop it was
    /// running.
    pub loops_entered: u64,
    /// Call sites of compiled code that call their target's compiled code
    /// directly: each whose target had code when the caller compiled, and
    /// each time a site's cell took a target that has code since.
    pub direct_calls: u64,
    /// Calls of compiled code that run their target in place: each copy
    /// of a method that compiled code holds inlined at a call site.
    pub inlined: u64,
    /// Hot methods whose machine code the compile thread has yet to make
    /// and install.
    pub compiles_waiting: u64,
    /// Bytes of compiled code the machine holds, in whole pages.
    pub code_bytes: u64,
    /// Time spent compiling, in microseconds: on the game's threads and on
    /// the compile thread.
    pub compile_micros: u64,
}

/// The counts a new method starts with: what is left before it is hot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    calls: u32,
    loops: u32,
}

/// What the compiler keeps for one method.
pub(crate) struct JitSlot {
    /// Calls left before the method is hot; 0 once it is, or when calls
    /// do not count.
    calls: AtomicU32,
    /// Runs of the safepoint budget left before it is hot, likewise.
    loops: AtomicU32,
    /// [`COLD`] or [`HOT`].
    state: AtomicU8,
    /// Its compiled code, once it has some.
    code: OnceLock<Box<Compiled>>,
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
            code: OnceLock::new(),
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

    /// Makes the method cold again, with `counts` left as a new method
    /// has them. The caller holds the VM lock, as for the counts.
    #[cfg(feature = "jit")]
    fn cool(&self, counts: Counts) {
        self.calls.store(counts.calls, Ordering::Relaxed);
        self.loops.store(counts.loops, Ordering::Relaxed);
        self.state.store(COLD, Ordering::Relaxed);
    }

    /// The method's compiled code, if it has some.
    #[inline]
    pub(crate) fn compiled(&self) -> Option<&Compiled> {
        self.code.get().map(|code| &**code)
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

/// Cranelift for this machine, the memory its code goes to, and how much
/// the machine may hold.
#[cfg(feature = "jit")]
struct Compiler {
    isa: &'static cranelift_codegen::isa::OwnedTargetIsa,
    /// The settings for methods over `fast_above` instructions.
    fast_isa: &'static cranelift_codegen::isa::OwnedTargetIsa,
    arena: &'static code::Arena,
    max_code_bytes: usize,
    max_insns: usize,
    fast_above: usize,
    /// Whether the compile thread makes the machine code; see
    /// [`JitConfig::background`].
    background: bool,
    /// Whether the machine said it holds as much code as it may, or that a
    /// method failed to compile, each logged once.
    said_full: AtomicBool,
    said_failed: AtomicBool,
}

/// A machine's compiler: its mode and what it has done.
pub(crate) struct Machine {
    mode: JitMode,
    counts: Counts,
    /// None in [`JitMode::Off`].
    #[cfg(feature = "jit")]
    compiler: Option<Compiler>,
    code_bytes: AtomicUsize,
    hot_by_calls: AtomicU64,
    hot_by_loops: AtomicU64,
    compiled: AtomicU64,
    refused: AtomicU64,
    failed: AtomicU64,
    exits: AtomicU64,
    loops_entered: AtomicU64,
    direct_calls: AtomicU64,
    inlined: AtomicU64,
    /// Jobs of the machine queued for the compile thread or compiling
    /// there.
    waiting: AtomicU64,
    compile_nanos: AtomicU64,
}

impl Machine {
    /// The compiler of a new machine set up with `config`, which may hold
    /// `max_code_bytes` of code, and why it is off when the system refused
    /// it. The first machine of the process that compiles maps the memory
    /// for code and runs its self-test.
    pub(crate) fn new(config: &JitConfig, max_code_bytes: usize) -> (Machine, Option<String>) {
        #[cfg(feature = "jit")]
        let (mode, compiler, refused) = match start(config, max_code_bytes) {
            Ok(compiler) => (config.mode, compiler, None),
            Err(why) => (JitMode::Off, None, Some(why)),
        };
        #[cfg(not(feature = "jit"))]
        let (mode, refused) = {
            let _ = max_code_bytes;
            (JitMode::Off, None)
        };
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
            #[cfg(feature = "jit")]
            compiler,
            code_bytes: AtomicUsize::new(0),
            hot_by_calls: AtomicU64::new(0),
            hot_by_loops: AtomicU64::new(0),
            compiled: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            exits: AtomicU64::new(0),
            loops_entered: AtomicU64::new(0),
            direct_calls: AtomicU64::new(0),
            inlined: AtomicU64::new(0),
            waiting: AtomicU64::new(0),
            compile_nanos: AtomicU64::new(0),
        };
        (machine, refused)
    }

    /// The counts each method of the machine starts with.
    pub(crate) fn counts(&self) -> Counts {
        self.counts
    }

    /// Whether the machine compiles methods: its mode is not
    /// [`JitMode::Off`], from the configuration or because the system
    /// refused compiling.
    #[cfg_attr(not(feature = "jit"), allow(dead_code))]
    pub(crate) fn compiles(&self) -> bool {
        self.mode != JitMode::Off
    }

    /// Marks `slot`'s method hot, the first time only. Neither count goes
    /// on once it is.
    fn mark_hot(&self, slot: &JitSlot, heat: Heat) -> bool {
        if slot.state.swap(HOT, Ordering::Relaxed) != COLD {
            return false;
        }
        slot.calls.store(0, Ordering::Relaxed);
        slot.loops.store(0, Ordering::Relaxed);
        let stat = match heat {
            Heat::Calls => &self.hot_by_calls,
            Heat::Loops => &self.hot_by_loops,
        };
        stat.fetch_add(1, Ordering::Relaxed);
        true
    }

    pub(crate) fn stats(&self) -> JitStats {
        // Read first: what the compile thread counted for a job before it
        // let the job go is seen with it.
        let compiles_waiting = self.waiting.load(Ordering::Acquire);
        let get = |n: &AtomicU64| n.load(Ordering::Relaxed);
        JitStats {
            mode: self.mode,
            hot_by_calls: get(&self.hot_by_calls),
            hot_by_loops: get(&self.hot_by_loops),
            compiled: get(&self.compiled),
            refused: get(&self.refused),
            failed: get(&self.failed),
            exits: get(&self.exits),
            loops_entered: get(&self.loops_entered),
            direct_calls: get(&self.direct_calls),
            inlined: get(&self.inlined),
            compiles_waiting,
            code_bytes: self.code_bytes.load(Ordering::Relaxed) as u64,
            compile_micros: get(&self.compile_nanos) / 1000,
        }
    }

    #[cfg(feature = "jit")]
    fn count_exit(&self) {
        self.exits.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(feature = "jit")]
    fn count_direct(&self, sites: u64) {
        self.direct_calls.fetch_add(sites, Ordering::Relaxed);
    }

    /// Counts the time since `start` as compiling.
    #[cfg(feature = "jit")]
    fn spent(&self, start: std::time::Instant) {
        let nanos = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.compile_nanos.fetch_add(nanos, Ordering::Relaxed);
    }
}

/// A machine freed with jobs in the compile thread's queue takes them out,
/// which frees their IR and methods at once.
#[cfg(feature = "jit")]
impl Drop for Machine {
    fn drop(&mut self) {
        if self.compiler.as_ref().is_some_and(|c| c.background) {
            worker::forget_freed();
        }
    }
}

/// Cranelift and the memory for a machine asked for `mode`, or why there
/// are none when the system refused them.
#[cfg(feature = "jit")]
fn start(config: &JitConfig, max_code_bytes: usize) -> Result<Option<Compiler>, String> {
    if config.mode == JitMode::Off {
        return Ok(None);
    }
    let arena = code::arena()?;
    let isa = isa::shared()?;
    let fast_isa = isa::shared_fast()?;
    Ok(Some(Compiler {
        isa,
        fast_isa,
        arena,
        max_code_bytes,
        max_insns: config.max_insns,
        fast_above: config.fast_above,
        background: config.background && config.mode == JitMode::On && !strict(),
        said_full: AtomicBool::new(false),
        said_failed: AtomicBool::new(false),
    }))
}

/// Notes that `m` became hot, on the thread of `ctx`, and compiles it.
pub(crate) fn hot(ctx: &Ctx<'_>, m: &Method, heat: Heat) {
    if ctx.shared.jit.mark_hot(&m.jit, heat) {
        #[cfg(feature = "jit")]
        compile(ctx, m);
    }
}

/// Compiles `m`, which just became hot. The thread holds the VM lock, so
/// what the code takes from the machine, the resolved entries of the pool
/// and the classes initialized, stays as it is read. It builds the IR
/// here; Cranelift makes the machine code on the compile thread, which
/// installs it, or here when the machine waits for its code.
#[cfg(feature = "jit")]
fn compile(ctx: &Ctx<'_>, m: &Method) {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let shared = ctx.shared;
    let jit = &shared.jit;
    let Some(compiler) = &jit.compiler else {
        return;
    };
    let start = std::time::Instant::now();
    let built = catch_unwind(AssertUnwindSafe(|| build(compiler, m, ctx)));
    jit.spent(start);
    let (mut built, isa) = match built {
        Ok(Ok(built)) => built,
        Ok(Err(unfit)) => return finish(shared, m, Ok(Err(unfit))),
        Err(panic) => return finish(shared, m, Err(panic)),
    };
    if compiler.background {
        let job = Box::new(worker::Job {
            built,
            isa,
            method: std::sync::Arc::clone(shared.methods.get(m.id)),
            machine: shared.this.clone(),
        });
        jit.waiting.fetch_add(1, Ordering::Relaxed);
        let refused = match worker::submit(job) {
            Ok(()) => return,
            Err(refused) => refused,
        };
        jit.waiting.fetch_sub(1, Ordering::Release);
        match refused {
            // It becomes hot again later, as HotSpot leaves a method
            // interpreted while its compile queue is full.
            worker::Refused::Full(job) => {
                drop(job);
                m.jit.cool(jit.counts);
                return;
            }
            worker::Refused::NoThread(job) => built = job.built,
        }
    }
    let start = std::time::Instant::now();
    let lowered = catch_unwind(AssertUnwindSafe(|| built.codegen(&**isa)));
    jit.spent(start);
    finish(shared, m, lowered);
}

/// Checks `m` and builds its IR, with the settings it compiles with.
#[cfg(feature = "jit")]
fn build(
    compiler: &Compiler,
    m: &Method,
    ctx: &Ctx<'_>,
) -> Result<(lower::Built, &'static OwnedTargetIsa), lower::Unfit> {
    use crate::class::MethodBody;
    use crate::typecheck::{Signature, check_kinds};

    let MethodBody::Bytecode(bytecode) = &m.body else {
        return Err(lower::Unfit::Refused);
    };
    let Some(Ok(code)) = m.code() else {
        return Err(lower::Unfit::Refused);
    };
    if code.insns.len() > compiler.max_insns {
        return Err(lower::Unfit::Refused);
    }
    let sig = Signature {
        name: &m.name,
        descriptor: &m.desc,
        is_static: m.is_static(),
    };
    let kinds = check_kinds(&sig, &bytecode.attr, code, &bytecode.pool.cp)
        .map_err(|_| lower::Unfit::Refused)?;
    let machine = lower::Machine {
        method: m.id,
        pool: &bytecode.pool,
        state: &ctx.state,
        methods: &ctx.shared.methods,
    };
    let isa = if code.insns.len() > compiler.fast_above {
        compiler.fast_isa
    } else {
        compiler.isa
    };
    let built = lower::build(&**isa, code, &kinds, &machine)?;
    Ok((built, isa))
}

/// Installs the code of `m`, which Cranelift made as `lowered`, or counts
/// why it has none: on the thread that compiled it, the game's or the
/// compile thread. The machine's limit of code is checked here, once.
#[cfg(feature = "jit")]
fn finish(
    shared: &VmShared,
    m: &Method,
    lowered: std::thread::Result<Result<lower::Lowered, lower::Unfit>>,
) {
    let jit = &shared.jit;
    let Some(compiler) = &jit.compiler else {
        return;
    };
    let lowered = match lowered {
        Ok(Ok(lowered)) => lowered,
        Ok(Err(lower::Unfit::Refused)) => {
            jit.refused.fetch_add(1, Ordering::Relaxed);
            return;
        }
        Ok(Err(lower::Unfit::Failed(why))) => {
            jit.failed.fetch_add(1, Ordering::Relaxed);
            let what = format!("{} did not compile: {why}", m.describe().replace('/', "."));
            assert!(!strict(), "FASTEMU_JIT_STRICT: {what}");
            if !compiler.said_failed.swap(true, Ordering::Relaxed) {
                shared.log(
                    fastemu_core::LogLevel::Warn,
                    format!("{what}; it stays interpreted"),
                );
            }
            return;
        }
        Err(panic) => {
            jit.failed.fetch_add(1, Ordering::Relaxed);
            if strict() {
                std::panic::resume_unwind(panic);
            }
            return;
        }
    };
    // A machine installs on one thread at a time: the compile thread, or
    // the game's under the VM lock when it waits for its code.
    let pages = compiler.arena.pages(lowered.code.len());
    let max = compiler.max_code_bytes;
    if jit.code_bytes.load(Ordering::Relaxed) + pages > max {
        jit.refused.fetch_add(1, Ordering::Relaxed);
        if !compiler.said_full.swap(true, Ordering::Relaxed) {
            shared.log(
                fastemu_core::LogLevel::Warn,
                format!(
                    "the game holds {} KiB of compiled code, its limit; methods that become hot from now on stay interpreted",
                    max / 1024
                ),
            );
        }
        return;
    }
    let Ok(chunk) = compiler.arena.load(&lowered.code) else {
        jit.refused.fetch_add(1, Ordering::Relaxed);
        return;
    };
    jit.code_bytes.fetch_add(pages, Ordering::Relaxed);
    let (direct, inlined) = (lowered.direct, lowered.inlined);
    let compiled = Compiled::new(
        chunk,
        lowered.headers,
        m.id,
        lowered.frame,
        lowered.sites,
        lowered.slots,
    );
    if m.jit.code.set(Box::new(compiled)).is_ok() {
        jit.compiled.fetch_add(1, Ordering::Relaxed);
        jit.count_direct(direct);
        jit.inlined.fetch_add(inlined, Ordering::Relaxed);
    }
}

/// What `m` returned, which compiled code left in its first slots.
#[cfg(feature = "jit")]
fn result(ctx: &Ctx<'_>, m: &Method, bp: usize) -> Value {
    if m.ret == crate::descriptor::Kind::Void {
        Value::Void
    } else {
        ctx.thread.slots[bp]
    }
}

/// The stack compiled code is entered with, at the least. Compiled code
/// that calls compiled code calls it directly, or through the
/// interpreter's call path in Rust, so each level of a compiled recursion
/// takes some of the thread's own stack. With less left than this, the
/// callee runs in the interpreter's loop, which takes no more stack for
/// its own calls: a direct call checks the stack itself and goes through
/// the helpers then.
const STACK_ROOM: usize = 128 * 1024;

/// Whether this thread has the stack to enter compiled code.
pub(crate) fn has_room(ctx: &Ctx<'_>) -> bool {
    crate::thread::stack_here().saturating_sub(ctx.stack_floor) >= STACK_ROOM
}

/// Whether the thread has the slots `code` reaches from its frame's first
/// slot `bp`: those of the frames of the methods it inlines too, which
/// `push_frame` did not reserve. Takes them if it may, as `push_frame`
/// does.
#[cfg(feature = "jit")]
fn has_slots(ctx: &mut Ctx<'_>, code: &Compiled, bp: usize) -> bool {
    ctx.thread.reserve(bp + code.slots()).is_ok()
}

/// The last step of the interpreter's call of `m`, which has compiled
/// code `code`, once its frame is pushed with its arguments from
/// `new_bp`: runs the code. Answers as the call does:
/// [`Called::Returned`] when the method returned, with its result on the
/// caller's stack and `sp` past it, as a bytecode return leaves it;
/// [`Called::Pushed`] when the interpreter goes on in its frame, because
/// the code left it or the thread has not the stack or the slots to run
/// it; an error with the frame still on top.
#[cfg(feature = "jit")]
pub(crate) fn call(
    ctx: &mut Ctx<'_>,
    m: &Method,
    code: &Compiled,
    new_bp: usize,
    sp: &mut usize,
) -> Result<Called, Fault> {
    if !has_room(ctx) || !has_slots(ctx, code, new_bp) {
        return Ok(Called::Pushed);
    }
    match enter::run(ctx, code, 0) {
        Ok(Outcome::Returned) => {
            // The result is where a return puts it: at the callee's first
            // slot, which is the caller's top.
            let frame = ctx.thread.frames.pop().expect("the compiled frame");
            if let Some(obj) = frame.sync {
                let _ = ctx.monitor_exit(obj);
            }
            *sp = new_bp + m.ret.slots();
            // As after a bytecode return, nothing more runs: a collection
            // the method's last allocation asked for runs at the next
            // allocation or safepoint, where the interpreter runs it.
            Ok(Called::Returned)
        }
        Ok(Outcome::Exited) => {
            ctx.shared.jit.count_exit();
            Ok(Called::Pushed)
        }
        // The callee's frame is still on top, and took its arguments off
        // the caller's stack as a pushed frame does: a handler of the
        // callee may take the fault, and its return then puts the result
        // where the arguments were.
        Err(fault) => {
            *sp = new_bp;
            Err(fault)
        }
    }
}

#[cfg(not(feature = "jit"))]
pub(crate) fn call(
    _ctx: &mut Ctx<'_>,
    _m: &Method,
    code: &Compiled,
    _new_bp: usize,
    _sp: &mut usize,
) -> Result<Called, Fault> {
    match *code {}
}

/// [`Ctx::invoke`]'s run of `m`, which has compiled code `code`, once its
/// frame is pushed above `base` frames: runs the code, and the
/// interpreter after it if the code leaves the method or throws, so a
/// handler of the method runs.
#[cfg(feature = "jit")]
pub(crate) fn invoke(
    ctx: &mut Ctx<'_>,
    m: &Method,
    code: &Compiled,
    base: usize,
) -> JResult<Value> {
    let bp = ctx.thread.frames[base].bp as usize;
    if !has_room(ctx) || !has_slots(ctx, code, bp) {
        return crate::interp::resume(ctx, base);
    }
    match enter::run(ctx, code, 0) {
        Ok(Outcome::Returned) => {
            let frame = ctx.thread.frames.pop().expect("the compiled frame");
            let v = result(ctx, m, frame.bp as usize);
            if let Some(obj) = frame.sync {
                let _ = ctx.monitor_exit(obj);
            }
            Ok(v)
        }
        Ok(Outcome::Exited) => {
            ctx.shared.jit.count_exit();
            crate::interp::resume(ctx, base)
        }
        Err(fault) => {
            ctx.thread.pending = Some(Box::new(fault));
            crate::interp::resume(ctx, base)
        }
    }
}

#[cfg(not(feature = "jit"))]
pub(crate) fn invoke(
    _ctx: &mut Ctx<'_>,
    _m: &Method,
    code: &Compiled,
    _base: usize,
) -> JResult<Value> {
    match *code {}
}

/// How a loop entered from the interpreter ended. A build without the
/// compiler enters none.
#[cfg_attr(not(feature = "jit"), allow(dead_code))]
pub(crate) enum Resumed {
    /// The method returned this.
    Returned(Value),
    /// The method goes on in the interpreter, at the frame's `pc`.
    Exited,
}

/// Goes on in the compiled code of the frame on top of the thread's
/// stack, at the loop its `pc` is the header of, which
/// [`Compiled::loop_entry`] has. The frame is written back. A thread that
/// cannot have the slots of the frames the code inlines goes on in the
/// interpreter.
#[cfg(feature = "jit")]
pub(crate) fn resume_loop(ctx: &mut Ctx<'_>) -> Result<Resumed, Fault> {
    let shared: &VmShared = ctx.shared;
    let frame = ctx.thread.frames.last().expect("a frame runs");
    let (bp, pc) = (frame.bp as usize, frame.pc);
    let m = shared.methods.method(frame.method);
    let code = m.jit.compiled().expect("the method is compiled");
    let entry = code
        .loop_entry(pc)
        .expect("the frame is at a loop's header");
    if !has_slots(ctx, code, bp) {
        return Ok(Resumed::Exited);
    }
    shared.jit.loops_entered.fetch_add(1, Ordering::Relaxed);
    match enter::run(ctx, code, entry)? {
        Outcome::Returned => Ok(Resumed::Returned(result(ctx, m, bp))),
        Outcome::Exited => {
            shared.jit.count_exit();
            Ok(Resumed::Exited)
        }
    }
}

#[cfg(not(feature = "jit"))]
pub(crate) fn resume_loop(_ctx: &mut Ctx<'_>) -> Result<Resumed, Fault> {
    unreachable!("a build without the compiler has no compiled loops")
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
    fn hot_takes_10000_calls_or_2_loop_runs_and_a_game_gets_8_mib_of_code() {
        let config = JitConfig::default();
        assert_eq!((config.call_threshold, config.loop_threshold), (10_000, 2));
        // Up to 2000 instructions compile, over 500 with the single-pass
        // allocator.
        assert_eq!((config.max_insns, config.fast_above), (2000, 500));
        assert_eq!(crate::VmLimits::default().max_code_bytes, 8 << 20);
        assert_eq!(std::mem::size_of::<JitSlot>(), 32);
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
        let (machine, refused) = Machine::new(&config, 8 << 20);
        assert_eq!(refused, None);
        assert_eq!(machine.counts(), Counts::default());
        let slot = JitSlot::new(Counts { calls: 1, loops: 1 });
        assert!(slot.count_call());
        assert!(machine.mark_hot(&slot, Heat::Calls));
        assert!(!machine.mark_hot(&slot, Heat::Loops));
        assert!(!slot.count_loop(), "its loops count no more");
        let stats = machine.stats();
        assert_eq!((stats.hot_by_calls, stats.hot_by_loops), (1, 0));
    }
}
