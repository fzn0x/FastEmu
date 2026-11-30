//! Running compiled code: the record it shares with the virtual machine,
//! the call into it and the functions it calls back.
//!
//! A compiled method is one function, `extern "C" fn(env, bp, entry) ->
//! status`, that runs in the frame on top of the thread's stack: `bp` is
//! the frame's first slot, `entry` 0 for the start of the method or k for
//! its k-th loop. It reads and writes the frame's slots through
//! [`JitEnv::slots`], and nothing of the virtual machine besides; when it
//! needs the machine, it calls a helper below with the record. The status
//! says how it ended:
//!
//! - [`RETURNED`]: the method returned, with its result in its first slots,
//!   as the interpreter's return leaves it.
//! - [`EXITED`]: the method goes on in the interpreter. The code wrote its
//!   frame back, its stack in the slots and the instruction to go on at,
//!   and a frame for each method it had inlined there, so the interpreter
//!   goes on in the innermost.
//! - [`THROWN`]: a helper threw. The fault waits on the thread, in
//!   [`crate::thread::ThreadStack::pending`], with the frame written back
//!   at the instruction that threw.
//! - [`PANICKED`]: a helper panicked; the payload is in the record, and
//!   the panic goes on unwinding once compiled code has returned, so no
//!   unwinding ever crosses it.
//!
//! Compiled code calls a compiled method directly, without a helper, when
//! it can: it pushes the callee's [`Frame`] itself, in the spare capacity
//! of the thread's vector of frames, and calls the callee's function with
//! the same record. The record counts the frames compiled code sees
//! ([`JitEnv::frames_len`]), and Rust gives the vector that length before
//! it looks at it, in [`context`] and in [`run`]. So a helper, a
//! collection, a trace or a panic sees exactly the frames compiled code
//! pushed, as if the interpreter had pushed them.

use std::any::Any;
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::ptr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::code::Chunk;
use crate::class::{Method, MethodBody, MethodId, RtPool};
use crate::ctx::{Ctx, Throw};
use crate::heap::{KIND_BITS, NO_CLASS};
use crate::interp::{Fault, Insn, exec};
use crate::thread::{Frame, YIELD_INTERVAL};

/// The method returned.
pub(crate) const RETURNED: u32 = 0;
/// The method goes on in the interpreter.
pub(crate) const EXITED: u32 = 1;
/// A helper threw.
pub(crate) const THROWN: u32 = 2;
/// A helper panicked.
pub(crate) const PANICKED: u32 = 3;

/// The record compiled code reads and writes at fixed offsets. Its first
/// fields are the ones compiled code touches; the rest are for the
/// helpers.
#[repr(C)]
pub(crate) struct JitEnv {
    /// The address of the thread's slot 0. Helpers refresh it, and
    /// compiled code reads it again after each.
    slots: usize,
    /// The thread's safepoint budget, as [`crate::thread::ThreadStack`]
    /// keeps it.
    budget: u32,
    /// How many views the heap's table has.
    views_len: u32,
    /// The address of the heap's table of views, 16 bytes a slot of the
    /// slab. Helpers refresh it, since the table grows with the slab.
    views: usize,
    /// The address of the class table's static values, and how many
    /// there are. They grow as classes load, which a helper can do.
    statics: usize,
    statics_len: u32,
    /// The address of the thread's frame 0, and the frames compiled code
    /// sees: the vector's, and those its direct calls pushed past them.
    /// Helpers refresh both, since the vector grows.
    frames: usize,
    frames_len: usize,
    /// The frames the vector holds without growing, and the most a thread
    /// may have. A direct call needs one below both.
    frames_cap: usize,
    max_frames: usize,
    /// The thread's slots; a direct call needs its callee's frame below.
    slots_len: usize,
    /// The address on the host thread's stack below which a call goes
    /// through the helpers, which run the callee in the interpreter: the
    /// rule of [`super::has_room`].
    stack_limit: usize,
    /// The address of the heap's flag that asks for a collection, a byte
    /// that only a thread holding the VM lock changes.
    gc_flag: usize,
    /// The `Ctx` of the thread, for the helpers.
    ctx: usize,
    panic: Option<Box<dyn Any + Send>>,
}

/// Where compiled code finds the fields of [`JitEnv`].
pub(crate) const ENV_SLOTS: i32 = offset_of!(JitEnv, slots) as i32;
pub(crate) const ENV_BUDGET: i32 = offset_of!(JitEnv, budget) as i32;
pub(crate) const ENV_VIEWS: i32 = offset_of!(JitEnv, views) as i32;
pub(crate) const ENV_VIEWS_LEN: i32 = offset_of!(JitEnv, views_len) as i32;
pub(crate) const ENV_STATICS: i32 = offset_of!(JitEnv, statics) as i32;
pub(crate) const ENV_STATICS_LEN: i32 = offset_of!(JitEnv, statics_len) as i32;
pub(crate) const ENV_FRAMES: i32 = offset_of!(JitEnv, frames) as i32;
pub(crate) const ENV_FRAMES_LEN: i32 = offset_of!(JitEnv, frames_len) as i32;
pub(crate) const ENV_FRAMES_CAP: i32 = offset_of!(JitEnv, frames_cap) as i32;
pub(crate) const ENV_MAX_FRAMES: i32 = offset_of!(JitEnv, max_frames) as i32;
pub(crate) const ENV_SLOTS_LEN: i32 = offset_of!(JitEnv, slots_len) as i32;
pub(crate) const ENV_STACK_LIMIT: i32 = offset_of!(JitEnv, stack_limit) as i32;
pub(crate) const ENV_GC_FLAG: i32 = offset_of!(JitEnv, gc_flag) as i32;

/// Where compiled code writes the fields of a [`Frame`], and its size.
pub(crate) const FRAME_BYTES: i64 = size_of::<Frame>() as i64;
pub(crate) const FRAME_METHOD: i32 = offset_of!(Frame, method) as i32;
pub(crate) const FRAME_PC: i32 = offset_of!(Frame, pc) as i32;
pub(crate) const FRAME_BP: i32 = offset_of!(Frame, bp) as i32;
pub(crate) const FRAME_SP: i32 = offset_of!(Frame, sp) as i32;
/// `sync`, then `native`, which compiled code clears with a word of 0
/// each, the second over the padding: `None` and `false` are zeros.
pub(crate) const FRAME_SYNC: i32 = offset_of!(Frame, sync) as i32;
pub(crate) const FRAME_NATIVE: i32 = offset_of!(Frame, native) as i32;

// A frame compiled code pushes has no destructor to run when the vector's
// length drops past it, and its last two words are `sync`, `native` and
// padding.
const _: () = assert!(!std::mem::needs_drop::<Frame>());
const _: () = assert!(FRAME_NATIVE == FRAME_SYNC + 4);
const _: () = assert!(FRAME_NATIVE as i64 + 4 == FRAME_BYTES);

impl JitEnv {
    /// Reads again the addresses that can change while Java runs: the
    /// thread's slots and frames, the heap's views and the static values.
    fn refresh(&mut self, ctx: &mut Ctx<'_>) {
        let t = &mut *ctx.thread;
        self.slots = t.slots.as_mut_ptr().expose_provenance();
        self.slots_len = t.slots.len();
        self.frames = t.frames.as_mut_ptr().expose_provenance();
        self.frames_len = t.frames.len();
        self.frames_cap = t.frames.capacity();
        let (views, views_len) = ctx.state.heap.views_table();
        self.views = views;
        self.views_len = views_len;
        self.gc_flag = ctx.state.heap.gc_flag();
        let statics = &mut ctx.state.classes.statics;
        self.statics = statics.as_mut_ptr().expose_provenance();
        // Classes count 512 bytes each against the class limit and a
        // static value 16, so the values never reach 2^32.
        self.statics_len = u32::try_from(statics.len()).unwrap_or(u32::MAX);
    }
}

/// What compiled code reads to call a compiled method directly: the
/// method's code, its id and the shape of its frame. It never changes, and
/// it lives at a fixed address, in the method's boxed [`Compiled`], for as
/// long as the machine.
#[repr(C)]
pub(crate) struct CallRecord {
    /// The address of the method's function.
    entry: usize,
    method: u32,
    /// The method's locals, where its operand stack starts.
    max_locals: u32,
    /// The slots from the frame's first that its call reserves: as
    /// `push_frame` does, the locals, the operand stack and 2, or more, to
    /// the end of the deepest frame of a method its code inlines.
    frame_slots: u32,
}

pub(crate) const RECORD_ENTRY: i32 = offset_of!(CallRecord, entry) as i32;
pub(crate) const RECORD_METHOD: i32 = offset_of!(CallRecord, method) as i32;
pub(crate) const RECORD_MAX_LOCALS: i32 = offset_of!(CallRecord, max_locals) as i32;
pub(crate) const RECORD_FRAME_SLOTS: i32 = offset_of!(CallRecord, frame_slots) as i32;

impl CallRecord {
    /// The record's values, for a call compiled code makes to a constant
    /// target: the entry, the method, its locals and its frame's slots.
    pub(crate) fn values(&self) -> (usize, u32, u32, u32) {
        (self.entry, self.method, self.max_locals, self.frame_slots)
    }
}

/// The record of `m` if compiled code may call it directly: it has
/// compiled code, which only bytecode has, and it is not synchronized, so
/// the call takes no monitor.
pub(crate) fn direct_record(m: &Method) -> Option<&CallRecord> {
    if m.is_synchronized() {
        return None;
    }
    m.jit.compiled().map(|code| &code.record)
}

/// A call site's cell, which the code reads at its address. A call of a
/// known target has one; a virtual or interface call two, for two classes
/// of receivers.
#[repr(C)]
pub(crate) struct Cell {
    /// At a virtual or interface call: the receiver's view `meta` plus 1 in
    /// the high half, and the method the call took for it in the low half;
    /// 0 before the first call. Unused at a call of a known target.
    key: AtomicU64,
    /// The address of the method's [`CallRecord`] once compiled code may
    /// call it directly, else 0.
    record: AtomicUsize,
}

impl Cell {
    pub(crate) fn new() -> Self {
        Self {
            key: AtomicU64::new(0),
            record: AtomicUsize::new(0),
        }
    }
}

pub(crate) const CELL_BYTES: usize = size_of::<Cell>();
pub(crate) const CELL_KEY: i32 = offset_of!(Cell, key) as i32;
pub(crate) const CELL_RECORD: i32 = offset_of!(Cell, record) as i32;
/// The cell a helper gets for a call that has none to fill.
pub(crate) const NO_CELL: u32 = u32::MAX;

/// A compiled method: its code and what running it needs.
pub(crate) struct Compiled {
    chunk: Chunk<'static>,
    /// The loop headers it can be entered at, as instruction indices,
    /// increasing. Entry `k + 1` is `headers[k]`.
    headers: Box<[u32]>,
    record: CallRecord,
    /// The cells of the method's call sites, whose addresses the code
    /// holds. The memory is a box of its own, so the addresses hold while
    /// the code lives.
    sites: Box<[Cell]>,
}

impl Compiled {
    /// The code in `chunk` of `method`, whose frame has `max_locals` and
    /// `max_stack`, and whose inlined frames end `slots` slots from its
    /// first.
    pub(crate) fn new(
        chunk: Chunk<'static>,
        headers: Vec<u32>,
        method: MethodId,
        (max_locals, max_stack): (u16, u16),
        sites: Box<[Cell]>,
        slots: u32,
    ) -> Self {
        let own = u32::from(max_locals) + u32::from(max_stack) + 2;
        let record = CallRecord {
            entry: chunk.entry(),
            method: method.to_raw(),
            max_locals: u32::from(max_locals),
            frame_slots: own.max(slots),
        };
        Self {
            chunk,
            headers: headers.into_boxed_slice(),
            record,
            sites,
        }
    }

    /// The slots from its frame's first that the code reaches: its own
    /// frame's, or to the end of the deepest frame of a method it inlines.
    /// Every entry from the interpreter reserves them first.
    pub(crate) fn slots(&self) -> usize {
        self.record.frame_slots as usize
    }

    /// The entry of the loop that starts at instruction `insn`, if the
    /// code has one.
    pub(crate) fn loop_entry(&self, insn: u32) -> Option<u32> {
        self.headers.binary_search(&insn).ok().map(|k| k as u32 + 1)
    }
}

/// How compiled code ended, when it did not throw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The method returned; its result is in the first slots of its
    /// frame, which is still on the thread's stack.
    Returned,
    /// The frame's `pc` and `sp` are written back, and the interpreter
    /// goes on there.
    Exited,
}

/// Runs `code`, the compiled code of the method of the frame on top of
/// the thread's stack, from entry `entry`: 0 for its start, or the
/// [`Compiled::loop_entry`] of the instruction the frame is at. A fault
/// comes back with the frame on top, written back at the instruction that
/// raised it.
pub(crate) fn run(ctx: &mut Ctx<'_>, code: &Compiled, entry: u32) -> Result<Outcome, Fault> {
    debug_assert!(entry as usize <= code.headers.len(), "an entry of the code");
    let t = &mut *ctx.thread;
    let depth = t.frames.len();
    let frame = t.frames.last().expect("compiled code runs in a frame");
    debug_assert_eq!(
        frame.method.to_raw(),
        code.record.method,
        "the code's frame"
    );
    let bp = frame.bp;
    // `push_frame` reserved the frame's locals and stack. Compiled code
    // reaches no slot past them.
    assert!(
        bp as usize + code.record.frame_slots as usize <= t.slots.len(),
        "a compiled frame has its slots"
    );
    let budget = t.budget;
    let mut env = JitEnv {
        slots: 0,
        budget,
        views_len: 0,
        views: 0,
        statics: 0,
        statics_len: 0,
        frames: 0,
        frames_len: 0,
        frames_cap: 0,
        max_frames: ctx.shared.config.max_frames,
        slots_len: 0,
        stack_limit: ctx.stack_floor.saturating_add(super::STACK_ROOM),
        gc_flag: 0,
        ctx: 0,
        panic: None,
    };
    env.refresh(ctx);
    env.ctx = ptr::from_mut(ctx).expose_provenance();
    let start = ptr::with_exposed_provenance::<u8>(code.chunk.entry());
    // SAFETY: the chunk holds the function Cranelift made for the method
    // of this frame with this signature, in the host's default calling
    // convention, which is C's, and it is executable while `code` lives.
    // It reads and writes `env` and the frame's `frame_slots` slots from
    // `bp`, which the thread's buffer holds (checked above), and calls
    // only the helpers of this module and compiled methods with the same
    // record. A direct call writes its callee's frame below
    // `env.frames_cap` of the thread's vector of frames and its slots
    // below `env.slots_len`, which compiled code checks first. Nothing
    // else touches the buffers or `ctx` until it returns: the helpers
    // reach `ctx` through `env.ctx`, derived from the only reference to
    // it, which waits meanwhile.
    let function = unsafe {
        std::mem::transmute::<*const u8, extern "C" fn(*mut JitEnv, u32, u32) -> u32>(start)
    };
    // The code, or a method it calls directly, may be new to this thread:
    // another thread may have loaded it.
    super::code::sync_instructions();
    let status = function(&raw mut env, bp, entry);
    mirror(ctx, &env);
    ctx.thread.budget = env.budget;
    // Every direct call the code made has returned into it, or ended in
    // its caller's helper, which runs the callee to its end. An exit or a
    // throw inside a method it inlined leaves that method's frames above.
    debug_assert!(
        match status {
            RETURNED => ctx.thread.frames.len() == depth,
            PANICKED => true,
            _ => ctx.thread.frames.len() >= depth,
        },
        "compiled code ends in its own frame"
    );
    match status {
        RETURNED => Ok(Outcome::Returned),
        // The code wrote the frames back itself.
        EXITED => Ok(Outcome::Exited),
        THROWN => Err(ctx
            .thread
            .pending
            .take()
            .map_or(Fault::Throw(Throw::Stop), |fault| *fault)),
        _ => match env.panic.take() {
            Some(payload) => resume_unwind(payload),
            None => panic!("compiled code ended with status {status}"),
        },
    }
}

/// The record and the context behind `env`, which compiled code passes
/// to a helper.
///
/// # Safety
///
/// `env` must be the record [`run`] passed to the compiled code that
/// calls the helper.
unsafe fn context<'a>(env: *mut JitEnv) -> (&'a mut JitEnv, &'a mut Ctx<'a>) {
    // SAFETY: the caller passes the record `run` made on its stack, which
    // lives until the compiled code returns, and nothing else refers to
    // it while the helper runs.
    let env = unsafe { &mut *env };
    let ctx = ptr::with_exposed_provenance_mut::<Ctx<'a>>(env.ctx);
    // SAFETY: `run` exposed the address of its `&mut Ctx`, which it does
    // not use until the compiled code returns, so this is the only
    // reference to it for as long as the helper runs.
    let ctx = unsafe { &mut *ctx };
    mirror(ctx, env);
    (env, ctx)
}

/// Gives the thread's vector of frames the length compiled code left in
/// `env`: longer by the frames its direct calls pushed past the vector's
/// length, or shorter when callees it pushed have returned since Rust
/// last looked. Rust runs this before it looks at the frames, at a helper
/// and when the code returns to [`run`].
fn mirror(ctx: &mut Ctx<'_>, env: &JitEnv) {
    let frames = &mut ctx.thread.frames;
    debug_assert_eq!(frames.as_ptr().addr(), env.frames, "the record's frames");
    assert!(
        env.frames_len <= frames.capacity(),
        "compiled code pushes frames within the vector"
    );
    // SAFETY: every frame from the vector's length to `env.frames_len` was
    // written whole by compiled code, which pushes a frame below
    // `frames_cap`, read from this vector's capacity since the vector last
    // changed (every helper refreshes the record), writes all of its
    // fields and only then counts it in `frames_len`. A frame is plain
    // data with no destructor (asserted with the offsets above), so a
    // length below the old one leaves nothing to drop, and the bytes
    // compiled code writes are a valid `Frame`: ids and indices, `None`
    // as 0 for `sync`, `false` as 0 for `native`.
    unsafe { frames.set_len(env.frames_len) };
}

/// Compiled code's safepoint, when its budget runs out on a backward
/// branch: the frame is at instruction `pc` with `top` slots from its
/// first, every one written back. It stops, pauses or collects as the
/// interpreter's safepoint does. Returns 0 to go on, or [`THROWN`] or
/// [`PANICKED`].
pub(crate) extern "C" fn safepoint(env: *mut JitEnv, pc: u32, top: u32) -> u32 {
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let t = &mut *ctx.thread;
        t.budget = env.budget;
        let frame = t.frames.last_mut().expect("compiled code runs in a frame");
        frame.pc = pc;
        frame.sp = frame.bp + top;
        #[cfg(test)]
        assert!(
            tests::PANIC_IN.load(std::sync::atomic::Ordering::Relaxed) != ctx.shared.id,
            "a helper of compiled code panicked, as the test asked"
        );
        ctx.safepoint().map_err(Fault::Throw)
    }));
    finish(env, ctx, outcome)
}

/// What a helper answers compiled code once it has run: 0 to go on, or
/// [`THROWN`] with the fault waiting on the thread, or [`PANICKED`] with
/// the payload in the record. Other threads may run in a helper and load
/// classes, so the addresses compiled code reads and its budget are
/// written back first. A helper may also have filled a call site's cell
/// with code new to this thread, or taken the VM lock after another
/// thread did, so the thread synchronizes its instructions before compiled
/// code calls through it.
fn finish(
    env: &mut JitEnv,
    ctx: &mut Ctx<'_>,
    outcome: Result<Result<(), Fault>, Box<dyn Any + Send>>,
) -> u32 {
    super::code::sync_instructions();
    env.refresh(ctx);
    env.budget = ctx.thread.budget;
    match outcome {
        Ok(Ok(())) => 0,
        Ok(Err(fault)) => {
            ctx.thread.pending = Some(Box::new(fault));
            THROWN
        }
        Err(payload) => {
            env.panic = Some(payload);
            PANICKED
        }
    }
}

/// Runs instruction `pc` of the frame on top as the interpreter does, for
/// an instruction compiled code leaves to the interpreter's own paths.
/// The frame's operand stack is written back and ends `top` slots from
/// its first, and the results go back to the slots. When the instruction
/// pushes a frame, as a call of a method without compiled code does, the
/// interpreter runs that frame until it returns. Returns 0 to go on, or
/// [`THROWN`] or [`PANICKED`].
pub(crate) extern "C" fn step(env: *mut JitEnv, pc: u32, top: u32) -> u32 {
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let budget = env.budget;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        ctx.thread.budget = budget;
        step_in(ctx, pc, top)
    }));
    finish(env, ctx, outcome)
}

fn step_in(ctx: &mut Ctx<'_>, pc: u32, top: u32) -> Result<(), Fault> {
    let shared = ctx.shared;
    let (fi, mut sp) = write_back(ctx, pc, top);
    let m = shared.methods.method(ctx.thread.frames[fi].method);
    let (Some(Ok(code)), Some(pool)) = (m.code(), m.pool()) else {
        unreachable!("compiled code runs in a frame of decoded bytecode")
    };
    let insn = code.insns[pc as usize].plain();
    let call = matches!(
        insn,
        Insn::InvokeVirtual(_)
            | Insn::InvokeSpecial(_)
            | Insn::InvokeStatic(_)
            | Insn::InvokeInterface(_)
    );
    if call {
        count_call(ctx)?;
    }
    let called = exec::step(ctx, fi, pool, insn, &mut sp);
    after_call(ctx, fi, called)
}

/// Runs call instruction `pc` of the frame on top on the interpreter's
/// path, as [`step`] does, for a static or special call whose target
/// compiled code did not know when it compiled. Then call site cell
/// `cell` of the frame's code takes the target's record, once the call's
/// entry is resolved and its class initialized, if compiled code may call
/// the target directly. Returns 0 to go on, or [`THROWN`] or
/// [`PANICKED`].
pub(crate) extern "C" fn call_step(env: *mut JitEnv, pc: u32, top: u32, cell: u32) -> u32 {
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let budget = env.budget;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        ctx.thread.budget = budget;
        call_step_in(ctx, pc, top, cell)
    }));
    finish(env, ctx, outcome)
}

fn call_step_in(ctx: &mut Ctx<'_>, pc: u32, top: u32, cell: u32) -> Result<(), Fault> {
    let shared = ctx.shared;
    let (fi, mut sp) = write_back(ctx, pc, top);
    count_call(ctx)?;
    let m = shared.methods.method(ctx.thread.frames[fi].method);
    let (Some(Ok(code)), Some(pool)) = (m.code(), m.pool()) else {
        unreachable!("compiled code runs in a frame of decoded bytecode")
    };
    let insn = code.insns[pc as usize].plain();
    let cell = m
        .jit
        .compiled()
        .and_then(|compiled| compiled.sites.get(cell as usize));
    // Before the call, for a target known already, so that a recursion's
    // next level calls it directly; and after it, which resolves the entry
    // and initializes the class.
    keep_known(ctx, cell, pool, insn);
    let called = exec::step(ctx, fi, pool, insn, &mut sp);
    keep_known(ctx, cell, pool, insn);
    after_call(ctx, fi, called)
}

/// Lets `cell` call the target of call `insn` directly, if the target is
/// known now: see [`keep`].
fn keep_known(ctx: &Ctx<'_>, cell: Option<&Cell>, pool: &RtPool, insn: Insn) {
    let Some(cell) = cell else {
        return;
    };
    let methods = &ctx.shared.methods;
    if let Some(target) = super::lower::known_target(pool, &ctx.state, methods, insn) {
        keep(ctx, cell, 0, methods.method(target));
    }
}

/// Writes the frame on top back at instruction `pc` with `top` slots,
/// as the interpreter has it while it runs the instruction: a trace names
/// `pc`, and a collection sees the whole stack. Returns the frame's index
/// and where its stack ends.
fn write_back(ctx: &mut Ctx<'_>, pc: u32, top: u32) -> (usize, usize) {
    let fi = ctx.thread.frames.len() - 1;
    let frame = &mut ctx.thread.frames[fi];
    frame.pc = pc + 1;
    frame.sp = frame.bp + top;
    (fi, frame.sp as usize)
}

/// Counts a call in the budget, as the interpreter's invoke does.
fn count_call(ctx: &mut Ctx<'_>) -> Result<(), Fault> {
    let t = &mut *ctx.thread;
    t.budget -= 1;
    if t.budget == 0 {
        t.budget = YIELD_INTERVAL;
        exec::safepoint(ctx)?;
    }
    Ok(())
}

/// What follows a call from compiled frame `fi`, which `called` says
/// whether it pushed a frame for: the interpreter runs a pushed callee
/// until it returns into this frame, and puts its result where the
/// return leaves it.
fn after_call(ctx: &mut Ctx<'_>, fi: usize, called: Result<bool, Fault>) -> Result<(), Fault> {
    let pushed = match called {
        Ok(pushed) => pushed,
        // A compiled callee threw, and its frame is still on top: its
        // handlers come first, as in the interpreter.
        Err(fault) if ctx.thread.frames.len() > fi + 1 => {
            ctx.thread.pending = Some(Box::new(fault));
            true
        }
        Err(fault) => return Err(fault),
    };
    if pushed {
        let shared = ctx.shared;
        let callee = shared.methods.method(ctx.thread.frames[fi + 1].method);
        let v = crate::interp::resume(ctx, fi + 1).map_err(Fault::Throw)?;
        exec::give_result(&mut ctx.thread, callee.ret, v);
    }
    Ok(())
}

/// Calls `method`, which instruction `pc` of the frame on top calls
/// without a choice: a static method of a class that is initialized, the
/// method an `invokespecial` selected once, or a final or private one; or
/// the method a virtual or interface site keeps for the receiver's class.
/// It runs as the interpreter's call does once it has selected the
/// method, so the stack is as for `step`. Then call site cell `cell` of
/// the frame's code, or none for [`NO_CELL`], takes the method's record
/// if compiled code may call it directly. Returns 0 to go on, or
/// [`THROWN`] or [`PANICKED`].
pub(crate) extern "C" fn call(env: *mut JitEnv, pc: u32, top: u32, method: u32, cell: u32) -> u32 {
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let budget = env.budget;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        ctx.thread.budget = budget;
        call_in(ctx, pc, top, MethodId::from_raw(method), cell)
    }));
    finish(env, ctx, outcome)
}

/// Calls through virtual or interface call site `site` of the frame on
/// top, at instruction `pc`, when neither of its two cells holds the
/// receiver's class: picks the method as the interpreter does, keeps it
/// for the receiver's class, and calls it as [`call`] does. Returns 0 to
/// go on, or [`THROWN`] or [`PANICKED`].
pub(crate) extern "C" fn call_site(env: *mut JitEnv, pc: u32, top: u32, site: u32) -> u32 {
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let budget = env.budget;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        ctx.thread.budget = budget;
        site_in(ctx, pc, top, site as usize)
    }));
    finish(env, ctx, outcome)
}

fn site_in(ctx: &mut Ctx<'_>, pc: u32, top: u32, site: usize) -> Result<(), Fault> {
    let shared = ctx.shared;
    let (fi, mut sp) = write_back(ctx, pc, top);
    count_call(ctx)?;
    let m = shared.methods.method(ctx.thread.frames[fi].method);
    let (Some(Ok(code)), Some(pool)) = (m.code(), m.pool()) else {
        unreachable!("compiled code runs in a frame of decoded bytecode")
    };
    let insn = code.insns[pc as usize].plain();
    let target = exec::select(ctx, pool, insn, sp)?;
    // The method a call picks depends on the receiver's class alone, and
    // a class never changes, so the site keeps it for that class: in its
    // first cell while that is empty, else in its second. A class whose
    // id the view does not hold is not kept.
    let mut kept = None;
    if let (Some(compiled), Some(receiver)) = (
        m.jit.compiled(),
        ctx.thread.slots[sp - target.arg_slots as usize].obj(),
    ) {
        let meta = ctx.state.heap.view_meta(receiver);
        if meta >> KIND_BITS != NO_CLASS
            && let Some(cells) = compiled.sites.get(site..site + 2)
        {
            let key = (u64::from(meta + 1) << 32) | u64::from(target.id.to_raw());
            let cell = if cells[0].key.load(Ordering::Relaxed) == 0 {
                &cells[0]
            } else {
                &cells[1]
            };
            cell.record.store(0, Ordering::Relaxed);
            cell.key.store(key, Ordering::Relaxed);
            keep(ctx, cell, key, target);
            kept = Some((cell, key));
        }
    }
    let called = exec::call(ctx, fi, target, &mut sp).and_then(|c| exec::checked(ctx, fi, c, sp));
    if let Some((cell, key)) = kept {
        keep(ctx, cell, key, target);
    }
    after_call(ctx, fi, called)
}

fn call_in(ctx: &mut Ctx<'_>, pc: u32, top: u32, method: MethodId, cell: u32) -> Result<(), Fault> {
    let shared = ctx.shared;
    let (fi, mut sp) = write_back(ctx, pc, top);
    count_call(ctx)?;
    let m = shared.methods.method(method);
    // The receiver, which the interpreter's selection checks.
    if !m.is_static() && ctx.thread.slots[sp - m.arg_slots as usize].obj().is_none() {
        return Err(Fault::NullPointer);
    }
    // A native runs straight away, as the interpreter's call runs it: its
    // leaf first, if it has one.
    if let (MethodBody::Native(f, leaf), Some(new_bp)) =
        (&m.body, sp.checked_sub(m.arg_slots as usize))
    {
        exec::run_native_or_leaf(ctx, m, f, *leaf, new_bp, &mut sp)?;
        exec::after_native(ctx, fi, sp)?;
        return Ok(());
    }
    // The cell, and the receiver's class it is for, read before the call,
    // which may use the site again for another class. A target with code
    // is kept at once, so that a recursion's next level calls it directly.
    let kept = shared
        .methods
        .method(ctx.thread.frames[fi].method)
        .jit
        .compiled()
        .and_then(|code| code.sites.get(cell as usize))
        .map(|c| (c, c.key.load(Ordering::Relaxed)));
    if let Some((c, key)) = kept {
        keep(ctx, c, key, m);
    }
    let called = exec::call(ctx, fi, m, &mut sp).and_then(|c| exec::checked(ctx, fi, c, sp));
    if let Some((c, key)) = kept {
        keep(ctx, c, key, m);
    }
    after_call(ctx, fi, called)
}

/// Calls `method`, a native with a leaf (see [`crate::NativeClass::leaf`])
/// that instruction `pc` of the frame on top calls without a choice, as
/// [`call`] does: its receiver, which compiled code checked, is not
/// `null`, and the stack is written back with `top` slots. The leaf runs
/// without a native frame, with its arguments read from the slots and its
/// result written where the native's goes; the native's body runs, with
/// its frame, only when the leaf does not answer. The call counts in the
/// budget, and the check after a native follows, as the interpreter has
/// them. Returns 0 to go on, or [`THROWN`] or [`PANICKED`].
pub(crate) extern "C" fn call_leaf(env: *mut JitEnv, pc: u32, top: u32, method: u32) -> u32 {
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let budget = env.budget;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        ctx.thread.budget = budget;
        leaf_in(ctx, pc, top, MethodId::from_raw(method))
    }));
    finish(env, ctx, outcome)
}

fn leaf_in(ctx: &mut Ctx<'_>, pc: u32, top: u32, method: MethodId) -> Result<(), Fault> {
    let shared = ctx.shared;
    let (fi, mut sp) = write_back(ctx, pc, top);
    count_call(ctx)?;
    let m = shared.methods.method(method);
    let (MethodBody::Native(f, Some(leaf)), Some(new_bp)) =
        (&m.body, sp.checked_sub(m.arg_slots as usize))
    else {
        unreachable!("compiled code calls a native with a leaf, its arguments on the stack")
    };
    if !exec::run_leaf(ctx, m, *leaf, new_bp, &mut sp) {
        exec::run_native(ctx, m, f, new_bp, &mut sp)?;
    }
    exec::after_native(ctx, fi, sp)?;
    Ok(())
}

/// Lets call site cell `cell` call `target` directly from its next call
/// on, when compiled code may: `target` has compiled code, which it may
/// get at the call itself, so the helpers ask before and after it, and
/// takes no monitor, and the cell still holds `key`, the receiver's class
/// the call took `target` for (0 at a call of a known target). Only the
/// helpers fill cells, and each returns to compiled code through
/// [`finish`], which synchronizes the thread's instructions with the
/// target's code before compiled code can call through the cell.
fn keep(ctx: &Ctx<'_>, cell: &Cell, key: u64, target: &Method) {
    if cell.key.load(Ordering::Relaxed) != key {
        return;
    }
    let Some(record) = direct_record(target) else {
        return;
    };
    let record = ptr::from_ref(record).expose_provenance();
    if cell.record.swap(record, Ordering::Relaxed) != record {
        ctx.shared.jit.count_direct(1);
    }
}

/// What follows a direct call from compiled code that did not return:
/// the callee, the frame above the caller's `frames`, left its code for
/// the interpreter ([`EXITED`]) or threw ([`THROWN`]), with its frame
/// written back and, above it, the frames of the methods it had inlined
/// there, and its caller's frame is written back at the call. As
/// [`after_call`] does for a callee a helper called, the interpreter runs
/// the frames above the caller from where they left, or throws the fault
/// from the top one, so the callee's handlers come first, until the callee
/// returns into the caller, with its result where the return leaves it. A
/// [`PANICKED`] goes on up. Returns 0 to go on, or [`THROWN`] or
/// [`PANICKED`].
pub(crate) extern "C" fn finish_call(env: *mut JitEnv, status: u32, frames: u32) -> u32 {
    if status == PANICKED {
        return PANICKED;
    }
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let budget = env.budget;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        ctx.thread.budget = budget;
        let shared = ctx.shared;
        let t = &mut *ctx.thread;
        let fi = frames as usize - 1;
        debug_assert!(t.frames.len() > fi + 1, "the callee's frame is on top");
        if status == EXITED {
            shared.jit.count_exit();
        } else if t.pending.is_none() {
            t.pending = Some(Box::new(Fault::Throw(Throw::Stop)));
        }
        after_call(ctx, fi, Ok(true))
    }));
    finish(env, ctx, outcome)
}

/// `frem`: Java's remainder of floats is Rust's.
pub(crate) extern "C" fn frem(a: f32, b: f32) -> f32 {
    a % b
}

/// `drem`.
pub(crate) extern "C" fn drem(a: f64, b: f64) -> f64 {
    a % b
}

/// `new` of class `class`, initialized and with instances, whose object
/// the heap checks for `bytes` as [`exec::new_object`] counts them: makes
/// the object when the interpreter's `new` would make it at once, that is
/// unless the heap asked for a collection or has no room for `bytes`.
/// Returns its handle, or 0 when the interpreter would collect first:
/// compiled code then runs the `new` through [`step`], which collects and
/// throws `OutOfMemoryError` on the interpreter's path. [`PANICKED`] in
/// the high half says a panic waits in the record.
///
/// It cannot collect, throw or run Java, so compiled code writes nothing
/// back before it and keeps the views it checked: making an object frees
/// none. The table of views can grow, and its address and length go to
/// the record.
pub(crate) extern "C" fn alloc_object(env: *mut JitEnv, class: u32, bytes: u32) -> u64 {
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let made = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        tests::helper_runs(ctx.shared.id);
        let st = &mut *ctx.state;
        at_once(&st.heap, bytes as usize).then(|| st.alloc_instance(crate::class::ClassId(class)))
    }));
    allocated(env, ctx, made)
}

/// `newarray` and `anewarray` of `len` elements, as [`alloc_object`] makes
/// an object: `atype` is the type code of a `newarray`, or 0 for an
/// `anewarray` of elements of class `elem`. Returns the array's handle,
/// or 0 when the interpreter would do more than make it: for a negative
/// length, an array class not made yet, or a heap that asked for a
/// collection or has no room for the array.
pub(crate) extern "C" fn alloc_array(env: *mut JitEnv, atype: u32, elem: u32, len: i32) -> u64 {
    use crate::class::{ArrayType, ClassId};
    use crate::heap::Heap;

    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let made = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        tests::helper_runs(ctx.shared.id);
        let n = usize::try_from(len).ok()?;
        let st = &mut *ctx.state;
        // No type has code 0, which is `anewarray`'s.
        match ArrayType::from_atype(atype as u8) {
            Some(t) => {
                let bytes = Heap::array_bytes(n, t.elem_bytes());
                at_once(&st.heap, bytes).then(|| st.alloc_prim_array(t, n))
            }
            None => {
                let class = *st.classes.get(ClassId(elem)).array_type.get()?;
                let bytes = Heap::array_bytes(n, 4);
                at_once(&st.heap, bytes).then(|| st.alloc_ref_array(class, n))
            }
        }
    }));
    allocated(env, ctx, made)
}

/// Whether the interpreter makes an object of `bytes` at once, without
/// collecting first, as `exec::new_object` and the array functions
/// decide.
fn at_once(heap: &crate::heap::Heap, bytes: usize) -> bool {
    !heap.gc_requested() && !heap.would_exceed(bytes)
}

/// What an allocation helper answers compiled code: the new object's
/// handle, with the views' table written to the record; 0 to run the
/// instruction through [`step`]; or [`PANICKED`] in the high half, with
/// the payload in the record.
fn allocated(
    env: &mut JitEnv,
    ctx: &Ctx<'_>,
    made: Result<Option<crate::value::ObjRef>, Box<dyn Any + Send>>,
) -> u64 {
    match made {
        Ok(Some(obj)) => {
            #[cfg(test)]
            tests::made_in(ctx.shared.id);
            let (views, views_len) = ctx.state.heap.views_table();
            env.views = views;
            env.views_len = views_len;
            u64::from(obj.to_raw())
        }
        Ok(None) => 0,
        Err(payload) => {
            env.panic = Some(payload);
            u64::from(PANICKED) << 32
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    /// The machine, by id, whose safepoints in compiled code panic.
    pub(crate) static PANIC_IN: AtomicU64 = AtomicU64::new(0);
    /// The machine, by id, whose allocation helpers panic.
    pub(crate) static ALLOC_PANIC_IN: AtomicU64 = AtomicU64::new(0);
    /// The machine, by id, whose objects made by the allocation helpers
    /// [`MADE`] counts.
    pub(crate) static COUNT_IN: AtomicU64 = AtomicU64::new(0);
    pub(crate) static MADE: AtomicU64 = AtomicU64::new(0);

    /// An allocation helper of machine `id` runs: it panics if the test
    /// asked.
    pub(crate) fn helper_runs(id: u64) {
        assert!(
            ALLOC_PANIC_IN.load(Ordering::Relaxed) != id,
            "an allocation helper of compiled code panicked, as the test asked"
        );
    }

    /// An allocation helper of machine `id` made an object.
    pub(crate) fn made_in(id: u64) {
        if COUNT_IN.load(Ordering::Relaxed) == id {
            MADE.fetch_add(1, Ordering::Relaxed);
        }
    }
}
