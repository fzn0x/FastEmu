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
//! - [`EXITED`]: the method goes on in the interpreter at
//!   [`JitEnv::exit_pc`], with [`JitEnv::exit_depth`] slots of stack, all
//!   written back.
//! - [`THROWN`]: a helper threw. The fault waits on the thread, in
//!   [`crate::thread::ThreadStack::pending`], with the frame written back
//!   at the instruction that threw.
//! - [`PANICKED`]: a helper panicked; the payload is in the record, and
//!   the panic goes on unwinding once compiled code has returned, so no
//!   unwinding ever crosses it.

use std::any::Any;
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use super::code::Chunk;
use crate::class::{MethodBody, MethodId};
use crate::ctx::{Ctx, Throw};
use crate::heap::{KIND_BITS, NO_CLASS};
use crate::interp::{Fault, Insn, exec};
use crate::thread::YIELD_INTERVAL;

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
    /// Where the interpreter goes on after [`EXITED`]: an instruction
    /// index.
    exit_pc: u32,
    /// The slots of operand stack written back for [`EXITED`].
    exit_depth: u32,
    /// How many views the heap's table has.
    views_len: u32,
    /// The address of the heap's table of views, 16 bytes a slot of the
    /// slab. Helpers refresh it, since the table grows with the slab.
    views: usize,
    /// The address of the class table's static values, and how many
    /// there are. They grow as classes load, which a helper can do.
    statics: usize,
    statics_len: u32,
    /// The `Ctx` of the thread, for the helpers.
    ctx: usize,
    panic: Option<Box<dyn Any + Send>>,
}

/// Where compiled code finds the fields of [`JitEnv`].
pub(crate) const ENV_SLOTS: i32 = offset_of!(JitEnv, slots) as i32;
pub(crate) const ENV_BUDGET: i32 = offset_of!(JitEnv, budget) as i32;
pub(crate) const ENV_EXIT_PC: i32 = offset_of!(JitEnv, exit_pc) as i32;
pub(crate) const ENV_EXIT_DEPTH: i32 = offset_of!(JitEnv, exit_depth) as i32;
pub(crate) const ENV_VIEWS: i32 = offset_of!(JitEnv, views) as i32;
pub(crate) const ENV_VIEWS_LEN: i32 = offset_of!(JitEnv, views_len) as i32;
pub(crate) const ENV_STATICS: i32 = offset_of!(JitEnv, statics) as i32;
pub(crate) const ENV_STATICS_LEN: i32 = offset_of!(JitEnv, statics_len) as i32;

impl JitEnv {
    /// Reads again the addresses that can change while Java runs: the
    /// thread's slots, the heap's views and the static values.
    fn refresh(&mut self, ctx: &mut Ctx<'_>) {
        self.slots = ctx.thread.slots.as_mut_ptr().expose_provenance();
        let (views, views_len) = ctx.state.heap.views_table();
        self.views = views;
        self.views_len = views_len;
        let statics = &mut ctx.state.classes.statics;
        self.statics = statics.as_mut_ptr().expose_provenance();
        // Classes count 512 bytes each against the class limit and a
        // static value 16, so the values never reach 2^32.
        self.statics_len = u32::try_from(statics.len()).unwrap_or(u32::MAX);
    }
}

/// A compiled method: its code and what running it needs.
pub(crate) struct Compiled {
    chunk: Chunk<'static>,
    /// The loop headers it can be entered at, as instruction indices,
    /// increasing. Entry `k + 1` is `headers[k]`.
    headers: Box<[u32]>,
    /// The method's locals, where its operand stack starts.
    max_locals: u32,
    /// The slots from the frame's first that the code may touch.
    slots: u32,
    /// One cell for each virtual and interface call of the method, which
    /// the code reads at its address: the receiver's view `meta` plus 1
    /// in the high half, and the method the call took for it in the low
    /// half; 0 before the first call. The memory is a box of its own, so
    /// its address holds while the code lives.
    sites: Box<[AtomicU64]>,
}

impl Compiled {
    pub(crate) fn new(
        chunk: Chunk<'static>,
        headers: Vec<u32>,
        max_locals: u16,
        max_stack: u16,
        sites: Box<[AtomicU64]>,
    ) -> Self {
        Self {
            chunk,
            headers: headers.into_boxed_slice(),
            max_locals: u32::from(max_locals),
            slots: u32::from(max_locals) + u32::from(max_stack),
            sites,
        }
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
    let bp = t.frames.last().expect("compiled code runs in a frame").bp;
    // `push_frame` reserved the frame's locals and stack. Compiled code
    // reaches no slot past them.
    assert!(
        bp as usize + code.slots as usize <= t.slots.len(),
        "a compiled frame has its slots"
    );
    let budget = t.budget;
    let mut env = JitEnv {
        slots: 0,
        budget,
        exit_pc: 0,
        exit_depth: 0,
        views_len: 0,
        views: 0,
        statics: 0,
        statics_len: 0,
        ctx: 0,
        panic: None,
    };
    env.refresh(ctx);
    env.ctx = ptr::from_mut(ctx).expose_provenance();
    let start = ptr::with_exposed_provenance::<u8>(code.chunk.entry());
    // SAFETY: the chunk holds the function Cranelift made for the method
    // of this frame with this signature, in the host's default calling
    // convention, which is C's, and it is executable while `code` lives.
    // It reads and writes `env` and the frame's `code.slots` slots from
    // `bp`, which the thread's buffer holds (checked above), and calls
    // only the helpers of this module. Nothing else touches the buffer or
    // `ctx` until it returns: the helpers reach `ctx` through `env.ctx`,
    // derived from the only reference to it, which waits meanwhile.
    let function = unsafe {
        std::mem::transmute::<*const u8, extern "C" fn(*mut JitEnv, u32, u32) -> u32>(start)
    };
    let status = function(&raw mut env, bp, entry);
    ctx.thread.budget = env.budget;
    match status {
        RETURNED => Ok(Outcome::Returned),
        EXITED => {
            let frame = ctx.thread.frames.last_mut().expect("the frame is on top");
            frame.pc = env.exit_pc;
            frame.sp = bp + code.max_locals + env.exit_depth;
            Ok(Outcome::Exited)
        }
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
    (env, ctx)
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
/// written back first.
fn finish(
    env: &mut JitEnv,
    ctx: &mut Ctx<'_>,
    outcome: Result<Result<(), Fault>, Box<dyn Any + Send>>,
) -> u32 {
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
/// method an `invokespecial` selected once, or a final or private one.
/// It runs as the interpreter's call does once it has selected the
/// method, so the stack is as for `step`. Returns 0 to go on, or
/// [`THROWN`] or [`PANICKED`].
pub(crate) extern "C" fn call(env: *mut JitEnv, pc: u32, top: u32, method: u32) -> u32 {
    // SAFETY: only compiled code calls this, with the record `run` passed
    // it.
    let (env, ctx) = unsafe { context(env) };
    let budget = env.budget;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        ctx.thread.budget = budget;
        call_in(ctx, pc, top, MethodId::from_raw(method))
    }));
    finish(env, ctx, outcome)
}

/// Calls through virtual or interface call site `site` of the frame on
/// top, at instruction `pc`, when the receiver is not the one the site
/// last called on: picks the method as the interpreter does, remembers it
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
    // a class never changes, so the site keeps it for that class. A class
    // whose id the view does not hold is not kept.
    if let (Some(compiled), Some(receiver)) = (
        m.jit.compiled(),
        ctx.thread.slots[sp - target.arg_slots as usize].obj(),
    ) {
        let meta = ctx.state.heap.view_meta(receiver);
        if meta >> KIND_BITS != NO_CLASS {
            let cell = (u64::from(meta + 1) << 32) | u64::from(target.id.to_raw());
            compiled.sites[site].store(cell, Ordering::Relaxed);
        }
    }
    let called = exec::call(ctx, fi, target, &mut sp).and_then(|pushed| {
        if !pushed {
            exec::after_native(ctx, fi, sp)?;
        }
        Ok(pushed)
    });
    after_call(ctx, fi, called)
}

fn call_in(ctx: &mut Ctx<'_>, pc: u32, top: u32, method: MethodId) -> Result<(), Fault> {
    let shared = ctx.shared;
    let (fi, mut sp) = write_back(ctx, pc, top);
    count_call(ctx)?;
    let m = shared.methods.method(method);
    // The receiver, which the interpreter's selection checks.
    if !m.is_static() && ctx.thread.slots[sp - m.arg_slots as usize].obj().is_none() {
        return Err(Fault::NullPointer);
    }
    // A native runs straight away, as the interpreter's call runs it.
    if let (MethodBody::Native(f), Some(new_bp)) = (&m.body, sp.checked_sub(m.arg_slots as usize)) {
        exec::run_native(ctx, m, f, new_bp, &mut sp)?;
        exec::after_native(ctx, fi, sp)?;
        return Ok(());
    }
    let called = exec::call(ctx, fi, m, &mut sp).and_then(|pushed| {
        if !pushed {
            exec::after_native(ctx, fi, sp)?;
        }
        Ok(pushed)
    });
    after_call(ctx, fi, called)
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
