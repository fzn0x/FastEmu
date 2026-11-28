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
//! - [`THROWN`]: a helper threw; the throw is in the record.
//! - [`PANICKED`]: a helper panicked; the payload is in the record, and
//!   the panic goes on unwinding once compiled code has returned, so no
//!   unwinding ever crosses it.

use std::any::Any;
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::ptr;

use super::code::Chunk;
use crate::ctx::{Ctx, Throw};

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
    /// The `Ctx` of the thread, for the helpers.
    ctx: usize,
    thrown: Option<Throw>,
    panic: Option<Box<dyn Any + Send>>,
}

/// Where compiled code finds the fields of [`JitEnv`].
pub(crate) const ENV_SLOTS: i32 = offset_of!(JitEnv, slots) as i32;
pub(crate) const ENV_BUDGET: i32 = offset_of!(JitEnv, budget) as i32;
pub(crate) const ENV_EXIT_PC: i32 = offset_of!(JitEnv, exit_pc) as i32;
pub(crate) const ENV_EXIT_DEPTH: i32 = offset_of!(JitEnv, exit_depth) as i32;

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
}

impl Compiled {
    pub(crate) fn new(
        chunk: Chunk<'static>,
        headers: Vec<u32>,
        max_locals: u16,
        max_stack: u16,
    ) -> Self {
        Self {
            chunk,
            headers: headers.into_boxed_slice(),
            max_locals: u32::from(max_locals),
            slots: u32::from(max_locals) + u32::from(max_stack),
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
/// [`Compiled::loop_entry`] of the instruction the frame is at.
pub(crate) fn run(ctx: &mut Ctx<'_>, code: &Compiled, entry: u32) -> Result<Outcome, Throw> {
    debug_assert!(entry as usize <= code.headers.len(), "an entry of the code");
    let t = &mut *ctx.thread;
    let bp = t.frames.last().expect("compiled code runs in a frame").bp;
    // `push_frame` reserved the frame's locals and stack. Compiled code
    // reaches no slot past them.
    assert!(
        bp as usize + code.slots as usize <= t.slots.len(),
        "a compiled frame has its slots"
    );
    let slots = t.slots.as_mut_ptr().expose_provenance();
    let budget = t.budget;
    let mut env = JitEnv {
        slots,
        budget,
        exit_pc: 0,
        exit_depth: 0,
        ctx: ptr::from_mut(ctx).expose_provenance(),
        thrown: None,
        panic: None,
    };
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
        THROWN => Err(env.thrown.take().unwrap_or(Throw::Stop)),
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
        ctx.safepoint()
    }));
    // The slots do not move in a safepoint; compiled code reads their
    // address again all the same.
    env.slots = ctx.thread.slots.as_mut_ptr().expose_provenance();
    match outcome {
        Ok(Ok(())) => 0,
        Ok(Err(thrown)) => {
            env.thrown = Some(thrown);
            THROWN
        }
        Err(payload) => {
            env.panic = Some(payload);
            PANICKED
        }
    }
}

/// `frem`: Java's remainder of floats is Rust's.
pub(crate) extern "C" fn frem(a: f32, b: f32) -> f32 {
    a % b
}

/// `drem`.
pub(crate) extern "C" fn drem(a: f64, b: f64) -> f64 {
    a % b
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::AtomicU64;

    /// The machine, by id, whose safepoints in compiled code panic.
    pub(crate) static PANIC_IN: AtomicU64 = AtomicU64::new(0);
}
