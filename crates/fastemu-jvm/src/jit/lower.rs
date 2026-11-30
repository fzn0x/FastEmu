//! The translation of a method's decoded code to Cranelift IR, and its
//! compilation to machine code.
//!
//! The function runs in the interpreter's frame: the same slots, read and
//! written in place as tagged values (`Value`'s fixed layout). Locals are
//! Cranelift variables, and every store also writes the local's slot, so
//! the slots always hold what the interpreter would have there. The
//! operand stack lives in variables, one for each slot and kind, and
//! reaches the slots where something outside the method can look: at an
//! exit and at a safepoint.
//!
//! It translates the instructions in order with the kinds of the operand
//! stack, as the type check proved them: at every instruction with a frame
//! the frame's kinds hold, and each instruction pushes the kinds it makes.
//! Arithmetic, locals, constants, compares, branches, switches and returns
//! compile to machine code. So do fields, statics and array elements,
//! read and written in place through the heap's views and checked first,
//! as `heap::view` says. A check that fails, and an integer division by
//! zero, leave the function before the instruction with the stack written
//! back, and the interpreter runs it and throws as it always does.
//!
//! What needs the machine, calls, allocation, casts the class alone does
//! not decide, throws, monitors and entries of the pool not resolved yet,
//! goes through the `step` helper: the stack written back, the interpreter
//! runs the one instruction on its own paths, and the results come back
//! through the slots. Compiled code makes no exception itself.
//!
//! Allocation first tries a helper of its own, which makes the object
//! only when the interpreter would make it at once, without collecting,
//! and gives its handle back in a register; anything more goes to `step`.
//!
//! A backward branch takes one off the thread's safepoint budget, as the
//! interpreter's does, and when it runs out the function calls the
//! safepoint helper with the stack written back.

use std::collections::{BTreeSet, HashMap};

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{
    AbiParam, Block, BlockArg, Function, InstBuilder, JumpTableData, MemFlagsData, SigRef,
    Signature, Type, UserFuncName, Value, types,
};
use cranelift_codegen::isa::TargetIsa;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};

use super::enter::{
    self, CELL_BYTES, CELL_KEY, CELL_RECORD, Cell, ENV_BUDGET, ENV_FRAMES, ENV_FRAMES_CAP,
    ENV_FRAMES_LEN, ENV_GC_FLAG, ENV_MAX_FRAMES, ENV_SLOTS, ENV_SLOTS_LEN, ENV_STACK_LIMIT,
    ENV_STATICS, ENV_STATICS_LEN, ENV_VIEWS, ENV_VIEWS_LEN, EXITED, FRAME_BP, FRAME_BYTES,
    FRAME_METHOD, FRAME_NATIVE, FRAME_PC, FRAME_SP, FRAME_SYNC, NO_CELL, RECORD_ENTRY,
    RECORD_FRAME_SLOTS, RECORD_MAX_LOCALS, RECORD_METHOD, RETURNED,
};
use crate::class::{InitState, Method, MethodArena, MethodBody, MethodId, RtPool};
use crate::classfile::Constant;
use crate::descriptor::Kind;
use crate::heap::{BodyKind, KIND_BITS, NO_CLASS, VIEW_BYTES, VIEW_DATA, VIEW_LEN, VIEW_META};
use crate::interp::Insn as I;
use crate::interp::{Code, Insn, Switch};
use crate::interp::{FieldRes, Resolved};
use crate::thread::YIELD_INTERVAL;
use crate::typecheck::{Kinds, Slot};
use crate::vm::VmState;

/// The bytes of one slot, a `Value`.
const SLOT_BYTES: i32 = 16;
/// Where a 32-bit payload sits in a slot, and a 64-bit one.
const NARROW_AT: i32 = 4;
const WIDE_AT: i32 = 8;

/// What the translation gives.
pub(crate) struct Lowered {
    /// The machine code of the function.
    pub(crate) code: Vec<u8>,
    /// The loop headers the function can be entered at, as instruction
    /// indices, increasing.
    pub(crate) headers: Vec<u32>,
    /// The cells of the function's call sites, whose addresses the code
    /// holds.
    pub(crate) sites: Box<[Cell]>,
    /// The call sites whose target had compiled code when the method
    /// compiled, which the code calls directly.
    pub(crate) direct: u64,
    /// The slots from the frame's first that the code reaches: to the end
    /// of its own frame, or of the deepest frame of a method it inlines.
    pub(crate) slots: u32,
}

/// Why a method did not compile.
#[derive(Debug)]
pub(crate) enum Unfit {
    /// The method has something the translation does not take, which is
    /// no fault of the compiler.
    Refused,
    /// Cranelift refused the function or failed: a bug.
    Failed(String),
}

/// The kind of a value in compiled code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum K {
    Int,
    Long,
    Float,
    Double,
    Ref,
}

impl K {
    /// The kind of a field, a parameter or a result of kind `kind`; none
    /// for `void`.
    fn of_kind(kind: Kind) -> Option<K> {
        Some(match kind {
            Kind::Int => K::Int,
            Kind::Long => K::Long,
            Kind::Float => K::Float,
            Kind::Double => K::Double,
            Kind::Ref => K::Ref,
            Kind::Void => return None,
        })
    }

    fn of(slot: Slot) -> Option<K> {
        Some(match slot {
            Slot::Int => K::Int,
            Slot::Long => K::Long,
            Slot::Float => K::Float,
            Slot::Double => K::Double,
            Slot::Ref => K::Ref,
            Slot::Top | Slot::LongSecond | Slot::DoubleSecond => return None,
        })
    }

    fn ty(self) -> Type {
        match self {
            K::Int | K::Ref => types::I32,
            K::Long => types::I64,
            K::Float => types::F32,
            K::Double => types::F64,
        }
    }

    /// The tag of a `Value` of this kind.
    fn tag(self) -> u8 {
        match self {
            K::Int => 1,
            K::Long => 2,
            K::Float => 3,
            K::Double => 4,
            K::Ref => 5,
        }
    }

    fn wide(self) -> bool {
        matches!(self, K::Long | K::Double)
    }

    fn payload_at(self) -> i32 {
        if self.wide() { WIDE_AT } else { NARROW_AT }
    }

    fn slots(self) -> usize {
        if self.wide() { 2 } else { 1 }
    }
}

/// An array element as compiled code reads and writes it: the kind of
/// the array's body, the element's size and type in memory, and the kind
/// it is on the stack.
#[derive(Clone, Copy)]
struct Elem {
    body: BodyKind,
    bytes: i64,
    mem: Type,
    k: K,
    /// Whether a load sign-extends a narrow element.
    signed: bool,
}

impl Elem {
    fn of(insn: Insn) -> Option<Elem> {
        use Insn as I;
        let e = |body, bytes, mem, k, signed| Elem {
            body,
            bytes,
            mem,
            k,
            signed,
        };
        Some(match insn {
            I::Iaload | I::Iastore => e(BodyKind::Ints, 4, types::I32, K::Int, true),
            I::Laload | I::Lastore => e(BodyKind::Longs, 8, types::I64, K::Long, true),
            I::Faload | I::Fastore => e(BodyKind::Floats, 4, types::F32, K::Float, true),
            I::Daload | I::Dastore => e(BodyKind::Doubles, 8, types::F64, K::Double, true),
            I::Aaload | I::Aastore => e(BodyKind::Refs, 4, types::I32, K::Ref, false),
            // `boolean[]` or `byte[]`; the two kinds differ in the low bit.
            I::Baload | I::Bastore => e(BodyKind::Bytes, 1, types::I8, K::Int, true),
            I::Caload | I::Castore => e(BodyKind::Chars, 2, types::I16, K::Int, false),
            I::Saload | I::Sastore => e(BodyKind::Shorts, 2, types::I16, K::Int, true),
            _ => return None,
        })
    }
}

/// The target of a direct call: known when the caller compiles, with its
/// record's values, or the address of its record, read from a cell.
#[derive(Clone, Copy)]
enum Callee {
    Known {
        entry: usize,
        method: u32,
        max_locals: u32,
        frame_slots: u32,
    },
    Record(Value),
}

/// One slot of the operand stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    /// A value, in the variable of its slot and kind.
    Value(K),
    /// The second slot of a `long` or `double`.
    Second,
}

/// A backward branch's own block, filled once the branch is made: it
/// counts the branch against the budget.
struct Edge {
    block: Block,
    to: u32,
    /// The stack as the branch leaves it.
    stack: Vec<Entry>,
}

/// A block that leaves for the interpreter at an instruction, filled
/// once the body is translated. The checks of one instruction share it.
struct Exit {
    block: Block,
    at: u32,
    /// The stack it writes back.
    stack: Vec<Entry>,
}

/// A slot's contents while the stack is rearranged.
#[derive(Clone, Copy)]
enum Moved {
    Value(K, Value),
    Second,
}

/// What the translation reads from the machine. The compiling thread
/// holds the VM lock, and what it reads here never changes back: a
/// resolved entry stays resolved, an initialized class initialized.
pub(crate) struct Machine<'a> {
    /// The constant pool of the method's class.
    pub(crate) pool: &'a RtPool,
    pub(crate) state: &'a VmState,
    pub(crate) methods: &'a MethodArena,
}

/// Translates `code`, whose kinds `kinds` the type check proved, and
/// compiles it for `isa`.
pub(crate) fn lower(
    isa: &dyn TargetIsa,
    code: &Code,
    kinds: &Kinds,
    machine: &Machine<'_>,
) -> Result<Lowered, Unfit> {
    let headers = headers(code)?;
    let mut sig = Signature::new(isa.default_call_conv());
    sig.params.push(AbiParam::new(isa.pointer_type()));
    sig.params.push(AbiParam::new(types::I32));
    sig.params.push(AbiParam::new(types::I32));
    sig.returns.push(AbiParam::new(types::I32));
    let mut func = Function::with_name_signature(UserFuncName::default(), sig);
    let mut fctx = FunctionBuilderContext::new();
    let b = FunctionBuilder::new(&mut func, &mut fctx);
    // Two cells for each call, at most what a site takes, made before the
    // code that holds their addresses.
    let calls = code
        .insns
        .iter()
        .filter(|i| {
            matches!(
                i.plain(),
                Insn::InvokeVirtual(_)
                    | Insn::InvokeSpecial(_)
                    | Insn::InvokeStatic(_)
                    | Insn::InvokeInterface(_)
            )
        })
        .count();
    let sites: Box<[Cell]> = (0..2 * calls).map(|_| Cell::new()).collect();
    let mut lower = Lower::new(b, isa, code, kinds, machine);
    lower.sites = sites.as_ptr().expose_provenance();
    lower.prologue(&headers)?;
    lower.body()?;
    lower.fill_exits();
    lower.b.seal_all_blocks();
    lower.b.finalize(isa.frontend_config());
    let (direct, slots) = (lower.direct, lower.slots);

    let mut ctx = Context::for_function(func);
    let compiled = ctx
        .compile(isa, &mut ControlPlane::default())
        .map_err(|e| Unfit::Failed(format!("{:?}", e.inner)))?;
    if !compiled.buffer.relocs().is_empty() {
        return Err(Unfit::Failed("the code needs linking".to_owned()));
    }
    Ok(Lowered {
        code: compiled.code_buffer().to_vec(),
        headers,
        sites,
        direct,
        slots,
    })
}

/// The method call `insn` of a method whose class has pool `pool` calls,
/// when nothing is left to choose: a static method of a class that is
/// initialized, the method an `invokespecial` selected once, or a final or
/// private one. A call of another kind of the entry throws
/// `IncompatibleClassChangeError` on the interpreter's path. What it
/// reads never changes back, so a target known stays known.
pub(crate) fn known_target(
    pool: &RtPool,
    state: &VmState,
    methods: &MethodArena,
    insn: Insn,
) -> Option<MethodId> {
    let (I::InvokeStatic(index) | I::InvokeSpecial(index) | I::InvokeVirtual(index)) = insn else {
        return None;
    };
    let Some(Resolved::Method(res)) = pool.cache.get(index as usize)?.get() else {
        return None;
    };
    match insn {
        I::InvokeStatic(_) if res.is_static => {
            let m = res.target(methods);
            let init = state.classes.init.get(m.class.index());
            (init == Some(&InitState::Done)).then_some(m.id)
        }
        I::InvokeSpecial(_) if !res.is_static => res.special.get().copied(),
        I::InvokeVirtual(_) if !res.is_static && res.direct => Some(res.method),
        _ => None,
    }
}

/// The targets of backward branches and switches, where the interpreter
/// may enter compiled code in the middle of a loop. A lookup switch whose
/// keys are not increasing is refused: the interpreter picks its target by
/// a search that such keys could make differ from the compiled one.
fn headers(code: &Code) -> Result<Vec<u32>, Unfit> {
    let mut headers = BTreeSet::new();
    for (i, insn) in code.insns.iter().enumerate() {
        let i = i as u32;
        let mut note = |t: u32| {
            if t <= i {
                headers.insert(t);
            }
        };
        match insn.plain() {
            Insn::Ifeq(t)
            | Insn::Ifne(t)
            | Insn::Iflt(t)
            | Insn::Ifge(t)
            | Insn::Ifgt(t)
            | Insn::Ifle(t)
            | Insn::IfIcmpeq(t)
            | Insn::IfIcmpne(t)
            | Insn::IfIcmplt(t)
            | Insn::IfIcmpge(t)
            | Insn::IfIcmpgt(t)
            | Insn::IfIcmple(t)
            | Insn::IfAcmpeq(t)
            | Insn::IfAcmpne(t)
            | Insn::IfNull(t)
            | Insn::IfNonNull(t)
            | Insn::Goto(t) => note(t),
            Insn::TableSwitch(n) | Insn::LookupSwitch(n) => {
                let switch = code.switches.get(n as usize).ok_or(Unfit::Refused)?;
                let (targets, default) = match switch {
                    Switch::Table {
                        targets, default, ..
                    } => (targets, *default),
                    Switch::Lookup {
                        keys,
                        targets,
                        default,
                    } => {
                        if keys.windows(2).any(|w| w[0] >= w[1]) {
                            return Err(Unfit::Refused);
                        }
                        (targets, *default)
                    }
                };
                note(default);
                targets.iter().for_each(|&t| note(t));
            }
            _ => {}
        }
    }
    Ok(headers.into_iter().collect())
}

struct Lower<'a, 'b> {
    b: FunctionBuilder<'b>,
    code: &'a Code,
    kinds: &'a Kinds,
    machine: &'a Machine<'a>,
    ptr: Type,
    flags: MemFlagsData,
    /// The function's entry block and parameters.
    entry: Block,
    env: Value,
    bp: Value,
    /// The address of the frame's first slot.
    base: Variable,
    budget: Variable,
    max_locals: u32,
    /// The variable of each slot of the frame, numbered from its first,
    /// and kind.
    vars: HashMap<(u32, K), Variable>,
    /// The block of each instruction that has one.
    blocks: HashMap<u32, Block>,
    /// The operand stack before the instruction being translated.
    stack: Vec<Entry>,
    /// Backward branches of the block just ended, whose blocks are still
    /// empty.
    edges: Vec<Edge>,
    /// The last view checked for each kind of body, which counts
    /// `byte[]` and `boolean[]` as one, in variables: the handle, the
    /// body's address, its length and its kind. A body never moves while
    /// its object lives, and only a helper can free an object, so the
    /// entries hold until the next helper call, which empties them. An
    /// empty entry has handle 0 and length 0, which fails every index.
    cache: Vec<[Variable; 4]>,
    /// The blocks that leave for the interpreter, filled after the body.
    exits: Vec<Exit>,
    /// Where every exit of the compiled method's own code ends, with the
    /// instruction and the stack's depth as parameters: it writes them to
    /// the method's frame, stores the budget, and returns. Made on first
    /// use, and filled after the body, as is `leave`.
    tail: Option<Block>,
    /// Where a helper's status other than 0 ends: it returns the status,
    /// its parameter.
    leave: Option<Block>,
    /// The address of the first cell of the call sites, and the next
    /// cell's index.
    sites: usize,
    next_site: usize,
    /// The call sites that call a target known to have code directly.
    direct: u64,
    /// The slots from the frame's first that the code reaches.
    slots: u32,
    safepoint: Option<SigRef>,
    known: Option<SigRef>,
    call: Option<SigRef>,
    finish: Option<SigRef>,
    callee: Option<SigRef>,
    frem: Option<SigRef>,
    drem: Option<SigRef>,
}

impl<'a, 'b> Lower<'a, 'b> {
    fn new(
        mut b: FunctionBuilder<'b>,
        isa: &dyn TargetIsa,
        code: &'a Code,
        kinds: &'a Kinds,
        machine: &'a Machine<'a>,
    ) -> Self {
        let ptr = isa.pointer_type();
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry);
        let (env, bp) = (params[0], params[1]);
        let base = b.declare_var(ptr);
        let budget = b.declare_var(types::I32);
        Self {
            b,
            code,
            kinds,
            machine,
            ptr,
            flags: MemFlagsData::trusted(),
            entry,
            env,
            bp,
            base,
            budget,
            max_locals: u32::from(code.max_locals),
            vars: HashMap::new(),
            blocks: HashMap::new(),
            stack: Vec::new(),
            edges: Vec::new(),
            cache: Vec::new(),
            exits: Vec::new(),
            tail: None,
            leave: None,
            sites: 0,
            next_site: 0,
            direct: 0,
            slots: u32::from(code.max_locals) + u32::from(code.max_stack) + 2,
            safepoint: None,
            known: None,
            call: None,
            finish: None,
            callee: None,
            frem: None,
            drem: None,
        }
    }

    // Values and slots.

    fn int(&mut self, v: i32) -> Value {
        self.b.ins().iconst(types::I32, i64::from(v as u32))
    }

    fn var(&mut self, slot: u32, k: K) -> Variable {
        if let Some(&v) = self.vars.get(&(slot, k)) {
            return v;
        }
        let v = self.b.declare_var(k.ty());
        self.vars.insert((slot, k), v);
        v
    }

    fn zero(&mut self, k: K) -> Value {
        match k {
            K::Int | K::Ref => self.b.ins().iconst(types::I32, 0),
            K::Long => self.b.ins().iconst(types::I64, 0),
            K::Float => self.b.ins().f32const(Ieee32::with_bits(0)),
            K::Double => self.b.ins().f64const(Ieee64::with_bits(0)),
        }
    }

    /// Reads frame slot `slot` as kind `k`: its value if its tag is that
    /// kind's, else 0, as the interpreter's typed loads read it.
    fn read_slot(&mut self, slot: u32, k: K) -> Value {
        let base = self.b.use_var(self.base);
        let at = slot as i32 * SLOT_BYTES;
        let tag = self.b.ins().uload8(types::I32, self.flags, base, at);
        let value = self
            .b
            .ins()
            .load(k.ty(), self.flags, base, at + k.payload_at());
        let want = self.int(i32::from(k.tag()));
        let same = self.b.ins().icmp(IntCC::Equal, tag, want);
        let zero = self.zero(k);
        self.b.ins().select(same, value, zero)
    }

    /// Writes `value` of kind `k` to frame slot `slot` with its tag.
    fn write_slot(&mut self, slot: u32, k: K, value: Value) {
        let base = self.b.use_var(self.base);
        let at = slot as i32 * SLOT_BYTES;
        let tag = self.b.ins().iconst(types::I8, i64::from(k.tag()));
        self.b.ins().store(self.flags, tag, base, at);
        self.b
            .ins()
            .store(self.flags, value, base, at + k.payload_at());
    }

    /// Writes `Value::Void` to frame slot `slot`.
    fn write_void(&mut self, slot: u32) {
        let base = self.b.use_var(self.base);
        let tag = self.b.ins().iconst(types::I8, 0);
        self.b
            .ins()
            .store(self.flags, tag, base, slot as i32 * SLOT_BYTES);
    }

    // Locals.

    fn load_local(&mut self, n: u16, k: K) {
        let var = self.var(u32::from(n), k);
        let v = self.b.use_var(var);
        self.push(k, v);
    }

    /// Stores into local `n`, and through to its slot.
    fn set_local(&mut self, n: u16, k: K, v: Value) {
        let n = u32::from(n);
        let var = self.var(n, k);
        self.b.def_var(var, v);
        self.write_slot(n, k, v);
        if k.wide() {
            self.write_void(n + 1);
        }
    }

    fn store_local(&mut self, n: u16, k: K) {
        let v = self.pop(k);
        self.set_local(n, k, v);
    }

    // The operand stack.

    /// The frame slot of stack slot `j`.
    fn stack_slot(&self, j: usize) -> u32 {
        self.max_locals + j as u32
    }

    fn push(&mut self, k: K, v: Value) {
        let slot = self.stack_slot(self.stack.len());
        let var = self.var(slot, k);
        self.b.def_var(var, v);
        self.stack.push(Entry::Value(k));
        if k.wide() {
            self.stack.push(Entry::Second);
        }
    }

    /// Takes the value on top, which the check proved is of kind `k`.
    fn pop(&mut self, k: K) -> Value {
        if k.wide() {
            self.stack.pop();
        }
        let top = self.stack.len() - 1;
        debug_assert_eq!(self.stack[top], Entry::Value(k));
        self.stack.pop();
        let var = self.var(self.stack_slot(top), k);
        self.b.use_var(var)
    }

    /// The contents of stack slot `j`.
    fn moved(&mut self, j: usize) -> Moved {
        match self.stack[j] {
            Entry::Value(k) => {
                let var = self.var(self.stack_slot(j), k);
                Moved::Value(k, self.b.use_var(var))
            }
            Entry::Second => Moved::Second,
        }
    }

    /// Puts `m` into stack slot `j`, growing the stack to it.
    fn place(&mut self, j: usize, m: Moved) {
        if self.stack.len() <= j {
            self.stack.resize(j + 1, Entry::Second);
        }
        match m {
            Moved::Value(k, v) => {
                let var = self.var(self.stack_slot(j), k);
                self.b.def_var(var, v);
                self.stack[j] = Entry::Value(k);
            }
            Moved::Second => self.stack[j] = Entry::Second,
        }
    }

    /// Rearranges the top slots as the interpreter does: `from[i]` is the
    /// slot below the top whose contents go to slot `i` of the result,
    /// counted from where the top `take` slots started.
    fn shuffle(&mut self, take: usize, from: &[usize]) {
        let top = self.stack.len();
        let start = top - take;
        let old: Vec<Moved> = (start..top).map(|j| self.moved(j)).collect();
        self.stack.truncate(start);
        for (i, &f) in from.iter().enumerate() {
            self.place(start + i, old[take - f]);
        }
    }

    /// Writes every stack slot back to the frame.
    fn spill(&mut self) {
        for j in 0..self.stack.len() {
            let slot = self.stack_slot(j);
            match self.stack[j] {
                Entry::Value(k) => {
                    let var = self.var(slot, k);
                    let v = self.b.use_var(var);
                    self.write_slot(slot, k, v);
                }
                Entry::Second => self.write_void(slot),
            }
        }
    }

    fn set_stack(&mut self, kinds: &[Slot]) -> Result<(), Unfit> {
        self.stack.clear();
        for &s in kinds {
            let k = K::of(s).ok_or(Unfit::Refused)?;
            self.stack.push(Entry::Value(k));
            if k.wide() {
                self.stack.push(Entry::Second);
            }
        }
        Ok(())
    }

    // Leaving the function.

    fn store_budget(&mut self) {
        let budget = self.b.use_var(self.budget);
        self.b.ins().store(self.flags, budget, self.env, ENV_BUDGET);
    }

    /// Leaves for the interpreter at instruction `at`, with the stack as it
    /// is before it.
    fn exit(&mut self, at: u32) {
        self.spill();
        let depth = self.stack.len();
        self.exit_written(at, depth);
    }

    /// Leaves for the interpreter at instruction `at` when `cond` holds.
    fn exit_if(&mut self, cond: Value, at: u32) {
        let out = self.exit_block(at);
        let on = self.b.create_block();
        self.b.ins().brif(cond, out, &[], on, &[]);
        self.b.switch_to_block(on);
    }

    /// The block that leaves for the interpreter at `at` with the stack as
    /// it is now. The checks of one instruction share it, so it is made
    /// once for each, and [`Lower::fill_exits`] fills it after the body.
    fn exit_block(&mut self, at: u32) -> Block {
        if let Some(e) = self.exits.last()
            && e.at == at
            && e.stack == self.stack
        {
            return e.block;
        }
        let block = self.b.create_block();
        self.b.set_cold_block(block);
        self.exits.push(Exit {
            block,
            at,
            stack: self.stack.clone(),
        });
        block
    }

    /// The `tail` block, made on first use.
    fn tail(&mut self) -> Block {
        if let Some(b) = self.tail {
            return b;
        }
        let b = self.b.create_block();
        self.b.append_block_param(b, types::I32);
        self.b.append_block_param(b, types::I32);
        self.b.set_cold_block(b);
        self.tail = Some(b);
        b
    }

    /// The `leave` block, made on first use.
    fn leave(&mut self) -> Block {
        if let Some(b) = self.leave {
            return b;
        }
        let b = self.b.create_block();
        self.b.append_block_param(b, types::I32);
        self.b.set_cold_block(b);
        self.leave = Some(b);
        b
    }

    /// Returns `status` from the function when it is not 0, else goes on
    /// in `on`.
    fn leave_if(&mut self, status: Value, on: Block) {
        let leave = self.leave();
        self.b
            .ins()
            .brif(status, leave, &[BlockArg::Value(status)], on, &[]);
    }

    /// Fills the exits' blocks, then the blocks they and the helpers end
    /// in. Each exit writes its stack back. The values come from the
    /// branches to it, which all leave the stack's slots as they were.
    fn fill_exits(&mut self) {
        for exit in std::mem::take(&mut self.exits) {
            self.b.switch_to_block(exit.block);
            self.stack = exit.stack;
            self.exit(exit.at);
        }
        self.stack.clear();
        if let Some(tail) = self.tail {
            // The frame on top is the compiled method's own: it goes on at
            // `pc`, with `depth` slots of stack.
            self.b.switch_to_block(tail);
            let (pc, depth) = (self.b.block_params(tail)[0], self.b.block_params(tail)[1]);
            let frame = self.own_frame();
            self.b.ins().store(self.flags, pc, frame, FRAME_PC);
            let sp = self.b.ins().iadd(self.bp, depth);
            let sp = self.b.ins().iadd_imm_s(sp, i64::from(self.max_locals));
            self.b.ins().store(self.flags, sp, frame, FRAME_SP);
            self.store_budget();
            let status = self.int(EXITED as i32);
            self.b.ins().return_(&[status]);
        }
        if let Some(leave) = self.leave {
            self.b.switch_to_block(leave);
            let status = self.b.block_params(leave)[0];
            self.b.ins().return_(&[status]);
        }
    }

    fn ret(&mut self, k: Option<K>) {
        if let Some(k) = k {
            let v = self.pop(k);
            self.write_slot(0, k, v);
            if k.wide() {
                self.write_void(1);
            }
        }
        self.store_budget();
        let status = self.int(RETURNED as i32);
        self.b.ins().return_(&[status]);
    }

    // Blocks and branches.

    fn block(&mut self, insn: u32) -> Block {
        if let Some(&b) = self.blocks.get(&insn) {
            return b;
        }
        let b = self.b.create_block();
        self.blocks.insert(insn, b);
        b
    }

    /// The block to go to for a branch from instruction `from` to `to`,
    /// with the stack as it is after the branch. A backward branch goes
    /// through a block of its own, which [`Lower::fill_edges`] fills once
    /// the branch has ended the block it is in.
    fn edge(&mut self, from: u32, to: u32) -> Block {
        let target = self.block(to);
        if to > from {
            return target;
        }
        let block = self.b.create_block();
        self.edges.push(Edge {
            block,
            to,
            stack: self.stack.clone(),
        });
        block
    }

    /// Fills the blocks of the backward branches just made. Each takes one
    /// off the budget, as the interpreter's backward branch does, and when
    /// it runs out writes the stack back and calls the safepoint helper,
    /// with the frame at the branch's target.
    fn fill_edges(&mut self) {
        let after = std::mem::take(&mut self.stack);
        for edge in std::mem::take(&mut self.edges) {
            let target = self.block(edge.to);
            self.stack = edge.stack;
            self.b.switch_to_block(edge.block);
            let left = self.b.use_var(self.budget);
            let one = self.int(1);
            let left = self.b.ins().isub(left, one);
            self.b.def_var(self.budget, left);
            let point = self.b.create_block();
            self.b.set_cold_block(point);
            self.b.ins().brif(left, target, &[], point, &[]);

            self.b.switch_to_block(point);
            let full = self.int(YIELD_INTERVAL as i32);
            self.b.def_var(self.budget, full);
            self.spill();
            self.store_budget();
            let sig = self.safepoint_sig();
            let helper = self.b.ins().iconst(
                self.ptr,
                (enter::safepoint as *const ()).expose_provenance() as i64,
            );
            let pc = self.int(edge.to as i32);
            let top = self.int((self.max_locals as usize + self.stack.len()) as i32);
            let call = self
                .b
                .ins()
                .call_indirect(sig, helper, &[self.env, pc, top]);
            let status = self.b.inst_results(call)[0];
            self.reload_base();
            // A collection there may have freed an object.
            self.forget_views();
            self.leave_if(status, target);
        }
        self.stack = after;
    }

    fn reload_budget(&mut self) {
        let budget = self
            .b
            .ins()
            .load(types::I32, self.flags, self.env, ENV_BUDGET);
        self.b.def_var(self.budget, budget);
    }

    /// Leaves for the interpreter at instruction `at`, with `depth` slots
    /// of stack that are in the frame already, as a helper left them.
    fn exit_written(&mut self, at: u32, depth: usize) {
        let pc = self.int(at as i32);
        let depth = self.int(depth as i32);
        let tail = self.tail();
        self.b
            .ins()
            .jump(tail, &[BlockArg::Value(pc), BlockArg::Value(depth)]);
    }

    /// Calls the helper at address `f` for instruction `at`, with the
    /// stack written back and the budget stored, and returns the helper's
    /// status from the function unless it is 0. After it, the slots' new
    /// address and the budget are read again.
    fn call_helper(&mut self, f: usize, at: u32) {
        self.spill();
        self.store_budget();
        let sig = self.safepoint_sig();
        let helper = self.b.ins().iconst(self.ptr, f as i64);
        let pc = self.int(at as i32);
        let top = self.int((self.max_locals as usize + self.stack.len()) as i32);
        let call = self
            .b
            .ins()
            .call_indirect(sig, helper, &[self.env, pc, top]);
        let status = self.b.inst_results(call)[0];
        self.after_helper(status);
    }

    /// Returns a helper's `status` from the function unless it is 0, and
    /// reads again what the helper may have changed.
    fn after_helper(&mut self, status: Value) {
        let on = self.b.create_block();
        self.leave_if(status, on);
        self.b.switch_to_block(on);
        self.reload_base();
        self.reload_budget();
        self.forget_views();
    }

    /// Runs instruction `at` in the interpreter's own paths, through the
    /// `step` helper.
    fn step(&mut self, at: u32) {
        self.call_helper((enter::step as *const ()).expose_provenance(), at);
    }

    /// Takes the result a helper left in the slot of the next stack slot,
    /// of kind `k`, onto the stack. A value of another kind, which only a
    /// method that did not pass the type check can have put in a field or
    /// a static, leaves for the interpreter after instruction `at`, which
    /// goes on with the value as it is.
    fn take(&mut self, k: K, at: u32) {
        let j = self.stack.len();
        let slot = self.stack_slot(j);
        let base = self.b.use_var(self.base);
        let addr = slot as i32 * SLOT_BYTES;
        let tag = self.b.ins().uload8(types::I32, self.flags, base, addr);
        let odd = self
            .b
            .ins()
            .icmp_imm_u(IntCC::NotEqual, tag, i64::from(k.tag()));
        let out = self.b.create_block();
        let on = self.b.create_block();
        self.b.set_cold_block(out);
        self.b.ins().brif(odd, out, &[], on, &[]);
        self.b.switch_to_block(out);
        self.exit_written(at + 1, j + k.slots());
        self.b.switch_to_block(on);
        let v = self
            .b
            .ins()
            .load(k.ty(), self.flags, base, addr + k.payload_at());
        self.push(k, v);
    }

    /// Drops `slots` slots off the stack: the operands an instruction run
    /// by a helper took.
    fn drop_slots(&mut self, slots: usize) {
        let len = self.stack.len() - slots;
        self.stack.truncate(len);
    }

    /// The value in stack slot `j`, of kind `k`, left on the stack.
    fn peek(&mut self, j: usize, k: K) -> Value {
        debug_assert_eq!(self.stack[j], Entry::Value(k));
        let var = self.var(self.stack_slot(j), k);
        self.b.use_var(var)
    }

    // The heap's views.

    /// The address of the view of handle `h`, after checking that the
    /// table has it. A handle outside the table, `null` among them, leaves
    /// for the interpreter at `at`.
    fn view(&mut self, h: Value, at: u32) -> Value {
        let index = self.b.ins().iadd_imm_s(h, -1);
        let len = self
            .b
            .ins()
            .load(types::I32, self.flags, self.env, ENV_VIEWS_LEN);
        let outside = self
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
        self.exit_if(outside, at);
        let table = self.b.ins().load(self.ptr, self.flags, self.env, ENV_VIEWS);
        let index = self.b.ins().uextend(self.ptr, index);
        let offset = self.b.ins().imul_imm_u(index, i64::from(VIEW_BYTES));
        self.b.ins().iadd(table, offset)
    }

    /// The kind of body of view `view`.
    fn view_kind(&mut self, view: Value) -> Value {
        let meta = self.b.ins().load(types::I32, self.flags, view, VIEW_META);
        self.b.ins().band_imm_u(meta, (1 << KIND_BITS) - 1)
    }

    /// The entry of [`Lower::cache`] for bodies of `kind`.
    fn cached(&self, kind: BodyKind) -> [Variable; 4] {
        // `boolean[]` shares the entry of `byte[]`.
        let group = if kind == BodyKind::Booleans {
            BodyKind::Bytes
        } else {
            kind
        };
        self.cache[group as usize]
    }

    /// Empties [`Lower::cache`]: in the entry block, and after anything
    /// that may have freed an object.
    fn forget_views(&mut self) {
        if self.cache.is_empty() {
            for _ in 0..=BodyKind::Refs as usize {
                let vars = [
                    self.b.declare_var(types::I32),
                    self.b.declare_var(self.ptr),
                    self.b.declare_var(types::I32),
                    self.b.declare_var(types::I32),
                ];
                self.cache.push(vars);
            }
        }
        let zero = self.int(0);
        let null = self.b.ins().iconst(self.ptr, 0);
        for [h, data, len, kind] in self.cache.clone() {
            self.b.def_var(h, zero);
            self.b.def_var(data, null);
            self.b.def_var(len, zero);
            self.b.def_var(kind, zero);
        }
    }

    /// Checks that handle `h` names a live object whose body is of kind
    /// `kind`, or for `byte[]` either `byte[]` or `boolean[]`, and that
    /// `index` is below its length; else leaves for the interpreter at
    /// `at`. Returns the body's address and the view's kind. The handle
    /// checked last for the kind needs only the index checked again.
    fn checked_body(&mut self, h: Value, kind: BodyKind, index: Value, at: u32) -> (Value, Value) {
        let [vh, vdata, vlen, vkind] = self.cached(kind);
        let last = self.b.use_var(vh);
        let hit = self.b.ins().icmp(IntCC::Equal, h, last);
        let miss = self.b.create_block();
        let join = self.b.create_block();
        self.b.ins().brif(hit, join, &[], miss, &[]);
        self.b.switch_to_block(miss);
        let view = self.view(h, at);
        let k = self.view_kind(view);
        let wrong = if kind == BodyKind::Bytes {
            let both = self.b.ins().band_imm_s(k, -2);
            self.b
                .ins()
                .icmp_imm_u(IntCC::NotEqual, both, BodyKind::Booleans as i64)
        } else {
            self.b.ins().icmp_imm_u(IntCC::NotEqual, k, kind as i64)
        };
        self.exit_if(wrong, at);
        let len = self.b.ins().load(types::I32, self.flags, view, VIEW_LEN);
        let data = self.b.ins().load(self.ptr, self.flags, view, VIEW_DATA);
        self.b.def_var(vh, h);
        self.b.def_var(vdata, data);
        self.b.def_var(vlen, len);
        self.b.def_var(vkind, k);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
        let (data, len, k) = (
            self.b.use_var(vdata),
            self.b.use_var(vlen),
            self.b.use_var(vkind),
        );
        let past = self
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
        self.exit_if(past, at);
        (data, k)
    }

    /// The address of element `index` of `elem`s from `data`.
    fn element(&mut self, data: Value, index: Value, elem: Elem) -> Value {
        let index = self.b.ins().uextend(self.ptr, index);
        let offset = self.b.ins().imul_imm_u(index, elem.bytes);
        self.b.ins().iadd(data, offset)
    }

    /// An array load at `at`: the array and the index on the stack.
    fn array_load(&mut self, elem: Elem, at: u32) {
        let len = self.stack.len();
        let arr = self.peek(len - 2, K::Ref);
        let index = self.peek(len - 1, K::Int);
        let (data, _) = self.checked_body(arr, elem.body, index, at);
        let addr = self.element(data, index, elem);
        let v = match (elem.mem, elem.signed) {
            (types::I8, _) => self.b.ins().sload8(types::I32, self.flags, addr, 0),
            (types::I16, true) => self.b.ins().sload16(types::I32, self.flags, addr, 0),
            (types::I16, false) => self.b.ins().uload16(types::I32, self.flags, addr, 0),
            (ty, _) => self.b.ins().load(ty, self.flags, addr, 0),
        };
        self.drop_slots(2);
        self.push(elem.k, v);
    }

    /// An array store at `at`: the array, the index and the value on the
    /// stack. `aastore` of a reference that is not `null` checks the
    /// element's class in the interpreter's path.
    fn array_store(&mut self, elem: Elem, at: u32) {
        let len = self.stack.len();
        let w = elem.k.slots();
        let v = self.peek(len - w, elem.k);
        let index = self.peek(len - w - 1, K::Int);
        let arr = self.peek(len - w - 2, K::Ref);
        if elem.body == BodyKind::Refs {
            let inline = self.b.create_block();
            let checked = self.b.create_block();
            let done = self.b.create_block();
            self.b.ins().brif(v, checked, &[], inline, &[]);
            self.b.switch_to_block(checked);
            self.step(at);
            self.b.ins().jump(done, &[]);
            self.b.switch_to_block(inline);
            let (data, _) = self.checked_body(arr, elem.body, index, at);
            let addr = self.element(data, index, elem);
            self.b.ins().store(self.flags, v, addr, 0);
            self.b.ins().jump(done, &[]);
            self.b.switch_to_block(done);
        } else {
            let (data, kind) = self.checked_body(arr, elem.body, index, at);
            let addr = self.element(data, index, elem);
            match elem.mem {
                types::I8 => {
                    // A `boolean[]` keeps the low bit (JVMS 6.5.bastore).
                    let bit = self.b.ins().band_imm_u(v, 1);
                    let boolean =
                        self.b
                            .ins()
                            .icmp_imm_u(IntCC::Equal, kind, BodyKind::Booleans as i64);
                    let v = self.b.ins().select(boolean, bit, v);
                    self.b.ins().istore8(self.flags, v, addr, 0);
                }
                types::I16 => {
                    self.b.ins().istore16(self.flags, v, addr, 0);
                }
                _ => {
                    self.b.ins().store(self.flags, v, addr, 0);
                }
            }
        }
        self.drop_slots(w + 2);
    }

    /// `arraylength` at `at`.
    fn array_length(&mut self, at: u32) {
        let len = self.stack.len();
        let arr = self.peek(len - 1, K::Ref);
        let view = self.view(arr, at);
        let kind = self.view_kind(view);
        // Every kind from `boolean[]` up is an array.
        let not_array =
            self.b
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, kind, BodyKind::Booleans as i64);
        self.exit_if(not_array, at);
        let n = self.b.ins().load(types::I32, self.flags, view, VIEW_LEN);
        self.drop_slots(1);
        self.push(K::Int, n);
    }

    /// The kind of the field that pool entry `index` names.
    fn field_kind(&self, index: u16) -> Result<K, Unfit> {
        let cp = &self.machine.pool.cp;
        let Some(Constant::FieldRef { .. }) = cp.get(index) else {
            return Err(Unfit::Refused);
        };
        let desc = cp.member_ref(index).map_err(|_| Unfit::Refused)?.descriptor;
        desc.bytes()
            .next()
            .and_then(Kind::from_tag)
            .and_then(K::of_kind)
            .ok_or(Unfit::Refused)
    }

    /// A call of `method`, a known target, at `at`, with `args` slots of
    /// arguments, `this` among them when `receiver`. An empty method is
    /// only counted. A target with compiled code that takes no monitor is
    /// called directly: at once when it had code when the caller compiled,
    /// else once the site's cell has its record. Any other call, and a
    /// direct one whose checks fail, goes through the `call` helper, as
    /// [`Lower::call_helper`] calls `step`.
    fn call_known(&mut self, method: MethodId, at: u32, args: usize, receiver: bool) {
        let methods: &MethodArena = self.machine.methods;
        let m: &Method = methods.method(method);
        if matches!(m.body, MethodBody::Empty) {
            self.call_empty(method, at, args, receiver);
            return;
        }
        self.spill();
        self.store_budget();
        let len = self.stack.len();
        let join = self.b.create_block();
        let helper = self.b.create_block();
        // The cell the helper fills, if the call has one.
        self.b.append_block_param(helper, types::I32);
        let known = enter::direct_record(m).map(enter::CallRecord::values);
        let later = matches!(m.body, MethodBody::Bytecode(_)) && !m.is_synchronized();
        let cell = (known.is_none() && later).then(|| {
            let c = self.next_site;
            self.next_site += 1;
            c
        });
        let cell_arg = self.int(cell.map_or(NO_CELL, |c| c as u32) as i32);
        let to_helper = [BlockArg::Value(cell_arg)];
        if receiver {
            // `null` goes to the helper, which counts the call and throws.
            let this = self.peek(len - args, K::Ref);
            let on = self.b.create_block();
            self.b.ins().brif(this, on, &[], helper, &to_helper);
            self.b.switch_to_block(on);
        }
        match (known, cell) {
            (Some((entry, id, max_locals, frame_slots)), _) => {
                self.direct += 1;
                let callee = Callee::Known {
                    entry,
                    method: id,
                    max_locals,
                    frame_slots,
                };
                self.direct_call(at, args, callee, helper, &to_helper, join);
            }
            (None, Some(c)) => {
                let addr = self
                    .b
                    .ins()
                    .iconst(self.ptr, (self.sites + c * CELL_BYTES) as i64);
                let record = self.b.ins().load(self.ptr, self.flags, addr, CELL_RECORD);
                let go = self.b.create_block();
                self.b.ins().brif(record, go, &[], helper, &to_helper);
                self.b.switch_to_block(go);
                self.direct_call(at, args, Callee::Record(record), helper, &to_helper, join);
            }
            (None, None) => {
                self.b.ins().jump(helper, &to_helper);
            }
        }
        self.b.switch_to_block(helper);
        let cell = self.b.block_params(helper)[0];
        let id = self.int(method.to_raw() as i32);
        self.call_through(at, len, id, cell, join);
        self.b.switch_to_block(join);
        self.reload_after_call();
    }

    /// A virtual or interface call at `at` of `args` slots, through the
    /// site's two cells, each for one class of receiver: a receiver whose
    /// view is a cell's goes to the method the cell keeps for it, directly
    /// once the cell has the method's record, else through the `call`
    /// helper; any other receiver to the `call_site` helper, which picks
    /// the method and keeps it.
    fn call_cached(&mut self, at: u32, args: usize) {
        let site = self.next_site;
        self.next_site += 2;
        self.spill();
        self.store_budget();
        let len = self.stack.len();
        let receiver = self.peek(len - args, K::Ref);
        let look = self.b.create_block();
        let second = self.b.create_block();
        let hit = self.b.create_block();
        let direct = self.b.create_block();
        let known = self.b.create_block();
        let slow = self.b.create_block();
        let join = self.b.create_block();
        // The cell's key, index and address.
        self.b.append_block_param(hit, types::I64);
        self.b.append_block_param(hit, types::I32);
        self.b.append_block_param(hit, self.ptr);
        // The method and the cell.
        self.b.append_block_param(known, types::I32);
        self.b.append_block_param(known, types::I32);

        let index = self.b.ins().iadd_imm_s(receiver, -1);
        let count = self
            .b
            .ins()
            .load(types::I32, self.flags, self.env, ENV_VIEWS_LEN);
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, index, count);
        self.b.ins().brif(inside, look, &[], slow, &[]);

        self.b.switch_to_block(look);
        let table = self.b.ins().load(self.ptr, self.flags, self.env, ENV_VIEWS);
        let i = self.b.ins().uextend(self.ptr, index);
        let offset = self.b.ins().imul_imm_u(i, i64::from(VIEW_BYTES));
        let view = self.b.ins().iadd(table, offset);
        let meta = self.b.ins().load(types::I32, self.flags, view, VIEW_META);
        let key = self.b.ins().iadd_imm_s(meta, 1);
        for (n, (block, miss)) in [(look, second), (second, slow)].into_iter().enumerate() {
            if n > 0 {
                self.b.switch_to_block(block);
            }
            let cell = site + n;
            let addr = self
                .b
                .ins()
                .iconst(self.ptr, (self.sites + cell * CELL_BYTES) as i64);
            let kept = self.b.ins().load(types::I64, self.flags, addr, CELL_KEY);
            let high = self.b.ins().ushr_imm_u(kept, 32);
            let want = self.b.ins().ireduce(types::I32, high);
            let same = self.b.ins().icmp(IntCC::Equal, want, key);
            let index = self.int(cell as i32);
            let to_hit = [
                BlockArg::Value(kept),
                BlockArg::Value(index),
                BlockArg::Value(addr),
            ];
            self.b.ins().brif(same, hit, &to_hit, miss, &[]);
        }

        self.b.switch_to_block(hit);
        let (kept, cell, addr) = {
            let p = self.b.block_params(hit);
            (p[0], p[1], p[2])
        };
        let method = self.b.ins().ireduce(types::I32, kept);
        let record = self.b.ins().load(self.ptr, self.flags, addr, CELL_RECORD);
        let to_known = [BlockArg::Value(method), BlockArg::Value(cell)];
        self.b.ins().brif(record, direct, &[], known, &to_known);

        self.b.switch_to_block(direct);
        self.direct_call(at, args, Callee::Record(record), known, &to_known, join);

        self.b.switch_to_block(known);
        let (method, cell) = (self.b.block_params(known)[0], self.b.block_params(known)[1]);
        self.call_through(at, len, method, cell, join);

        self.b.switch_to_block(slow);
        let sig = self.known_sig();
        let f = self.b.ins().iconst(
            self.ptr,
            (enter::call_site as *const ()).expose_provenance() as i64,
        );
        let pc = self.int(at as i32);
        let top = self.int((self.max_locals as usize + len) as i32);
        let first = self.int(site as i32);
        let call = self
            .b
            .ins()
            .call_indirect(sig, f, &[self.env, pc, top, first]);
        let status = self.b.inst_results(call)[0];
        self.leave_if(status, join);

        self.b.switch_to_block(join);
        self.reload_after_call();
    }

    /// A static or special call at `at` of `args` slots, `this` among them
    /// when `receiver`, whose target the caller did not know when it
    /// compiled: its entry was not resolved, or its class not initialized.
    /// The `call_step` helper runs it on the interpreter's path, which
    /// resolves, initializes and selects, and then gives the site's cell
    /// the target's record once compiled code may call it directly. From
    /// then on the call is direct.
    fn call_unknown(&mut self, at: u32, args: usize, receiver: bool) {
        let cell = self.next_site;
        self.next_site += 1;
        self.spill();
        self.store_budget();
        let len = self.stack.len();
        let join = self.b.create_block();
        let helper = self.b.create_block();
        if receiver {
            // `null` goes to the helper, which throws.
            let this = self.peek(len - args, K::Ref);
            let on = self.b.create_block();
            self.b.ins().brif(this, on, &[], helper, &[]);
            self.b.switch_to_block(on);
        }
        let addr = self
            .b
            .ins()
            .iconst(self.ptr, (self.sites + cell * CELL_BYTES) as i64);
        let record = self.b.ins().load(self.ptr, self.flags, addr, CELL_RECORD);
        let go = self.b.create_block();
        self.b.ins().brif(record, go, &[], helper, &[]);
        self.b.switch_to_block(go);
        self.direct_call(at, args, Callee::Record(record), helper, &[], join);

        self.b.switch_to_block(helper);
        let sig = self.known_sig();
        let f = self.b.ins().iconst(
            self.ptr,
            (enter::call_step as *const ()).expose_provenance() as i64,
        );
        let pc = self.int(at as i32);
        let top = self.int((self.max_locals as usize + len) as i32);
        let index = self.int(cell as i32);
        let call = self
            .b
            .ins()
            .call_indirect(sig, f, &[self.env, pc, top, index]);
        let status = self.b.inst_results(call)[0];
        self.leave_if(status, join);
        self.b.switch_to_block(join);
        self.reload_after_call();
    }

    /// A call of `method`, an empty method such as `Object.<init>`, at
    /// `at`, with `args` slots of arguments, `this` among them when
    /// `receiver`. It does nothing, so the call is only counted in the
    /// budget, with the safepoint at 0, as the interpreter counts it. Two
    /// cases go to the `call` helper, which runs the call as the
    /// interpreter does: a `null` receiver, which it throws for, and a
    /// heap that asked for a collection, which the interpreter's check
    /// after an empty method runs at once.
    fn call_empty(&mut self, method: MethodId, at: u32, args: usize, receiver: bool) {
        let len = self.stack.len();
        let join = self.b.create_block();
        let slow = self.b.create_block();
        self.b.set_cold_block(slow);
        if receiver {
            let this = self.peek(len - args, K::Ref);
            let on = self.b.create_block();
            self.b.ins().brif(this, on, &[], slow, &[]);
            self.b.switch_to_block(on);
        }
        let flag = self.env_word(ENV_GC_FLAG);
        let asked = self.b.ins().uload8(types::I32, self.flags, flag, 0);
        let count = self.b.create_block();
        self.b.ins().brif(asked, slow, &[], count, &[]);
        self.b.switch_to_block(count);
        let back = self.count_call(at, len);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(back);
        self.reload_after_call();
        self.b.ins().jump(join, &[]);

        self.b.switch_to_block(slow);
        self.spill();
        self.store_budget();
        let id = self.int(method.to_raw() as i32);
        let cell = self.int(NO_CELL as i32);
        let back = self.b.create_block();
        self.call_through(at, len, id, cell, back);
        self.b.switch_to_block(back);
        self.reload_after_call();
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    /// Counts the call at `at` in the budget, with `len` slots of stack:
    /// at 0 the stack is written back and the safepoint helper runs with
    /// the frame at the call, as the interpreter's invoke has it. The
    /// translation goes on in the block after the count. Returns the block
    /// the safepoint goes on in, after which what it may have changed is
    /// read again.
    fn count_call(&mut self, at: u32, len: usize) -> Block {
        let left = self.b.use_var(self.budget);
        let left = self.b.ins().iadd_imm_s(left, -1);
        self.b.def_var(self.budget, left);
        let on = self.b.create_block();
        let point = self.b.create_block();
        self.b.set_cold_block(point);
        self.b.ins().brif(left, on, &[], point, &[]);

        self.b.switch_to_block(point);
        self.spill();
        let full = self.int(YIELD_INTERVAL as i32);
        self.b.def_var(self.budget, full);
        self.store_budget();
        let sig = self.safepoint_sig();
        let helper = self.b.ins().iconst(
            self.ptr,
            (enter::safepoint as *const ()).expose_provenance() as i64,
        );
        let pc = self.int(at as i32 + 1);
        let top = self.int((self.max_locals as usize + len) as i32);
        let call = self
            .b
            .ins()
            .call_indirect(sig, helper, &[self.env, pc, top]);
        let status = self.b.inst_results(call)[0];
        let back = self.b.create_block();
        self.leave_if(status, back);
        self.b.switch_to_block(on);
        back
    }

    /// A direct call at `at` of `callee`, with `args` slots of arguments on
    /// the stack, which is written back, and the budget stored. With the
    /// host's stack below its limit, no room for one more frame in the
    /// thread's vector or within the frame limit, or the thread's slots
    /// ending before the callee's frame would, it goes to `slow` with
    /// `slow_args`, the helper's path, which takes the stack from the
    /// interpreter, grows the vector or the slots, or throws
    /// `StackOverflowError` at this call. Otherwise it counts the call in
    /// the budget, writes the caller's frame at the call, pushes the
    /// callee's frame as `push_frame` does, and calls the callee's
    /// function with the same record. Ends in `join`, or in the function's
    /// return when the call ends it.
    fn direct_call(
        &mut self,
        at: u32,
        args: usize,
        callee: Callee,
        slow: Block,
        slow_args: &[BlockArg],
        join: Block,
    ) {
        let ptr = self.ptr;
        let len = self.stack.len();
        let (entry, method, max_locals, frame_slots) = match callee {
            Callee::Known {
                entry,
                method,
                max_locals,
                frame_slots,
            } => (
                self.b.ins().iconst(ptr, entry as i64),
                self.int(method as i32),
                self.int(max_locals as i32),
                self.b.ins().iconst(ptr, i64::from(frame_slots)),
            ),
            Callee::Record(r) => {
                let entry = self.b.ins().load(ptr, self.flags, r, RECORD_ENTRY);
                let method = self.b.ins().load(types::I32, self.flags, r, RECORD_METHOD);
                let max_locals = self
                    .b
                    .ins()
                    .load(types::I32, self.flags, r, RECORD_MAX_LOCALS);
                let slots = self
                    .b
                    .ins()
                    .load(types::I32, self.flags, r, RECORD_FRAME_SLOTS);
                (entry, method, max_locals, self.b.ins().uextend(ptr, slots))
            }
        };
        let env = self.env;
        let sp = self.b.ins().get_stack_pointer(ptr);
        let limit = self.env_word(ENV_STACK_LIMIT);
        let low = self.b.ins().icmp(IntCC::UnsignedLessThan, sp, limit);
        let frames_len = self.env_word(ENV_FRAMES_LEN);
        let cap = self.env_word(ENV_FRAMES_CAP);
        let max = self.env_word(ENV_MAX_FRAMES);
        let room = self.b.ins().umin(cap, max);
        let full = self
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, frames_len, room);
        // The callee's frame starts at its arguments.
        let new_bp = self
            .b
            .ins()
            .iadd_imm_s(self.bp, i64::from(self.max_locals) + (len - args) as i64);
        let first = self.b.ins().uextend(ptr, new_bp);
        let end = self.b.ins().iadd(first, frame_slots);
        let slots = self.env_word(ENV_SLOTS_LEN);
        let short = self.b.ins().icmp(IntCC::UnsignedGreaterThan, end, slots);
        let bad = self.b.ins().bor(low, full);
        let bad = self.b.ins().bor(bad, short);
        let go = self.b.create_block();
        self.b.ins().brif(bad, slow, slow_args, go, &[]);

        self.b.switch_to_block(go);
        let back = self.count_call(at, len);
        let push = self.b.create_block();
        self.b.ins().jump(push, &[]);
        // A collection there moved no slot, and the frames are as they
        // were: only the budget is read again. The views are forgotten
        // after the call.
        self.b.switch_to_block(back);
        self.reload_budget();
        self.b.ins().jump(push, &[]);

        self.b.switch_to_block(push);
        let frames = self.env_word(ENV_FRAMES);
        let offset = self.b.ins().imul_imm_u(frames_len, FRAME_BYTES);
        let frame = self.b.ins().iadd(frames, offset);
        // The caller's frame, below the callee's: at the call, with its
        // stack ending where the arguments start, as `exec::call` leaves
        // it, for a trace and for the interpreter's return.
        let below = |field: i32| (i64::from(field) - FRAME_BYTES) as i32;
        let pc = self.int(at as i32 + 1);
        self.b.ins().store(self.flags, pc, frame, below(FRAME_PC));
        self.b
            .ins()
            .store(self.flags, new_bp, frame, below(FRAME_SP));
        let zero = self.int(0);
        let sp = self.b.ins().iadd(new_bp, max_locals);
        self.b.ins().store(self.flags, method, frame, FRAME_METHOD);
        self.b.ins().store(self.flags, zero, frame, FRAME_PC);
        self.b.ins().store(self.flags, new_bp, frame, FRAME_BP);
        self.b.ins().store(self.flags, sp, frame, FRAME_SP);
        self.b.ins().store(self.flags, zero, frame, FRAME_SYNC);
        self.b.ins().store(self.flags, zero, frame, FRAME_NATIVE);
        let pushed = self.b.ins().iadd_imm_s(frames_len, 1);
        self.b.ins().store(self.flags, pushed, env, ENV_FRAMES_LEN);
        self.store_budget();
        let sig = self.code_sig();
        let call = self.b.ins().call_indirect(sig, entry, &[env, new_bp, zero]);
        let status = self.b.inst_results(call)[0];
        let returned = self.b.create_block();
        let other = self.b.create_block();
        self.b.set_cold_block(other);
        self.b.ins().brif(status, other, &[], returned, &[]);

        // The callee returned, with its result in its first slots: its
        // frame is popped, as a return pops it.
        self.b.switch_to_block(returned);
        self.b
            .ins()
            .store(self.flags, frames_len, env, ENV_FRAMES_LEN);
        self.b.ins().jump(join, &[]);

        // It left for the interpreter, or threw: the helper finishes it.
        self.b.switch_to_block(other);
        let sig = self.finish_sig();
        let f = self.b.ins().iconst(
            ptr,
            (enter::finish_call as *const ()).expose_provenance() as i64,
        );
        let frames = self.b.ins().ireduce(types::I32, frames_len);
        let call = self.b.ins().call_indirect(sig, f, &[env, status, frames]);
        let status = self.b.inst_results(call)[0];
        self.leave_if(status, join);
    }

    /// The word of the record at `at`, an address or a count.
    fn env_word(&mut self, at: i32) -> Value {
        self.b.ins().load(self.ptr, self.flags, self.env, at)
    }

    /// The address of the compiled method's own frame, the last the record
    /// counts.
    fn own_frame(&mut self) -> Value {
        let frames = self.env_word(ENV_FRAMES);
        let count = self.env_word(ENV_FRAMES_LEN);
        let offset = self.b.ins().imul_imm_u(count, FRAME_BYTES);
        let offset = self.b.ins().iadd_imm_s(offset, -FRAME_BYTES);
        self.b.ins().iadd(frames, offset)
    }

    /// Calls the `call` helper for the call at `at`, with `len` slots of
    /// stack written back, of `method`, filling cell `cell`; then goes to
    /// `join`, unless the helper's status ends the function.
    fn call_through(&mut self, at: u32, len: usize, method: Value, cell: Value, join: Block) {
        let sig = self.call_sig();
        let f = self.b.ins().iconst(
            self.ptr,
            (enter::call as *const ()).expose_provenance() as i64,
        );
        let pc = self.int(at as i32);
        let top = self.int((self.max_locals as usize + len) as i32);
        let call = self
            .b
            .ins()
            .call_indirect(sig, f, &[self.env, pc, top, method, cell]);
        let status = self.b.inst_results(call)[0];
        self.leave_if(status, join);
    }

    /// Reads again what a call may have changed: the slots' address and
    /// the budget, and forgets the views, since a collection may have
    /// freed their objects.
    fn reload_after_call(&mut self) {
        self.reload_base();
        self.reload_budget();
        self.forget_views();
    }

    fn known_sig(&mut self) -> SigRef {
        if let Some(s) = self.known {
            return s;
        }
        let call_conv = self.b.func.signature.call_conv;
        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(self.ptr));
        sig.params.push(AbiParam::new(types::I32));
        sig.params.push(AbiParam::new(types::I32));
        sig.params.push(AbiParam::new(types::I32));
        sig.returns.push(AbiParam::new(types::I32));
        let s = self.b.import_signature(sig);
        self.known = Some(s);
        s
    }

    /// The `call` helper's signature: the record, the instruction, the
    /// stack's top, the method and the cell.
    fn call_sig(&mut self) -> SigRef {
        if let Some(s) = self.call {
            return s;
        }
        let call_conv = self.b.func.signature.call_conv;
        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(self.ptr));
        for _ in 0..4 {
            sig.params.push(AbiParam::new(types::I32));
        }
        sig.returns.push(AbiParam::new(types::I32));
        let s = self.b.import_signature(sig);
        self.call = Some(s);
        s
    }

    /// `finish_call`'s signature: the record, the callee's status and the
    /// frames up to the caller's.
    fn finish_sig(&mut self) -> SigRef {
        if let Some(s) = self.finish {
            return s;
        }
        let call_conv = self.b.func.signature.call_conv;
        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(self.ptr));
        sig.params.push(AbiParam::new(types::I32));
        sig.params.push(AbiParam::new(types::I32));
        sig.returns.push(AbiParam::new(types::I32));
        let s = self.b.import_signature(sig);
        self.finish = Some(s);
        s
    }

    /// The signature of every compiled method's function, this one's.
    fn code_sig(&mut self) -> SigRef {
        if let Some(s) = self.callee {
            return s;
        }
        let sig = self.b.func.signature.clone();
        let s = self.b.import_signature(sig);
        self.callee = Some(s);
        s
    }

    /// A call of method entry `index` at `at`, `static` or not: through
    /// the interpreter's call path, with the arguments in the slots where
    /// the callee's frame starts, and the result where its return leaves
    /// it. A known target is called without being selected again.
    fn invoke(&mut self, at: u32, insn: Insn, index: u16, receiver: bool) -> Result<(), Unfit> {
        let cp = &self.machine.pool.cp;
        let Some(Constant::MethodRef { .. } | Constant::InterfaceMethodRef { .. }) = cp.get(index)
        else {
            return Err(Unfit::Refused);
        };
        let desc = cp.member_ref(index).map_err(|_| Unfit::Refused)?.descriptor;
        let (params, ret) = crate::descriptor::method_shape(desc).ok_or(Unfit::Refused)?;
        let args = params + usize::from(receiver);
        if args > self.stack.len() {
            return Err(Unfit::Refused);
        }
        let machine = self.machine;
        match known_target(machine.pool, machine.state, machine.methods, insn) {
            Some(method) => self.call_known(method, at, args, receiver),
            None if matches!(insn, I::InvokeVirtual(_) | I::InvokeInterface(_)) => {
                self.call_cached(at, args);
            }
            None => self.call_unknown(at, args, receiver),
        }
        self.drop_slots(args);
        if let Some(k) = K::of_kind(ret) {
            self.take(k, at);
        }
        Ok(())
    }

    /// `checkcast` and `instanceof` of class entry `index` at `at`. `null`
    /// passes `checkcast` and is no instance. An object whose class is the
    /// one named, resolved already, is decided here; any other goes
    /// through the interpreter's path, which knows every class.
    fn cast(&mut self, at: u32, index: u16, check: bool) {
        let len = self.stack.len();
        let obj = self.peek(len - 1, K::Ref);
        let class = match self.resolved(index) {
            Some(&Resolved::Class(c)) if c.0 < NO_CLASS => Some(c),
            _ => None,
        };
        let done = self.b.create_block();
        let slow = self.b.create_block();
        let yes = self.b.create_block();
        let no = self.b.create_block();
        self.b.ins().brif(obj, slow, &[], no, &[]);
        if let Some(c) = class {
            // `slow` first checks the class from the view.
            let decided = self.b.create_block();
            self.b.switch_to_block(slow);
            let index = self.b.ins().iadd_imm_s(obj, -1);
            let table_len = self
                .b
                .ins()
                .load(types::I32, self.flags, self.env, ENV_VIEWS_LEN);
            let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, index, table_len);
            let full = self.b.create_block();
            self.b.ins().brif(inside, decided, &[], full, &[]);
            self.b.switch_to_block(decided);
            let table = self.b.ins().load(self.ptr, self.flags, self.env, ENV_VIEWS);
            let i = self.b.ins().uextend(self.ptr, index);
            let offset = self.b.ins().imul_imm_u(i, i64::from(VIEW_BYTES));
            let addr = self.b.ins().iadd(table, offset);
            let meta = self.b.ins().load(types::I32, self.flags, addr, VIEW_META);
            let own = self.b.ins().ushr_imm_u(meta, i64::from(KIND_BITS));
            let same = self.b.ins().icmp_imm_u(IntCC::Equal, own, i64::from(c.0));
            self.b.ins().brif(same, yes, &[], full, &[]);
            self.b.switch_to_block(full);
        } else {
            self.b.switch_to_block(slow);
        }
        // The interpreter's path decides, and throws for a failed cast.
        let before = self.stack.clone();
        self.step(at);
        if !check {
            // The answer goes to the variable of the slot the object was
            // in, as on the other two paths.
            self.drop_slots(1);
            self.take(K::Int, at);
            self.stack = before;
        }
        self.b.ins().jump(done, &[]);
        let result = if check {
            None
        } else {
            Some(self.var(self.stack_slot(len - 1), K::Int))
        };
        self.b.switch_to_block(yes);
        if let Some(r) = result {
            let one = self.int(1);
            self.b.def_var(r, one);
        }
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(no);
        if let Some(r) = result {
            let zero = self.int(0);
            self.b.def_var(r, zero);
        }
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
        if !check {
            self.drop_slots(1);
            self.stack.push(Entry::Value(K::Int));
        }
    }

    /// What pool entry `index` resolved to, if it has.
    fn resolved(&self, index: u16) -> Option<&'a Resolved> {
        self.machine.pool.cache.get(index as usize)?.get()
    }

    /// Reads value of kind `k` at `addr` with its tag checked; one of
    /// another kind leaves for the interpreter at `at`.
    fn read_value(&mut self, addr: Value, k: K, at: u32) -> Value {
        let tag = self.b.ins().uload8(types::I32, self.flags, addr, 0);
        let odd = self
            .b
            .ins()
            .icmp_imm_u(IntCC::NotEqual, tag, i64::from(k.tag()));
        self.exit_if(odd, at);
        self.b.ins().load(k.ty(), self.flags, addr, k.payload_at())
    }

    /// Writes value `v` of kind `k` at `addr`, with its tag.
    fn write_value(&mut self, addr: Value, k: K, v: Value) {
        let tag = self.b.ins().iconst(types::I8, i64::from(k.tag()));
        self.b.ins().store(self.flags, tag, addr, 0);
        self.b.ins().store(self.flags, v, addr, k.payload_at());
    }

    /// `getfield` and `putfield` of pool entry `index` at `at`. A field
    /// already resolved compiles to the access through the object's view;
    /// one not resolved yet goes through the interpreter's path.
    fn field(&mut self, at: u32, index: u16, get: bool) -> Result<(), Unfit> {
        let k = self.field_kind(index)?;
        let Some(&Resolved::Field(FieldRes::Instance { slot, .. })) = self.resolved(index) else {
            self.step(at);
            if get {
                self.drop_slots(1);
                self.take(k, at);
            } else {
                self.drop_slots(k.slots() + 1);
            }
            return Ok(());
        };
        let len = self.stack.len();
        let (obj, v) = if get {
            (self.peek(len - 1, K::Ref), None)
        } else {
            let w = k.slots();
            (self.peek(len - w - 1, K::Ref), Some(self.peek(len - w, k)))
        };
        let slot_index = self.int(slot as i32);
        let (data, _) = self.checked_body(obj, BodyKind::Fields, slot_index, at);
        let addr = self
            .b
            .ins()
            .iadd_imm_s(data, i64::from(slot) * i64::from(SLOT_BYTES));
        match v {
            None => {
                let v = self.read_value(addr, k, at);
                self.drop_slots(1);
                self.push(k, v);
            }
            Some(v) => {
                self.write_value(addr, k, v);
                self.drop_slots(k.slots() + 1);
            }
        }
        Ok(())
    }

    /// `getstatic` and `putstatic` of pool entry `index` at `at`. A static
    /// of a class that is initialized compiles to the access in place;
    /// any other goes through the interpreter's path, which initializes
    /// the class.
    fn static_field(&mut self, at: u32, index: u16, get: bool) -> Result<(), Unfit> {
        let k = self.field_kind(index)?;
        let ready = match self.resolved(index) {
            Some(&Resolved::Field(FieldRes::Static { class, index, .. })) => {
                (self.machine.state.classes.init.get(class.index()) == Some(&InitState::Done))
                    .then_some(index)
            }
            _ => None,
        };
        let Some(static_index) = ready else {
            self.step(at);
            if get {
                self.take(k, at);
            } else {
                self.drop_slots(k.slots());
            }
            return Ok(());
        };
        let len = self
            .b
            .ins()
            .load(types::I32, self.flags, self.env, ENV_STATICS_LEN);
        let past =
            self.b
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, len, i64::from(static_index));
        self.exit_if(past, at);
        let statics = self
            .b
            .ins()
            .load(self.ptr, self.flags, self.env, ENV_STATICS);
        let addr = self
            .b
            .ins()
            .iadd_imm_s(statics, i64::from(static_index) * i64::from(SLOT_BYTES));
        if get {
            let v = self.read_value(addr, k, at);
            self.push(k, v);
        } else {
            let v = self.pop(k);
            self.write_value(addr, k, v);
        }
        Ok(())
    }

    fn reload_base(&mut self) {
        let slots = self.b.ins().load(self.ptr, self.flags, self.env, ENV_SLOTS);
        let bp = self.b.ins().uextend(self.ptr, self.bp);
        let offset = self.b.ins().imul_imm_u(bp, i64::from(SLOT_BYTES));
        let base = self.b.ins().iadd(slots, offset);
        self.b.def_var(self.base, base);
    }

    fn safepoint_sig(&mut self) -> SigRef {
        if let Some(s) = self.safepoint {
            return s;
        }
        let call_conv = self.b.func.signature.call_conv;
        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(self.ptr));
        sig.params.push(AbiParam::new(types::I32));
        sig.params.push(AbiParam::new(types::I32));
        sig.returns.push(AbiParam::new(types::I32));
        let s = self.b.import_signature(sig);
        self.safepoint = Some(s);
        s
    }

    fn rem_sig(&mut self, ty: Type) -> SigRef {
        let cached = if ty == types::F32 {
            self.frem
        } else {
            self.drem
        };
        if let Some(s) = cached {
            return s;
        }
        let call_conv = self.b.func.signature.call_conv;
        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(ty));
        sig.params.push(AbiParam::new(ty));
        sig.returns.push(AbiParam::new(ty));
        let s = self.b.import_signature(sig);
        if ty == types::F32 {
            self.frem = Some(s);
        } else {
            self.drem = Some(s);
        }
        s
    }

    /// A conditional branch from `at` to `to` when `cond` holds; the
    /// translation goes on in the block after it.
    fn branch_if(&mut self, cond: Value, at: u32, to: u32) {
        let next = self.b.create_block();
        let taken = self.edge(at, to);
        self.b.ins().brif(cond, taken, &[], next, &[]);
        self.fill_edges();
        self.b.switch_to_block(next);
    }

    // The function.

    /// The entry block: the frame's address and the budget, then the
    /// start of the method or one of its loops, as `entry` says.
    fn prologue(&mut self, headers: &[u32]) -> Result<(), Unfit> {
        self.reload_base();
        self.forget_views();
        let budget = self
            .b
            .ins()
            .load(types::I32, self.flags, self.env, ENV_BUDGET);
        self.b.def_var(self.budget, budget);
        let entry = self.b.block_params(self.entry)[2];
        let start = self.b.create_block();
        let loops: Vec<Block> = headers.iter().map(|_| self.b.create_block()).collect();
        let dfg = &mut self.b.func.dfg;
        let default = dfg.block_call(start, &[]);
        let mut table = vec![dfg.block_call(start, &[])];
        table.extend(loops.iter().map(|&l| dfg.block_call(l, &[])));
        let jt = self
            .b
            .create_jump_table(JumpTableData::new(default, &table));
        self.b.ins().br_table(entry, jt);

        // The method's start: `this` and the parameters from their slots.
        // The other locals are `Void`, as `push_frame` leaves them: a
        // direct call pushes the frame without touching them, and nothing
        // looks at them before this.
        self.b.switch_to_block(start);
        let initial: Vec<Slot> = self.kinds.initial().to_vec();
        self.load_locals(&initial);
        for n in initial.len() as u32..self.max_locals {
            self.write_void(n);
        }
        let first = self.block(0);
        self.b.ins().jump(first, &[]);

        // A loop's header: every local and stack value of its frame.
        for (&header, &block) in headers.iter().zip(&loops) {
            self.b.switch_to_block(block);
            let (locals, stack) = self.kinds.at(header).ok_or(Unfit::Refused)?;
            let (locals, stack) = (locals.to_vec(), stack.to_vec());
            self.load_locals(&locals);
            self.set_stack(&stack)?;
            for j in 0..self.stack.len() {
                if let Entry::Value(k) = self.stack[j] {
                    let slot = self.stack_slot(j);
                    let v = self.read_slot(slot, k);
                    let var = self.var(slot, k);
                    self.b.def_var(var, v);
                }
            }
            let target = self.block(header);
            self.b.ins().jump(target, &[]);
        }
        Ok(())
    }

    fn load_locals(&mut self, locals: &[Slot]) {
        for (n, &s) in locals.iter().enumerate() {
            if let Some(k) = K::of(s) {
                let n = n as u32;
                let v = self.read_slot(n, k);
                let var = self.var(n, k);
                self.b.def_var(var, v);
            }
        }
    }

    /// Every instruction in order, from block to block.
    fn body(&mut self) -> Result<(), Unfit> {
        let kinds = self.kinds;
        let mut live = false;
        for i in 0..self.code.insns.len() {
            let at = i as u32;
            let frame = kinds.at(at);
            if at == 0 || frame.is_some() {
                let block = self.block(at);
                if live {
                    self.b.ins().jump(block, &[]);
                }
                self.b.switch_to_block(block);
                match frame {
                    Some((_, stack)) => self.set_stack(stack)?,
                    None => self.stack.clear(),
                }
                live = true;
            }
            if live {
                live = self.insn(at)?;
            }
        }
        if live {
            return Err(Unfit::Refused);
        }
        Ok(())
    }

    /// Translates instruction `at`. Returns whether control goes on to
    /// the next one.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per instruction, as the interpreter has them"
    )]
    fn insn(&mut self, at: u32) -> Result<bool, Unfit> {
        use Insn as I;
        let insn = self.code.insns[at as usize].plain();
        match insn {
            I::Nop => {}
            I::AconstNull => {
                let v = self.int(0);
                self.push(K::Ref, v);
            }
            I::Iconst(c) => {
                let v = self.int(c);
                self.push(K::Int, v);
            }
            I::Lconst(c) => {
                let v = self.b.ins().iconst(types::I64, c);
                self.push(K::Long, v);
            }
            I::Fconst(c) => {
                let v = self.b.ins().f32const(Ieee32::with_bits(c.to_bits()));
                self.push(K::Float, v);
            }
            I::Dconst(c) => {
                let v = self.b.ins().f64const(Ieee64::with_bits(c.to_bits()));
                self.push(K::Double, v);
            }
            I::Load(n) => self.load_local(n, K::Ref),
            I::ILoad(n) => self.load_local(n, K::Int),
            I::LLoad(n) => self.load_local(n, K::Long),
            I::FLoad(n) => self.load_local(n, K::Float),
            I::DLoad(n) => self.load_local(n, K::Double),
            I::Store(n) => self.store_local(n, K::Ref),
            I::IStore(n) => self.store_local(n, K::Int),
            I::LStore(n) => self.store_local(n, K::Long),
            I::FStore(n) => self.store_local(n, K::Float),
            I::DStore(n) => self.store_local(n, K::Double),
            I::Iinc(n, d) => {
                let var = self.var(u32::from(n), K::Int);
                let v = self.b.use_var(var);
                let d = self.int(i32::from(d));
                let v = self.b.ins().iadd(v, d);
                self.set_local(n, K::Int, v);
            }

            I::Pop => self.shuffle(1, &[]),
            I::Pop2 => self.shuffle(2, &[]),
            // `from` counts down from the top: 1 is the top slot.
            I::Dup => self.shuffle(1, &[1, 1]),
            I::DupX1 => self.shuffle(2, &[1, 2, 1]),
            I::DupX2 => self.shuffle(3, &[1, 3, 2, 1]),
            I::Dup2 => self.shuffle(2, &[2, 1, 2, 1]),
            I::Dup2X1 => self.shuffle(3, &[2, 1, 3, 2, 1]),
            I::Dup2X2 => self.shuffle(4, &[2, 1, 4, 3, 2, 1]),
            I::Swap => self.shuffle(2, &[1, 2]),

            I::Iadd => self.binary(K::Int, |b, x, y| b.ins().iadd(x, y)),
            I::Isub => self.binary(K::Int, |b, x, y| b.ins().isub(x, y)),
            I::Imul => self.binary(K::Int, |b, x, y| b.ins().imul(x, y)),
            I::Iand => self.binary(K::Int, |b, x, y| b.ins().band(x, y)),
            I::Ior => self.binary(K::Int, |b, x, y| b.ins().bor(x, y)),
            I::Ixor => self.binary(K::Int, |b, x, y| b.ins().bxor(x, y)),
            I::Ishl => self.binary(K::Int, |b, x, y| b.ins().ishl(x, y)),
            I::Ishr => self.binary(K::Int, |b, x, y| b.ins().sshr(x, y)),
            I::Iushr => self.binary(K::Int, |b, x, y| b.ins().ushr(x, y)),
            I::Ladd => self.binary(K::Long, |b, x, y| b.ins().iadd(x, y)),
            I::Lsub => self.binary(K::Long, |b, x, y| b.ins().isub(x, y)),
            I::Lmul => self.binary(K::Long, |b, x, y| b.ins().imul(x, y)),
            I::Land => self.binary(K::Long, |b, x, y| b.ins().band(x, y)),
            I::Lor => self.binary(K::Long, |b, x, y| b.ins().bor(x, y)),
            I::Lxor => self.binary(K::Long, |b, x, y| b.ins().bxor(x, y)),
            I::Lshl | I::Lshr | I::Lushr => {
                // Cranelift masks a shift's count to the width, as Java
                // does.
                let n = self.pop(K::Int);
                let x = self.pop(K::Long);
                let v = match insn {
                    I::Lshl => self.b.ins().ishl(x, n),
                    I::Lshr => self.b.ins().sshr(x, n),
                    _ => self.b.ins().ushr(x, n),
                };
                self.push(K::Long, v);
            }
            I::Fadd => self.binary(K::Float, |b, x, y| b.ins().fadd(x, y)),
            I::Fsub => self.binary(K::Float, |b, x, y| b.ins().fsub(x, y)),
            I::Fmul => self.binary(K::Float, |b, x, y| b.ins().fmul(x, y)),
            I::Fdiv => self.binary(K::Float, |b, x, y| b.ins().fdiv(x, y)),
            I::Dadd => self.binary(K::Double, |b, x, y| b.ins().fadd(x, y)),
            I::Dsub => self.binary(K::Double, |b, x, y| b.ins().fsub(x, y)),
            I::Dmul => self.binary(K::Double, |b, x, y| b.ins().fmul(x, y)),
            I::Ddiv => self.binary(K::Double, |b, x, y| b.ins().fdiv(x, y)),
            I::Frem | I::Drem => {
                let k = if insn == I::Frem { K::Float } else { K::Double };
                let y = self.pop(k);
                let x = self.pop(k);
                let sig = self.rem_sig(k.ty());
                let f = if k == K::Float {
                    (enter::frem as *const ()).expose_provenance()
                } else {
                    (enter::drem as *const ()).expose_provenance()
                };
                let f = self.b.ins().iconst(self.ptr, f as i64);
                let call = self.b.ins().call_indirect(sig, f, &[x, y]);
                let v = self.b.inst_results(call)[0];
                self.push(k, v);
            }
            I::Idiv | I::Irem | I::Ldiv | I::Lrem => self.divide(at, insn),
            I::Ineg => self.unary(K::Int, K::Int, |b, x| b.ins().ineg(x)),
            I::Lneg => self.unary(K::Long, K::Long, |b, x| b.ins().ineg(x)),
            I::Fneg => self.unary(K::Float, K::Float, |b, x| b.ins().fneg(x)),
            I::Dneg => self.unary(K::Double, K::Double, |b, x| b.ins().fneg(x)),
            I::I2l => self.unary(K::Int, K::Long, |b, x| b.ins().sextend(types::I64, x)),
            I::I2f => self.unary(K::Int, K::Float, |b, x| {
                b.ins().fcvt_from_sint(types::F32, x)
            }),
            I::I2d => self.unary(K::Int, K::Double, |b, x| {
                b.ins().fcvt_from_sint(types::F64, x)
            }),
            I::L2i => self.unary(K::Long, K::Int, |b, x| b.ins().ireduce(types::I32, x)),
            I::L2f => self.unary(K::Long, K::Float, |b, x| {
                b.ins().fcvt_from_sint(types::F32, x)
            }),
            I::L2d => self.unary(K::Long, K::Double, |b, x| {
                b.ins().fcvt_from_sint(types::F64, x)
            }),
            // Saturating, with NaN as 0: Java's rule.
            I::F2i => self.unary(K::Float, K::Int, |b, x| {
                b.ins().fcvt_to_sint_sat(types::I32, x)
            }),
            I::F2l => self.unary(K::Float, K::Long, |b, x| {
                b.ins().fcvt_to_sint_sat(types::I64, x)
            }),
            I::F2d => self.unary(K::Float, K::Double, |b, x| b.ins().fpromote(types::F64, x)),
            I::D2i => self.unary(K::Double, K::Int, |b, x| {
                b.ins().fcvt_to_sint_sat(types::I32, x)
            }),
            I::D2l => self.unary(K::Double, K::Long, |b, x| {
                b.ins().fcvt_to_sint_sat(types::I64, x)
            }),
            I::D2f => self.unary(K::Double, K::Float, |b, x| b.ins().fdemote(types::F32, x)),
            I::I2b => self.unary(K::Int, K::Int, |b, x| {
                let x = b.ins().ireduce(types::I8, x);
                b.ins().sextend(types::I32, x)
            }),
            I::I2c => self.unary(K::Int, K::Int, |b, x| {
                let x = b.ins().ireduce(types::I16, x);
                b.ins().uextend(types::I32, x)
            }),
            I::I2s => self.unary(K::Int, K::Int, |b, x| {
                let x = b.ins().ireduce(types::I16, x);
                b.ins().sextend(types::I32, x)
            }),
            I::Lcmp => {
                let y = self.pop(K::Long);
                let x = self.pop(K::Long);
                let gt = self.b.ins().icmp(IntCC::SignedGreaterThan, x, y);
                let lt = self.b.ins().icmp(IntCC::SignedLessThan, x, y);
                let gt = self.b.ins().uextend(types::I32, gt);
                let lt = self.b.ins().uextend(types::I32, lt);
                let v = self.b.ins().isub(gt, lt);
                self.push(K::Int, v);
            }
            I::Fcmpl | I::Fcmpg | I::Dcmpl | I::Dcmpg => {
                let k = if matches!(insn, I::Fcmpl | I::Fcmpg) {
                    K::Float
                } else {
                    K::Double
                };
                let nan = if matches!(insn, I::Fcmpl | I::Dcmpl) {
                    -1
                } else {
                    1
                };
                let y = self.pop(k);
                let x = self.pop(k);
                let v = self.compare(x, y, nan);
                self.push(K::Int, v);
            }

            I::Ifeq(t) | I::Ifne(t) | I::Iflt(t) | I::Ifge(t) | I::Ifgt(t) | I::Ifle(t) => {
                let x = self.pop(K::Int);
                let zero = self.int(0);
                let cc = match insn {
                    I::Ifeq(_) => IntCC::Equal,
                    I::Ifne(_) => IntCC::NotEqual,
                    I::Iflt(_) => IntCC::SignedLessThan,
                    I::Ifge(_) => IntCC::SignedGreaterThanOrEqual,
                    I::Ifgt(_) => IntCC::SignedGreaterThan,
                    _ => IntCC::SignedLessThanOrEqual,
                };
                let c = self.b.ins().icmp(cc, x, zero);
                self.branch_if(c, at, t);
            }
            I::IfIcmpeq(t)
            | I::IfIcmpne(t)
            | I::IfIcmplt(t)
            | I::IfIcmpge(t)
            | I::IfIcmpgt(t)
            | I::IfIcmple(t) => {
                let y = self.pop(K::Int);
                let x = self.pop(K::Int);
                let cc = match insn {
                    I::IfIcmpeq(_) => IntCC::Equal,
                    I::IfIcmpne(_) => IntCC::NotEqual,
                    I::IfIcmplt(_) => IntCC::SignedLessThan,
                    I::IfIcmpge(_) => IntCC::SignedGreaterThanOrEqual,
                    I::IfIcmpgt(_) => IntCC::SignedGreaterThan,
                    _ => IntCC::SignedLessThanOrEqual,
                };
                let c = self.b.ins().icmp(cc, x, y);
                self.branch_if(c, at, t);
            }
            I::IfAcmpeq(t) | I::IfAcmpne(t) => {
                let y = self.pop(K::Ref);
                let x = self.pop(K::Ref);
                let cc = if matches!(insn, I::IfAcmpeq(_)) {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let c = self.b.ins().icmp(cc, x, y);
                self.branch_if(c, at, t);
            }
            I::IfNull(t) | I::IfNonNull(t) => {
                let x = self.pop(K::Ref);
                let zero = self.int(0);
                let cc = if matches!(insn, I::IfNull(_)) {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let c = self.b.ins().icmp(cc, x, zero);
                self.branch_if(c, at, t);
            }
            I::Goto(t) => {
                let to = self.edge(at, t);
                self.b.ins().jump(to, &[]);
                self.fill_edges();
                return Ok(false);
            }
            I::TableSwitch(n) | I::LookupSwitch(n) => {
                self.switch(at, n)?;
                self.fill_edges();
                return Ok(false);
            }
            I::Return => {
                self.ret(None);
                return Ok(false);
            }
            I::Return1 | I::Return2 => {
                let k = match self.stack.last() {
                    Some(Entry::Value(k)) => *k,
                    Some(Entry::Second) => match self.stack.get(self.stack.len().wrapping_sub(2)) {
                        Some(Entry::Value(k)) => *k,
                        _ => return Err(Unfit::Refused),
                    },
                    None => return Err(Unfit::Refused),
                };
                self.ret(Some(k));
                return Ok(false);
            }

            I::Iaload
            | I::Laload
            | I::Faload
            | I::Daload
            | I::Aaload
            | I::Baload
            | I::Caload
            | I::Saload => {
                let elem = Elem::of(insn).ok_or(Unfit::Refused)?;
                self.array_load(elem, at);
            }
            I::Iastore
            | I::Lastore
            | I::Fastore
            | I::Dastore
            | I::Aastore
            | I::Bastore
            | I::Castore
            | I::Sastore => {
                let elem = Elem::of(insn).ok_or(Unfit::Refused)?;
                self.array_store(elem, at);
            }
            I::ArrayLength => self.array_length(at),
            I::GetField(i) => self.field(at, i, true)?,
            I::PutField(i) => self.field(at, i, false)?,
            I::GetStatic(i) => self.static_field(at, i, true)?,
            I::PutStatic(i) => self.static_field(at, i, false)?,
            I::InvokeStatic(i) => self.invoke(at, insn, i, false)?,
            I::InvokeVirtual(i) | I::InvokeSpecial(i) | I::InvokeInterface(i) => {
                self.invoke(at, insn, i, true)?;
            }
            I::LdcString(i) => match self.resolved(i) {
                // An interned string lives as long as the machine.
                Some(&Resolved::String(s)) => {
                    let v = self.int(s.to_raw() as i32);
                    self.push(K::Ref, v);
                }
                _ => {
                    self.step(at);
                    self.take(K::Ref, at);
                }
            },
            I::LdcClass(_) => {
                self.step(at);
                self.take(K::Ref, at);
            }
            I::New(i) => self.new_object(at, i),
            I::NewArray(atype) => self.new_array(at, u32::from(atype), 0),
            I::ANewArray(i) => match self.resolved(i) {
                // The helper finds the array class, once one is made.
                Some(&Resolved::Class(elem)) => self.new_array(at, 0, elem.0),
                _ => {
                    self.step(at);
                    self.drop_slots(1);
                    self.take(K::Ref, at);
                }
            },
            I::MultiANewArray(_, dims) => {
                if usize::from(dims) > self.stack.len() {
                    return Err(Unfit::Refused);
                }
                self.step(at);
                self.drop_slots(usize::from(dims));
                self.take(K::Ref, at);
            }
            I::CheckCast(i) => self.cast(at, i, true),
            I::InstanceOf(i) => self.cast(at, i, false),
            I::MonitorEnter | I::MonitorExit => {
                self.step(at);
                self.drop_slots(1);
            }
            I::Athrow => {
                // The helper always throws, and its status, THROWN or
                // PANICKED, is the function's.
                self.spill();
                self.store_budget();
                let sig = self.safepoint_sig();
                let helper = self.b.ins().iconst(
                    self.ptr,
                    (enter::step as *const ()).expose_provenance() as i64,
                );
                let pc = self.int(at as i32);
                let top = self.int((self.max_locals as usize + self.stack.len()) as i32);
                let call = self
                    .b
                    .ins()
                    .call_indirect(sig, helper, &[self.env, pc, top]);
                let status = self.b.inst_results(call)[0];
                let leave = self.leave();
                self.b.ins().jump(leave, &[BlockArg::Value(status)]);
                return Ok(false);
            }

            // What the type check refuses, `jsr`, `ret` and what FastEmu
            // does not run: the interpreter takes it.
            _ => {
                self.exit(at);
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn binary(&mut self, k: K, op: impl FnOnce(&mut FunctionBuilder<'b>, Value, Value) -> Value) {
        let y = self.pop(k);
        let x = self.pop(k);
        let v = op(&mut self.b, x, y);
        self.push(k, v);
    }

    fn unary(&mut self, from: K, to: K, op: impl FnOnce(&mut FunctionBuilder<'b>, Value) -> Value) {
        let x = self.pop(from);
        let v = op(&mut self.b, x);
        self.push(to, v);
    }

    /// `fcmpl`, `fcmpg`, `dcmpl` and `dcmpg`: 1, 0 or -1, and `nan` when
    /// either is NaN.
    fn compare(&mut self, x: Value, y: Value, nan: i32) -> Value {
        let gt = self.b.ins().fcmp(FloatCC::GreaterThan, x, y);
        let eq = self.b.ins().fcmp(FloatCC::Equal, x, y);
        let lt = self.b.ins().fcmp(FloatCC::LessThan, x, y);
        let one = self.int(1);
        let zero = self.int(0);
        let minus = self.int(-1);
        let nan = self.int(nan);
        let v = self.b.ins().select(lt, minus, nan);
        let v = self.b.ins().select(eq, zero, v);
        self.b.ins().select(gt, one, v)
    }

    /// `idiv`, `irem`, `ldiv` and `lrem`. A zero divisor leaves for the
    /// interpreter, which throws. A divisor of -1 negates, or gives 0, so
    /// Cranelift's division never traps.
    fn divide(&mut self, at: u32, insn: Insn) {
        let k = if matches!(insn, Insn::Idiv | Insn::Irem) {
            K::Int
        } else {
            K::Long
        };
        let ty = k.ty();
        // Look at the divisor without taking it, so an exit leaves the
        // stack whole.
        let top = self.stack.len() - if k.wide() { 2 } else { 1 };
        let var = self.var(self.stack_slot(top), k);
        let y = self.b.use_var(var);
        let zero = self.b.ins().iconst(ty, 0);
        let is_zero = self.b.ins().icmp(IntCC::Equal, y, zero);
        self.exit_if(is_zero, at);
        let y = self.pop(k);
        let x = self.pop(k);
        let minus = self.b.ins().iconst(
            ty,
            if ty == types::I32 {
                i64::from(u32::MAX)
            } else {
                -1
            },
        );
        let is_minus = self.b.ins().icmp(IntCC::Equal, y, minus);
        let one = self.b.ins().iconst(ty, 1);
        let divisor = self.b.ins().select(is_minus, one, y);
        let v = if matches!(insn, Insn::Idiv | Insn::Ldiv) {
            let q = self.b.ins().sdiv(x, divisor);
            let negated = self.b.ins().ineg(x);
            self.b.ins().select(is_minus, negated, q)
        } else {
            let r = self.b.ins().srem(x, divisor);
            let zero = self.b.ins().iconst(ty, 0);
            self.b.ins().select(is_minus, zero, r)
        };
        self.push(k, v);
    }

    /// `tableswitch` and `lookupswitch` at `at`.
    fn switch(&mut self, at: u32, n: u32) -> Result<(), Unfit> {
        let key = self.pop(K::Int);
        let switch = self.code.switches.get(n as usize).ok_or(Unfit::Refused)?;
        match switch {
            Switch::Table {
                low,
                targets,
                default,
            } => {
                let low = self.int(*low);
                let index = self.b.ins().isub(key, low);
                let default = self.edge(at, *default);
                let edges: Vec<Block> = targets.iter().map(|&t| self.edge(at, t)).collect();
                let dfg = &mut self.b.func.dfg;
                let default = dfg.block_call(default, &[]);
                let table: Vec<_> = edges.iter().map(|&e| dfg.block_call(e, &[])).collect();
                let jt = self
                    .b
                    .create_jump_table(JumpTableData::new(default, &table));
                // An index past the table, or a key below `low`, which
                // wraps to one, goes to the default.
                self.b.ins().br_table(index, jt);
            }
            Switch::Lookup {
                keys,
                targets,
                default,
            } => {
                let cases: Vec<(i32, Block)> = keys
                    .iter()
                    .zip(targets.iter())
                    .map(|(&k, &t)| (k, self.edge(at, t)))
                    .collect();
                let default = self.edge(at, *default);
                self.search(key, &cases, default);
            }
        }
        Ok(())
    }

    /// Jumps to the block of the case whose key is `key`, else to
    /// `default`. The keys increase, so it halves them.
    fn search(&mut self, key: Value, cases: &[(i32, Block)], default: Block) {
        if cases.len() <= 4 {
            for &(k, block) in cases {
                let next = self.b.create_block();
                let c = self.int(k);
                let same = self.b.ins().icmp(IntCC::Equal, key, c);
                self.b.ins().brif(same, block, &[], next, &[]);
                self.b.switch_to_block(next);
            }
            self.b.ins().jump(default, &[]);
            return;
        }
        let (low, high) = cases.split_at(cases.len() / 2);
        let pivot = self.int(high[0].0);
        let below = self.b.ins().icmp(IntCC::SignedLessThan, key, pivot);
        let (left, right) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(below, left, &[], right, &[]);
        self.b.switch_to_block(left);
        self.search(key, low, default);
        self.b.switch_to_block(right);
        self.search(key, high, default);
    }
}

// Allocation: `new`, `newarray` and `anewarray` make their object through
// a helper that does only what the interpreter does when it allocates at
// once, and leave anything more to `step`.
impl Lower<'_, '_> {
    /// `new` of class entry `index` at `at`. A class initialized when the
    /// method compiled, which has instances, makes its object through the
    /// `alloc_object` helper, with its id and bytes fixed here. Any other
    /// runs through `step`, which initializes the class or throws.
    fn new_object(&mut self, at: u32, index: u16) {
        let classes = &self.machine.state.classes;
        let fast = match self.resolved(index) {
            Some(&Resolved::Class(c)) if classes.init.get(c.index()) == Some(&InitState::Done) => {
                crate::interp::exec::instance_bytes(classes.get(c))
                    .and_then(|bytes| u32::try_from(bytes).ok())
                    .map(|bytes| (c.0, bytes))
            }
            _ => None,
        };
        let Some((class, bytes)) = fast else {
            self.step(at);
            self.take(K::Ref, at);
            return;
        };
        let class = self.int(class as i32);
        let bytes = self.int(bytes as i32);
        let f = (enter::alloc_object as *const ()).expose_provenance();
        self.alloc(at, f, &[class, bytes], 0);
    }

    /// `newarray` of type code `atype`, or with `atype` 0 `anewarray` of
    /// elements of class `elem`, at `at`, with the length on the stack.
    /// The `alloc_array` helper makes the array; a negative length, an
    /// array class not made yet, and a collection go through `step`.
    fn new_array(&mut self, at: u32, atype: u32, elem: u32) {
        let len = self.stack.len();
        let count = self.peek(len - 1, K::Int);
        let atype = self.int(atype as i32);
        let elem = self.int(elem as i32);
        let f = (enter::alloc_array as *const ()).expose_provenance();
        self.alloc(at, f, &[atype, elem, count], 1);
    }

    /// Calls allocation helper `f` for instruction `at` with the record and
    /// `args`, and puts the handle it returns in place of the `operands`
    /// slots on top of the stack. Nothing is written back first, since the
    /// helper cannot collect or throw, and the views checked stay valid,
    /// since it frees nothing. A handle of 0 runs the instruction through
    /// `step`, which collects, throws or allocates on the interpreter's
    /// path; a panic, in the high half, ends the function.
    fn alloc(&mut self, at: u32, f: usize, args: &[Value], operands: usize) {
        let call_conv = self.b.func.signature.call_conv;
        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(self.ptr));
        sig.params
            .extend(args.iter().map(|_| AbiParam::new(types::I32)));
        sig.returns.push(AbiParam::new(types::I64));
        let sig = self.b.import_signature(sig);
        let helper = self.b.ins().iconst(self.ptr, f as i64);
        let mut params = vec![self.env];
        params.extend_from_slice(args);
        let call = self.b.ins().call_indirect(sig, helper, &params);
        let made = self.b.inst_results(call)[0];
        let handle = self.b.ins().ireduce(types::I32, made);
        let fast = self.b.create_block();
        let slow = self.b.create_block();
        let stepped = self.b.create_block();
        let panicked = self.b.create_block();
        let join = self.b.create_block();
        self.b.set_cold_block(slow);
        self.b.set_cold_block(stepped);
        self.b.set_cold_block(panicked);
        self.b.ins().brif(handle, fast, &[], slow, &[]);

        let before = self.stack.clone();
        self.b.switch_to_block(fast);
        self.drop_slots(operands);
        self.push(K::Ref, handle);
        self.b.ins().jump(join, &[]);

        self.stack = before;
        self.b.switch_to_block(slow);
        let high = self.b.ins().ushr_imm_u(made, 32);
        let status = self.b.ins().ireduce(types::I32, high);
        self.b.ins().brif(status, panicked, &[], stepped, &[]);

        self.b.switch_to_block(panicked);
        self.store_budget();
        let leave = self.leave();
        self.b.ins().jump(leave, &[BlockArg::Value(status)]);

        self.b.switch_to_block(stepped);
        self.step(at);
        self.drop_slots(operands);
        self.take(K::Ref, at);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }
}
