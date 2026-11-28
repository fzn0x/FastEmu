//! The type check, which decides which methods may compile to machine
//! code.
//!
//! The interpreter's slots carry the type of the value they hold. Compiled
//! code keeps values in registers without one, so before a method
//! compiles, FastEmu must know which kind of value each local and each
//! operand stack entry holds at each instruction. The class file says so
//! in the method's stack map, and the check proves the code keeps to it.
//! It checks kinds, not classes: `int`, `float`, `long`, `double` and
//! reference. It loads no class.
//!
//! A method the check refuses stays interpreted, and the refusal says why.
//! The check never throws and never changes what the interpreter does: it
//! only reads the method.

mod frames;
mod kinds;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

use crate::classfile::{ClassFile, CodeAttr, ConstantPool, access};
use crate::descriptor::{Kind, field_len, method_shape};
use crate::interp::{Code, Insn};

/// What one local slot or one operand stack value holds, as the check
/// sees it. A `boolean`, `byte`, `char` or `short` is an `Int`. Every
/// reference is a `Ref`, whatever its class, `null` and objects not yet
/// initialized among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// Nothing that may be read: a local not written yet, or one whose
    /// kinds differ on the paths that reach it.
    Top,
    Int,
    Float,
    /// A `long`. In the locals it takes this slot and the next, which
    /// holds [`Slot::LongSecond`]. On the stack it is one value.
    Long,
    /// A `double`, as [`Slot::Long`] is a `long`.
    Double,
    Ref,
    /// The second slot of a `long` in the locals.
    LongSecond,
    /// The second slot of a `double` in the locals.
    DoubleSecond,
}

impl Slot {
    /// The kind of a value a descriptor names, `None` for `void`.
    fn of(kind: Kind) -> Option<Slot> {
        Some(match kind {
            Kind::Int => Slot::Int,
            Kind::Long => Slot::Long,
            Kind::Float => Slot::Float,
            Kind::Double => Slot::Double,
            Kind::Ref => Slot::Ref,
            Kind::Void => return None,
        })
    }

    /// The kind of the second slot of a value of this kind, if it takes
    /// two.
    fn second(self) -> Option<Slot> {
        match self {
            Slot::Long => Some(Slot::LongSecond),
            Slot::Double => Some(Slot::DoubleSecond),
            _ => None,
        }
    }

    /// The slots a value of this kind takes.
    fn width(self) -> u32 {
        1 + u32::from(self.second().is_some())
    }
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Slot::Top => "nothing",
            Slot::Int => "an int",
            Slot::Float => "a float",
            Slot::Long => "a long",
            Slot::Double => "a double",
            Slot::Ref => "a reference",
            Slot::LongSecond => "the second half of a long",
            Slot::DoubleSecond => "the second half of a double",
        })
    }
}

/// Why the check refuses a method. Offsets are bytecode offsets in the
/// method's code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The method is a class's `<clinit>`, which runs once.
    ClassInit,
    /// The bytecode is longer than the check takes.
    CodeTooLong { bytes: usize },
    /// The locals and the stack declare more slots than the check takes.
    TooManySlots { slots: u32 },
    /// A `jsr`, `jsr_w` or `ret`, at `pc`.
    Subroutine { pc: u32 },
    /// An instruction FastEmu does not run, such as `invokedynamic`.
    Unsupported { pc: u32 },
    /// The method's descriptor is not a method descriptor.
    BadDescriptor,
    /// The code does not decode, so a call throws `VerifyError`. The text
    /// says why.
    BadCode(String),
    /// Checking the method would take more work than the check spends on
    /// one method.
    TooCostly,

    /// The code has more than one map attribute.
    SeveralMaps,
    /// The map ends before its last frame does.
    MapTruncated,
    /// Bytes follow the map's last frame.
    MapTrailing { bytes: usize },
    /// A kind has a tag the formats do not define.
    UnknownTag { tag: u8 },
    /// A `StackMapTable` frame has a type JVMS reserves.
    ReservedFrameType { frame_type: u8 },
    /// A frame names an offset where no instruction starts.
    FrameNotAtInstruction { offset: u32 },
    /// A CLDC frame's offset is not past the frame before it.
    FrameOutOfOrder { offset: u32 },
    /// An `Object` kind names a constant pool entry that is not a class.
    ObjectNotClass { index: u16 },
    /// An `Uninitialized` kind names an offset that holds no `new`.
    UninitializedNotNew { offset: u16 },
    /// A frame has more locals than the method declares.
    MapTooManyLocals { offset: u32 },
    /// A frame's stack takes more slots than the method declares.
    MapStackTooDeep { offset: u32 },
    /// A `chop_frame` takes more locals away than the frame has.
    ChopTooMany { offset: u32 },

    /// A branch or a switch goes to `pc`, which has no frame.
    NoFrameAtTarget { pc: u32 },
    /// The instruction at `pc` follows a `goto`, a return, `athrow` or a
    /// switch, and a branch or a switch goes there, but it has no frame.
    NoFrameAfterTransfer { pc: u32 },
    /// An exception handler starts at `pc`, which has no frame.
    NoFrameAtHandler { pc: u32 },
    /// The frame at the handler at `pc` does not hold one reference, the
    /// exception, on its stack.
    HandlerStack { pc: u32 },
    /// The kinds that reach the frame at `pc` from the instruction at
    /// `from` are not the frame's.
    FrameMismatch { pc: u32, from: u32 },
    /// The locals at `pc` are not those of the frame of the handler at
    /// `handler`, which covers `pc`.
    HandlerMismatch { pc: u32, handler: u32 },
    /// The instruction at `pc` takes an operand, an argument, a field's
    /// value or a result of one kind from the stack, and finds another.
    WrongKind {
        pc: u32,
        expected: Slot,
        found: Slot,
    },
    /// The instruction at `pc` reads `local` as one kind, and it holds
    /// another.
    WrongLocal {
        pc: u32,
        local: u16,
        expected: Slot,
        found: Slot,
    },
    /// The instruction at `pc` reads `local`, which holds nothing that
    /// may be read.
    ReadsTop { pc: u32, local: u16 },
    /// The instruction at `pc` reads one half of the `long` or `double` in
    /// `local`.
    ReadsHalf { pc: u32, local: u16 },
    /// The `pop`, `dup` or `swap` at `pc` would split a `long` or a
    /// `double` on the stack.
    SplitsValue { pc: u32 },
    /// The instruction at `pc` takes more from the stack than it holds.
    Underflow { pc: u32 },
    /// The instruction at `pc` grows the stack past the method's
    /// `max_stack`.
    Overflow { pc: u32 },
    /// The return at `pc` gives a value of another width than the
    /// method's result.
    WrongReturn { pc: u32 },
    /// The instruction at `pc` names constant pool entry `index`, which is
    /// not of the kind it needs.
    BadConstant { pc: u32, index: u16 },
    /// The code can run past its last instruction.
    FallsOffEnd,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::ClassInit => f.write_str("a class initializer runs once"),
            Refusal::CodeTooLong { bytes } => write!(
                f,
                "the method has {bytes} bytes of code, more than {MAX_CODE}"
            ),
            Refusal::TooManySlots { slots } => write!(
                f,
                "the method declares {slots} slots of locals and stack, more than {MAX_SLOTS}"
            ),
            Refusal::Subroutine { pc } => write!(f, "a jsr or ret at {pc}"),
            Refusal::Unsupported { pc } => {
                write!(f, "an instruction FastEmu does not run at {pc}")
            }
            Refusal::BadDescriptor => f.write_str("the descriptor is not a method descriptor"),
            Refusal::BadCode(why) => write!(f, "the code does not decode: {why}"),
            Refusal::TooCostly => f.write_str("checking the method would take too long"),
            Refusal::SeveralMaps => f.write_str("the code has more than one stack map"),
            Refusal::MapTruncated => f.write_str("the stack map is cut short"),
            Refusal::MapTrailing { bytes } => {
                write!(f, "{bytes} bytes follow the last frame of the stack map")
            }
            Refusal::UnknownTag { tag } => write!(f, "the stack map has a kind of tag {tag}"),
            Refusal::ReservedFrameType { frame_type } => {
                write!(f, "the stack map has a frame of reserved type {frame_type}")
            }
            Refusal::FrameNotAtInstruction { offset } => {
                write!(f, "a frame at {offset}, where no instruction starts")
            }
            Refusal::FrameOutOfOrder { offset } => {
                write!(f, "a frame at {offset} does not follow the frame before it")
            }
            Refusal::ObjectNotClass { index } => write!(
                f,
                "a frame names constant pool entry {index}, which is not a class"
            ),
            Refusal::UninitializedNotNew { offset } => write!(
                f,
                "a frame names an object made at {offset}, which holds no new"
            ),
            Refusal::MapTooManyLocals { offset } => {
                write!(f, "the frame at {offset} has more locals than the method")
            }
            Refusal::MapStackTooDeep { offset } => write!(
                f,
                "the stack of the frame at {offset} is deeper than the method's"
            ),
            Refusal::ChopTooMany { offset } => write!(
                f,
                "the frame at {offset} takes away more locals than there are"
            ),
            Refusal::NoFrameAtTarget { pc } => {
                write!(f, "a branch goes to {pc}, which has no frame")
            }
            Refusal::NoFrameAfterTransfer { pc } => write!(
                f,
                "a branch goes to {pc}, after a jump, a return or a throw, which has no frame"
            ),
            Refusal::NoFrameAtHandler { pc } => {
                write!(f, "the exception handler at {pc} has no frame")
            }
            Refusal::HandlerStack { pc } => write!(
                f,
                "the frame of the exception handler at {pc} does not hold the exception alone"
            ),
            Refusal::FrameMismatch { pc, from } => write!(
                f,
                "the kinds that reach {pc} from {from} are not those of its frame"
            ),
            Refusal::HandlerMismatch { pc, handler } => write!(
                f,
                "the locals at {pc} are not those of the exception handler at {handler}"
            ),
            Refusal::WrongKind {
                pc,
                expected,
                found,
            } => write!(
                f,
                "the instruction at {pc} takes {expected} and finds {found}"
            ),
            Refusal::WrongLocal {
                pc,
                local,
                expected,
                found,
            } => write!(
                f,
                "the instruction at {pc} reads local {local} as {expected}, and it holds {found}"
            ),
            Refusal::ReadsTop { pc, local } => write!(
                f,
                "the instruction at {pc} reads local {local}, which holds nothing"
            ),
            Refusal::ReadsHalf { pc, local } => write!(
                f,
                "the instruction at {pc} reads local {local}, half of a long or a double"
            ),
            Refusal::SplitsValue { pc } => write!(
                f,
                "the instruction at {pc} would split a long or a double on the stack"
            ),
            Refusal::Underflow { pc } => {
                write!(f, "the instruction at {pc} takes more than the stack holds")
            }
            Refusal::Overflow { pc } => {
                write!(f, "the instruction at {pc} grows the stack past max_stack")
            }
            Refusal::WrongReturn { pc } => write!(
                f,
                "the return at {pc} is not of the width of the method's result"
            ),
            Refusal::BadConstant { pc, index } => write!(
                f,
                "the instruction at {pc} names constant pool entry {index}, which is not of the kind it needs"
            ),
            Refusal::FallsOffEnd => f.write_str("the code can run past its end"),
        }
    }
}

impl std::error::Error for Refusal {}

/// The longest bytecode a method may have to compile. The largest method
/// of the test games that runs more than once has 7.6 KB.
const MAX_CODE: usize = 16 * 1024;

/// The most slots a method's locals and stack may declare together to
/// compile. The test games declare 77 at most.
const MAX_SLOTS: u32 = 1024;

/// The most work the check does on one method: slots read, copied and
/// compared, and descriptor bytes walked. The test games' methods take 21
/// thousand at most. Past it the check refuses the method, so a crafted
/// one costs a few milliseconds at most.
const MAX_WORK: usize = 1 << 22;

/// The work the check may still do on a method.
#[derive(Debug)]
struct Budget {
    left: usize,
}

impl Budget {
    fn new() -> Self {
        Self::with(MAX_WORK)
    }

    fn with(left: usize) -> Self {
        Self { left }
    }

    /// Takes `work` from the budget, or refuses the method when it runs
    /// out.
    fn spend(&mut self, work: usize) -> Result<(), Refusal> {
        self.left = self.left.checked_sub(work).ok_or(Refusal::TooCostly)?;
        Ok(())
    }
}

/// What the check reads of a method besides its code.
pub(crate) struct Signature<'a> {
    pub(crate) name: &'a str,
    pub(crate) descriptor: &'a str,
    pub(crate) is_static: bool,
}

/// The locals a method starts with: `this`, then its parameters.
fn initial_locals(sig: &Signature<'_>, budget: &mut Budget) -> Result<Vec<Slot>, Refusal> {
    budget.spend(sig.descriptor.len())?;
    let mut locals = Vec::new();
    if !sig.is_static {
        locals.push(Slot::Ref);
    }
    let bytes = sig.descriptor.as_bytes();
    let mut at = 1;
    while let Some(&b) = bytes.get(at)
        && b != b')'
    {
        let kind = Kind::from_tag(b)
            .and_then(Slot::of)
            .ok_or(Refusal::BadDescriptor)?;
        locals.push(kind);
        locals.extend(kind.second());
        at += field_len(&bytes[at..]).ok_or(Refusal::BadDescriptor)?;
    }
    Ok(locals)
}

/// The kind of the method's result, `None` for `void`.
fn result_kind(sig: &Signature<'_>) -> Result<Option<Slot>, Refusal> {
    let bytes = sig.descriptor.as_bytes();
    let close = bytes
        .iter()
        .position(|&b| b == b')')
        .ok_or(Refusal::BadDescriptor)?;
    let first = *bytes.get(close + 1).ok_or(Refusal::BadDescriptor)?;
    Kind::from_tag(first)
        .map(Slot::of)
        .ok_or(Refusal::BadDescriptor)
}

/// The kinds the check proved for a method, which the compiler builds on:
/// those of the locals it starts with, and those of its locals and its
/// stack at every instruction that has a frame. Every branch, switch and
/// handler goes to such an instruction, and the instruction after a jump,
/// a return or a throw is one if anything reaches it. A build without the
/// compiler only checks.
#[cfg_attr(not(feature = "jit"), allow(dead_code))]
pub(crate) struct Kinds {
    initial: Vec<Slot>,
    frames: frames::Frames,
}

#[cfg_attr(not(feature = "jit"), allow(dead_code))]
impl Kinds {
    /// The locals the method starts with, one kind for each slot: `this`,
    /// then the parameters. Every local after them is [`Slot::Top`].
    pub(crate) fn initial(&self) -> &[Slot] {
        &self.initial
    }

    /// The kinds at instruction `insn` if it has a frame: the first
    /// locals, one for each slot, every local after them [`Slot::Top`],
    /// and the stack from its bottom, one for each value.
    pub(crate) fn at(&self, insn: u32) -> Option<(&[Slot], &[Slot])> {
        self.frames.find(insn).map(|f| (f.locals, f.stack))
    }
}

/// Checks the code `code` of the method `sig`, decoded from `attr`, whose
/// class has the pool `cp`.
///
/// It refuses `<clinit>`, code over 16 KiB or 1024 slots, and `jsr` and
/// `ret`, before it reads the map. Then it walks the instructions in
/// order with the kinds of the locals and the stack, as [`kinds::walk`]
/// tells.
pub(crate) fn check(
    sig: &Signature<'_>,
    attr: &CodeAttr,
    code: &Code,
    cp: &ConstantPool,
) -> Result<(), Refusal> {
    check_kinds(sig, attr, code, cp).map(drop)
}

/// [`check`], which also gives the kinds it proved.
pub(crate) fn check_kinds(
    sig: &Signature<'_>,
    attr: &CodeAttr,
    code: &Code,
    cp: &ConstantPool,
) -> Result<Kinds, Refusal> {
    if sig.name == "<clinit>" {
        return Err(Refusal::ClassInit);
    }
    if attr.code.len() > MAX_CODE {
        return Err(Refusal::CodeTooLong {
            bytes: attr.code.len(),
        });
    }
    let slots = u32::from(attr.max_locals) + u32::from(attr.max_stack);
    if slots > MAX_SLOTS {
        return Err(Refusal::TooManySlots { slots });
    }
    for (insn, &pc) in code.insns.iter().zip(&code.pcs) {
        match insn.plain() {
            Insn::Jsr(_) | Insn::Ret(_) => return Err(Refusal::Subroutine { pc }),
            Insn::Unsupported(_) => return Err(Refusal::Unsupported { pc }),
            _ => {}
        }
    }
    let mut budget = Budget::new();
    let initial = initial_locals(sig, &mut budget)?;
    let ret = result_kind(sig)?;
    let bounds = frames::Bounds {
        insns: &code.insns,
        pcs: &code.pcs,
        cp,
        max_locals: attr.max_locals,
        max_stack: attr.max_stack,
    };
    let frames = frames::read(&attr.stack_map, &bounds, &initial, &mut budget)?;
    kinds::walk(code, cp, &frames, &initial, ret, budget)?;
    Ok(Kinds { initial, frames })
}

/// The check's verdict on one method of a class file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodCheck {
    pub name: Arc<str>,
    pub descriptor: Arc<str>,
    /// `Ok` when the method may compile, or why it may not.
    pub verdict: Result<(), Refusal>,
}

/// Checks every method of `class` that has code, decoding it as the
/// interpreter would on its first call. Tools and tests use it to see
/// which methods of a game may compile.
pub fn check_class(class: &ClassFile) -> Vec<MethodCheck> {
    class
        .methods
        .iter()
        .filter_map(|m| {
            let attr = m.code.as_ref()?;
            let sig = Signature {
                name: &m.name,
                descriptor: &m.descriptor,
                is_static: m.access & access::STATIC != 0,
            };
            Some(MethodCheck {
                name: Arc::clone(&m.name),
                descriptor: Arc::clone(&m.descriptor),
                verdict: decode_and_check(&sig, attr, &class.constant_pool),
            })
        })
        .collect()
}

fn decode_and_check(
    sig: &Signature<'_>,
    attr: &CodeAttr,
    cp: &ConstantPool,
) -> Result<(), Refusal> {
    let (params, ret) = method_shape(sig.descriptor).ok_or(Refusal::BadDescriptor)?;
    let arg_slots = params + usize::from(!sig.is_static);
    let arg_slots = u16::try_from(arg_slots).map_err(|_| Refusal::BadDescriptor)?;
    let code =
        crate::interp::decode(attr, cp, arg_slots, ret.slots() as u8).map_err(Refusal::BadCode)?;
    check(sig, attr, &code, cp)
}
