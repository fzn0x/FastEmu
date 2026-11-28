//! The walk over a method's instructions, in order, with the kinds of its
//! locals and its operand stack.
//!
//! The walk starts with `this` and the parameters in the first locals,
//! every other local [`Slot::Top`] and the stack empty. Each instruction
//! takes the kinds it needs off the stack, as JVMS 6.5 says, and pushes
//! the kinds it makes; field and method descriptors in the pool give the
//! kinds of fields, arguments and results. A store gives its local the
//! kind it stores, and a store into either half of a `long` or a `double`
//! leaves the other half [`Slot::Top`].
//!
//! Where an instruction has a frame, the kinds that fall into it from the
//! instruction before must match the frame, and then the frame's kinds
//! hold. A branch or a switch must go to an instruction with a frame, with
//! kinds that match it. Kinds match when the stacks are as deep and each
//! local and stack value has the frame's kind, or the frame has
//! [`Slot::Top`] there. Every instruction an exception handler covers must
//! have the locals of the handler's frame.
//!
//! Nothing falls into the instruction after a `goto`, a return, `athrow`
//! or a switch. With no frame, nothing else can reach it either: a branch,
//! a switch or a handler that went there would need a frame. So the walk
//! passes over such instructions, which are dead code, until the next
//! frame.

use smallvec::SmallVec;

use super::frames::{Frame, Frames};
use super::{Budget, Refusal, Slot};
use crate::classfile::{Constant, ConstantPool};
use crate::descriptor::{Kind, field_len};
use crate::interp::{Code, Handler, Insn, Switch};

use Slot::{Double, Float, Int, Long, Ref, Top};

/// The kinds of the locals and the stack before an instruction.
struct State {
    /// One kind for each local slot, `max_locals` of them.
    locals: Vec<Slot>,
    /// One kind for each value, from the bottom.
    stack: Vec<Slot>,
    /// The slots the stack takes.
    height: u32,
}

/// Whether the kinds `have` match the kinds `want` of a frame's locals.
/// Locals past the frame's are Top in it, so any kinds match them.
fn locals_match(have: &[Slot], want: &[Slot]) -> bool {
    have.len() >= want.len() && have.iter().zip(want).all(|(&h, &w)| w == Top || h == w)
}

/// Whether the stack `have` matches a frame's stack `want`. A Top in the
/// frame takes a value of one slot.
fn stack_matches(have: &[Slot], want: &[Slot]) -> bool {
    have.len() == want.len()
        && have
            .iter()
            .zip(want)
            .all(|(&h, &w)| h == w || (w == Top && h.width() == 1))
}

/// Whether control never goes from `insn` to the instruction after it.
fn ends_flow(insn: Insn) -> bool {
    matches!(
        insn,
        Insn::Goto(_)
            | Insn::TableSwitch(_)
            | Insn::LookupSwitch(_)
            | Insn::Return
            | Insn::Return1
            | Insn::Return2
            | Insn::Athrow
            | Insn::Ret(_)
    )
}

/// An exception handler, with its frame.
struct Catch<'a> {
    start: u32,
    end: u32,
    pc: u32,
    frame: Frame<'a>,
}

struct Walk<'a> {
    insns: &'a [Insn],
    pcs: &'a [u32],
    switches: &'a [Switch],
    cp: &'a ConstantPool,
    frames: &'a Frames,
    max_stack: u32,
    /// The kind of the method's result, `None` for `void`.
    ret: Option<Slot>,
    budget: Budget,
    /// The offset of the instruction the walk is at.
    pc: u32,
}

/// Walks the instructions of `code` with the frames `frames`. The method
/// starts with the locals `initial`, and `ret` is its result.
pub(super) fn walk(
    code: &Code,
    cp: &ConstantPool,
    frames: &Frames,
    initial: &[Slot],
    ret: Option<Slot>,
    budget: Budget,
) -> Result<(), Refusal> {
    let mut walk = Walk {
        insns: &code.insns,
        pcs: &code.pcs,
        switches: &code.switches,
        cp,
        frames,
        max_stack: u32::from(code.max_stack),
        ret,
        budget,
        pc: 0,
    };
    let catches = walk.catches(&code.handlers)?;
    let mut state = State {
        locals: vec![Top; usize::from(code.max_locals)],
        stack: Vec::new(),
        height: 0,
    };
    // `decode` refused code whose arguments do not fit its locals.
    let Some(start) = state.locals.get_mut(..initial.len()) else {
        return Err(Refusal::BadDescriptor);
    };
    start.copy_from_slice(initial);
    walk.run(state, &catches)
}

impl<'a> Walk<'a> {
    /// The handlers of the code with their frames, each of which must hold
    /// the exception alone on its stack.
    fn catches(&self, handlers: &[Handler]) -> Result<Vec<Catch<'a>>, Refusal> {
        let mut catches = Vec::with_capacity(handlers.len());
        for h in handlers {
            let pc = self.offset(h.target);
            let frame = self
                .frames
                .find(h.target)
                .ok_or(Refusal::NoFrameAtHandler { pc })?;
            if !stack_matches(&[Ref], frame.stack) {
                return Err(Refusal::HandlerStack { pc });
            }
            catches.push(Catch {
                start: h.start,
                end: h.end,
                pc,
                frame,
            });
        }
        catches.sort_by_key(|c| c.start);
        Ok(catches)
    }

    /// The bytecode offset of instruction `insn`.
    fn offset(&self, insn: u32) -> u32 {
        self.pcs.get(insn as usize).copied().unwrap_or(u32::MAX)
    }

    fn run(&mut self, mut state: State, catches: &[Catch<'a>]) -> Result<(), Refusal> {
        // Whether control falls from the instruction before into this one.
        let mut live = true;
        let mut next_frame = 0;
        let mut next_catch = 0;
        let mut active: Vec<&Catch<'a>> = Vec::new();
        for i in 0..self.insns.len() {
            let at = i as u32;
            let from = self.pc;
            self.pc = self.pcs[i];
            if next_frame < self.frames.len() && self.frames.insn(next_frame) == at {
                let frame = self.frames.get(next_frame);
                next_frame += 1;
                if live && !self.matches(&state, frame)? {
                    return Err(Refusal::FrameMismatch { pc: self.pc, from });
                }
                self.adopt(&mut state, frame)?;
                live = true;
            }
            while let Some(c) = catches.get(next_catch).filter(|c| c.start <= at) {
                active.push(c);
                next_catch += 1;
            }
            active.retain(|c| at < c.end);
            if !live {
                continue;
            }
            self.budget.spend(active.len())?;
            for c in &active {
                self.budget.spend(c.frame.locals.len())?;
                if !locals_match(&state.locals, c.frame.locals) {
                    return Err(Refusal::HandlerMismatch {
                        pc: self.pc,
                        handler: c.pc,
                    });
                }
            }
            live = self.step(self.insns[i].plain(), &mut state)?;
        }
        if live {
            return Err(Refusal::FallsOffEnd);
        }
        Ok(())
    }

    /// Whether `state` matches `frame`.
    fn matches(&mut self, state: &State, frame: Frame<'_>) -> Result<bool, Refusal> {
        self.budget.spend(frame.locals.len() + frame.stack.len())?;
        Ok(locals_match(&state.locals, frame.locals) && stack_matches(&state.stack, frame.stack))
    }

    /// Makes `state` the kinds of `frame`.
    fn adopt(&mut self, state: &mut State, frame: Frame<'_>) -> Result<(), Refusal> {
        self.budget.spend(state.locals.len() + frame.stack.len())?;
        // The map's reader keeps every frame within `max_locals`.
        if frame.locals.len() > state.locals.len() {
            return Err(Refusal::MapTooManyLocals { offset: self.pc });
        }
        let (head, rest) = state.locals.split_at_mut(frame.locals.len());
        head.copy_from_slice(frame.locals);
        rest.fill(Top);
        state.stack.clear();
        state.stack.extend_from_slice(frame.stack);
        state.height = frame.stack.iter().map(|k| k.width()).sum();
        Ok(())
    }

    /// Checks a branch or a switch to instruction `target`, with the kinds
    /// `state`.
    fn branch(&mut self, target: u32, state: &State) -> Result<(), Refusal> {
        let pc = self.offset(target);
        let Some(frame) = self.frames.find(target) else {
            let after_transfer = target
                .checked_sub(1)
                .and_then(|before| self.insns.get(before as usize))
                .is_some_and(|&insn| ends_flow(insn.plain()));
            return Err(if after_transfer {
                Refusal::NoFrameAfterTransfer { pc }
            } else {
                Refusal::NoFrameAtTarget { pc }
            });
        };
        if !self.matches(state, frame)? {
            return Err(Refusal::FrameMismatch { pc, from: self.pc });
        }
        Ok(())
    }

    /// Takes a value of kind `want` off the stack.
    fn pop(&self, state: &mut State, want: Slot) -> Result<(), Refusal> {
        match state.stack.pop() {
            None => Err(Refusal::Underflow { pc: self.pc }),
            Some(found) if found == want => {
                state.height -= found.width();
                Ok(())
            }
            Some(found) => Err(Refusal::WrongKind {
                pc: self.pc,
                expected: want,
                found,
            }),
        }
    }

    /// Takes any value of one slot off the stack.
    fn pop1(&self, state: &mut State) -> Result<Slot, Refusal> {
        let kind = self.pop_any(state)?;
        if kind.width() != 1 {
            return Err(Refusal::SplitsValue { pc: self.pc });
        }
        Ok(kind)
    }

    /// Takes any value off the stack.
    fn pop_any(&self, state: &mut State) -> Result<Slot, Refusal> {
        let kind = state
            .stack
            .pop()
            .ok_or(Refusal::Underflow { pc: self.pc })?;
        state.height -= kind.width();
        Ok(kind)
    }

    fn push(&self, state: &mut State, kind: Slot) -> Result<(), Refusal> {
        state.height += kind.width();
        if state.height > self.max_stack {
            return Err(Refusal::Overflow { pc: self.pc });
        }
        state.stack.push(kind);
        Ok(())
    }

    fn push_all(&self, state: &mut State, kinds: &[Slot]) -> Result<(), Refusal> {
        kinds.iter().try_for_each(|&k| self.push(state, k))
    }

    /// Takes `a` and then `b` off the stack and pushes `c`.
    fn op(&self, state: &mut State, a: Slot, b: Slot, c: Slot) -> Result<(), Refusal> {
        self.pop(state, a)?;
        self.pop(state, b)?;
        self.push(state, c)
    }

    /// Takes `a` off the stack and pushes `c`.
    fn convert(&self, state: &mut State, a: Slot, c: Slot) -> Result<(), Refusal> {
        self.pop(state, a)?;
        self.push(state, c)
    }

    /// Reads local `n` as kind `want`.
    fn load(&self, state: &State, n: u16, want: Slot) -> Result<(), Refusal> {
        let found = *state
            .locals
            .get(usize::from(n))
            .ok_or(Refusal::BadCode(format!("local {n} is outside the frame")))?;
        if found == want {
            return Ok(());
        }
        let pc = self.pc;
        Err(match found {
            Top => Refusal::ReadsTop { pc, local: n },
            Slot::LongSecond | Slot::DoubleSecond => Refusal::ReadsHalf { pc, local: n },
            Long | Double if want.width() == 1 => Refusal::ReadsHalf { pc, local: n },
            _ => Refusal::WrongLocal {
                pc,
                local: n,
                expected: want,
                found,
            },
        })
    }

    /// Takes a value of kind `kind` off the stack into local `n`.
    fn store(&self, state: &mut State, n: u16, kind: Slot) -> Result<(), Refusal> {
        self.pop(state, kind)?;
        let n = usize::from(n);
        let second = kind.second();
        let end = n + 1 + usize::from(second.is_some());
        if end > state.locals.len() {
            return Err(Refusal::BadCode(format!("local {n} is outside the frame")));
        }
        // A value the store writes over a part of is gone.
        if matches!(state.locals[n], Slot::LongSecond | Slot::DoubleSecond)
            && let Some(before) = n.checked_sub(1)
        {
            state.locals[before] = Top;
        }
        if matches!(state.locals[end - 1], Long | Double)
            && let Some(after) = state.locals.get_mut(end)
        {
            *after = Top;
        }
        state.locals[n] = kind;
        if let Some(second) = second {
            state.locals[n + 1] = second;
        }
        Ok(())
    }

    fn bad_constant(&self, index: u16) -> Refusal {
        Refusal::BadConstant { pc: self.pc, index }
    }

    /// Checks that pool entry `index` is a class.
    fn class(&self, index: u16) -> Result<(), Refusal> {
        match self.cp.class_name(index) {
            Ok(_) => Ok(()),
            Err(_) => Err(self.bad_constant(index)),
        }
    }

    /// The kind of the field that pool entry `index` names.
    fn field(&self, index: u16) -> Result<Slot, Refusal> {
        let bad = || self.bad_constant(index);
        let Some(Constant::FieldRef { .. }) = self.cp.get(index) else {
            return Err(bad());
        };
        let member = self.cp.member_ref(index).map_err(|_| bad())?;
        let tag = *member.descriptor.as_bytes().first().ok_or_else(bad)?;
        Kind::from_tag(tag).and_then(Slot::of).ok_or_else(bad)
    }

    /// A call of the method that pool entry `index` names, on a receiver
    /// when `receiver`.
    fn invoke(&mut self, state: &mut State, index: u16, receiver: bool) -> Result<(), Refusal> {
        let pc = self.pc;
        let bad = || Refusal::BadConstant { pc, index };
        let cp = self.cp;
        let Some(Constant::MethodRef { .. } | Constant::InterfaceMethodRef { .. }) = cp.get(index)
        else {
            return Err(bad());
        };
        let desc = cp.member_ref(index).map_err(|_| bad())?.descriptor;
        self.budget.spend(desc.len())?;
        let bytes = desc.as_bytes();
        if bytes.first() != Some(&b'(') {
            return Err(bad());
        }
        let mut params: SmallVec<[Slot; 16]> = SmallVec::new();
        let mut at = 1;
        let ret = loop {
            match bytes.get(at) {
                Some(b')') => break &bytes[at + 1..],
                Some(&tag) => {
                    // No call takes more values than the stack holds.
                    if params.len() >= state.stack.len() {
                        return Err(Refusal::Underflow { pc });
                    }
                    params.push(Kind::from_tag(tag).and_then(Slot::of).ok_or_else(bad)?);
                    at += field_len(&bytes[at..]).ok_or_else(bad)?;
                }
                None => return Err(bad()),
            }
        };
        let ret = match ret {
            b"V" => None,
            _ if field_len(ret) == Some(ret.len()) => Kind::from_tag(ret[0]).and_then(Slot::of),
            _ => return Err(bad()),
        };
        for &kind in params.iter().rev() {
            self.pop(state, kind)?;
        }
        if receiver {
            self.pop(state, Ref)?;
        }
        if let Some(kind) = ret {
            self.push(state, kind)?;
        }
        Ok(())
    }

    /// Checks one instruction with the kinds `state` before it, and leaves
    /// the kinds after it there. Returns whether control can go on to the
    /// next instruction.
    fn step(&mut self, insn: Insn, s: &mut State) -> Result<bool, Refusal> {
        use Insn as I;
        match insn {
            I::Nop => {}
            I::AconstNull | I::LdcString(_) => self.push(s, Ref)?,
            I::LdcClass(index) | I::New(index) => {
                self.class(index)?;
                self.push(s, Ref)?;
            }
            I::Iconst(_) => self.push(s, Int)?,
            I::Lconst(_) => self.push(s, Long)?,
            I::Fconst(_) => self.push(s, Float)?,
            I::Dconst(_) => self.push(s, Double)?,
            I::Load(n) => {
                self.load(s, n, Ref)?;
                self.push(s, Ref)?;
            }
            I::ILoad(n) => {
                self.load(s, n, Int)?;
                self.push(s, Int)?;
            }
            I::LLoad(n) => {
                self.load(s, n, Long)?;
                self.push(s, Long)?;
            }
            I::FLoad(n) => {
                self.load(s, n, Float)?;
                self.push(s, Float)?;
            }
            I::DLoad(n) => {
                self.load(s, n, Double)?;
                self.push(s, Double)?;
            }
            I::Store(n) => self.store(s, n, Ref)?,
            I::IStore(n) => self.store(s, n, Int)?,
            I::LStore(n) => self.store(s, n, Long)?,
            I::FStore(n) => self.store(s, n, Float)?,
            I::DStore(n) => self.store(s, n, Double)?,
            I::Iinc(n, _) => self.load(s, n, Int)?,

            I::Iaload | I::Baload | I::Caload | I::Saload => self.array_load(s, Int)?,
            I::Laload => self.array_load(s, Long)?,
            I::Faload => self.array_load(s, Float)?,
            I::Daload => self.array_load(s, Double)?,
            I::Aaload => self.array_load(s, Ref)?,
            I::Iastore | I::Bastore | I::Castore | I::Sastore => self.array_store(s, Int)?,
            I::Lastore => self.array_store(s, Long)?,
            I::Fastore => self.array_store(s, Float)?,
            I::Dastore => self.array_store(s, Double)?,
            I::Aastore => self.array_store(s, Ref)?,

            I::Pop => {
                self.pop1(s)?;
            }
            I::Pop2 => {
                if self.pop_any(s)?.width() == 1 {
                    self.pop1(s)?;
                }
            }
            I::Dup => {
                let v1 = self.pop1(s)?;
                self.push_all(s, &[v1, v1])?;
            }
            I::DupX1 => {
                let v1 = self.pop1(s)?;
                let v2 = self.pop1(s)?;
                self.push_all(s, &[v1, v2, v1])?;
            }
            I::DupX2 => {
                let v1 = self.pop1(s)?;
                let v2 = self.pop_any(s)?;
                if v2.width() == 2 {
                    self.push_all(s, &[v1, v2, v1])?;
                } else {
                    let v3 = self.pop1(s)?;
                    self.push_all(s, &[v1, v3, v2, v1])?;
                }
            }
            I::Dup2 => {
                let v1 = self.pop_any(s)?;
                if v1.width() == 2 {
                    self.push_all(s, &[v1, v1])?;
                } else {
                    let v2 = self.pop1(s)?;
                    self.push_all(s, &[v2, v1, v2, v1])?;
                }
            }
            I::Dup2X1 => {
                let v1 = self.pop_any(s)?;
                if v1.width() == 2 {
                    let v2 = self.pop1(s)?;
                    self.push_all(s, &[v1, v2, v1])?;
                } else {
                    let v2 = self.pop1(s)?;
                    let v3 = self.pop1(s)?;
                    self.push_all(s, &[v2, v1, v3, v2, v1])?;
                }
            }
            I::Dup2X2 => {
                let v1 = self.pop_any(s)?;
                if v1.width() == 2 {
                    let v2 = self.pop_any(s)?;
                    if v2.width() == 2 {
                        self.push_all(s, &[v1, v2, v1])?;
                    } else {
                        let v3 = self.pop1(s)?;
                        self.push_all(s, &[v1, v3, v2, v1])?;
                    }
                } else {
                    let v2 = self.pop1(s)?;
                    let v3 = self.pop_any(s)?;
                    if v3.width() == 2 {
                        self.push_all(s, &[v2, v1, v3, v2, v1])?;
                    } else {
                        let v4 = self.pop1(s)?;
                        self.push_all(s, &[v2, v1, v4, v3, v2, v1])?;
                    }
                }
            }
            I::Swap => {
                let v1 = self.pop1(s)?;
                let v2 = self.pop1(s)?;
                self.push_all(s, &[v1, v2])?;
            }

            I::Iadd
            | I::Isub
            | I::Imul
            | I::Idiv
            | I::Irem
            | I::Iand
            | I::Ior
            | I::Ixor
            | I::Ishl
            | I::Ishr
            | I::Iushr => self.op(s, Int, Int, Int)?,
            I::Ladd | I::Lsub | I::Lmul | I::Ldiv | I::Lrem | I::Land | I::Lor | I::Lxor => {
                self.op(s, Long, Long, Long)?;
            }
            I::Lshl | I::Lshr | I::Lushr => self.op(s, Int, Long, Long)?,
            I::Fadd | I::Fsub | I::Fmul | I::Fdiv | I::Frem => self.op(s, Float, Float, Float)?,
            I::Dadd | I::Dsub | I::Dmul | I::Ddiv | I::Drem => {
                self.op(s, Double, Double, Double)?;
            }
            I::Ineg | I::I2b | I::I2c | I::I2s => self.convert(s, Int, Int)?,
            I::Lneg => self.convert(s, Long, Long)?,
            I::Fneg => self.convert(s, Float, Float)?,
            I::Dneg => self.convert(s, Double, Double)?,
            I::I2l => self.convert(s, Int, Long)?,
            I::I2f => self.convert(s, Int, Float)?,
            I::I2d => self.convert(s, Int, Double)?,
            I::L2i => self.convert(s, Long, Int)?,
            I::L2f => self.convert(s, Long, Float)?,
            I::L2d => self.convert(s, Long, Double)?,
            I::F2i => self.convert(s, Float, Int)?,
            I::F2l => self.convert(s, Float, Long)?,
            I::F2d => self.convert(s, Float, Double)?,
            I::D2i => self.convert(s, Double, Int)?,
            I::D2l => self.convert(s, Double, Long)?,
            I::D2f => self.convert(s, Double, Float)?,
            I::Lcmp => self.op(s, Long, Long, Int)?,
            I::Fcmpl | I::Fcmpg => self.op(s, Float, Float, Int)?,
            I::Dcmpl | I::Dcmpg => self.op(s, Double, Double, Int)?,

            I::Ifeq(t) | I::Ifne(t) | I::Iflt(t) | I::Ifge(t) | I::Ifgt(t) | I::Ifle(t) => {
                self.pop(s, Int)?;
                self.branch(t, s)?;
            }
            I::IfIcmpeq(t)
            | I::IfIcmpne(t)
            | I::IfIcmplt(t)
            | I::IfIcmpge(t)
            | I::IfIcmpgt(t)
            | I::IfIcmple(t) => {
                self.pop(s, Int)?;
                self.pop(s, Int)?;
                self.branch(t, s)?;
            }
            I::IfAcmpeq(t) | I::IfAcmpne(t) => {
                self.pop(s, Ref)?;
                self.pop(s, Ref)?;
                self.branch(t, s)?;
            }
            I::IfNull(t) | I::IfNonNull(t) => {
                self.pop(s, Ref)?;
                self.branch(t, s)?;
            }
            I::Goto(t) => {
                self.branch(t, s)?;
                return Ok(false);
            }
            I::TableSwitch(n) | I::LookupSwitch(n) => {
                self.pop(s, Int)?;
                let switches = self.switches;
                let (Switch::Table {
                    targets, default, ..
                }
                | Switch::Lookup {
                    targets, default, ..
                }) = switches
                    .get(n as usize)
                    .ok_or(Refusal::BadCode(format!("no switch {n}")))?;
                self.branch(*default, s)?;
                for &t in targets {
                    self.branch(t, s)?;
                }
                return Ok(false);
            }
            I::Return => {
                if self.ret.is_some() {
                    return Err(Refusal::WrongReturn { pc: self.pc });
                }
                return Ok(false);
            }
            I::Return1 | I::Return2 => {
                let width = if insn == I::Return1 { 1 } else { 2 };
                match self.ret {
                    Some(kind) if kind.width() == width => self.pop(s, kind)?,
                    _ => return Err(Refusal::WrongReturn { pc: self.pc }),
                }
                return Ok(false);
            }
            I::Athrow => {
                self.pop(s, Ref)?;
                return Ok(false);
            }

            I::GetStatic(index) => {
                let kind = self.field(index)?;
                self.push(s, kind)?;
            }
            I::PutStatic(index) => {
                let kind = self.field(index)?;
                self.pop(s, kind)?;
            }
            I::GetField(index) => {
                let kind = self.field(index)?;
                self.convert(s, Ref, kind)?;
            }
            I::PutField(index) => {
                let kind = self.field(index)?;
                self.pop(s, kind)?;
                self.pop(s, Ref)?;
            }
            I::InvokeVirtual(index) | I::InvokeSpecial(index) | I::InvokeInterface(index) => {
                self.invoke(s, index, true)?;
            }
            I::InvokeStatic(index) => self.invoke(s, index, false)?,

            I::NewArray(_) => self.convert(s, Int, Ref)?,
            I::ANewArray(index) => {
                self.class(index)?;
                self.convert(s, Int, Ref)?;
            }
            I::MultiANewArray(index, dims) => {
                self.class(index)?;
                for _ in 0..dims {
                    self.pop(s, Int)?;
                }
                self.push(s, Ref)?;
            }
            I::ArrayLength => self.convert(s, Ref, Int)?,
            I::CheckCast(index) => {
                self.class(index)?;
                self.convert(s, Ref, Ref)?;
            }
            I::InstanceOf(index) => {
                self.class(index)?;
                self.convert(s, Ref, Int)?;
            }
            I::MonitorEnter | I::MonitorExit => self.pop(s, Ref)?,

            // The check refuses these before the walk.
            I::Jsr(_) | I::Ret(_) => return Err(Refusal::Subroutine { pc: self.pc }),
            I::Unsupported(_) => return Err(Refusal::Unsupported { pc: self.pc }),
            // `Insn::plain` gives none of these.
            I::ILoadConstOp(..)
            | I::ILoadLoadOp(..)
            | I::OpIStore(..)
            | I::IfLocals(..)
            | I::IfLocalConst(..)
            | I::IincGoto(..)
            | I::LLoadConstOp(..)
            | I::OpLStore(..)
            | I::FLoadConstOp(..)
            | I::OpFStore(..)
            | I::DLoadConstOp(..)
            | I::OpDStore(..)
            | I::CmpIf(..) => return Err(Refusal::Unsupported { pc: self.pc }),
        }
        Ok(true)
    }

    /// An array load of an element of kind `elem`: the array and the index
    /// off the stack, the element on.
    fn array_load(&self, s: &mut State, elem: Slot) -> Result<(), Refusal> {
        self.op(s, Int, Ref, elem)
    }

    /// An array store of an element of kind `elem`.
    fn array_store(&self, s: &mut State, elem: Slot) -> Result<(), Refusal> {
        self.pop(s, elem)?;
        self.pop(s, Int)?;
        self.pop(s, Ref)
    }
}
