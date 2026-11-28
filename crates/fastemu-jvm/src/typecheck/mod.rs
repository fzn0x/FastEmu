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

use std::fmt;
use std::sync::Arc;

use crate::classfile::{ClassFile, CodeAttr, ConstantPool, access};
use crate::descriptor::{Kind, field_len, method_shape};
use crate::interp::Code;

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
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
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
            Refusal::ObjectNotClass { index } => {
                write!(
                    f,
                    "a frame names constant pool entry {index}, which is not a class"
                )
            }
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
        }
    }
}

impl std::error::Error for Refusal {}

/// The most work the check does on one method: slots read, copied and
/// compared, and descriptor bytes walked. A method of 8 KiB of bytecode
/// takes a few hundred thousand. Past it the check refuses the method,
/// so a crafted one costs a few milliseconds at most.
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
#[allow(dead_code, reason = "the kind check reads the name")]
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

/// Checks the code `code` of the method `sig`, decoded from `attr`.
pub(crate) fn check(
    sig: &Signature<'_>,
    attr: &CodeAttr,
    code: &Code,
    cp: &ConstantPool,
) -> Result<(), Refusal> {
    let mut budget = Budget::new();
    let initial = initial_locals(sig, &mut budget)?;
    let bounds = frames::Bounds {
        insns: &code.insns,
        pcs: &code.pcs,
        cp,
        max_locals: attr.max_locals,
        max_stack: attr.max_stack,
    };
    frames::read(&attr.stack_map, &bounds, &initial, &mut budget)?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classfile::StackMap;

    fn locals(descriptor: &str, is_static: bool) -> Result<Vec<Slot>, Refusal> {
        let sig = Signature {
            name: "m",
            descriptor,
            is_static,
        };
        initial_locals(&sig, &mut Budget::new())
    }

    #[test]
    fn a_method_starts_with_this_and_its_parameters() {
        use Slot::{Double, DoubleSecond, Float, Int, Long, LongSecond, Ref};
        assert_eq!(locals("()V", true), Ok(vec![]));
        assert_eq!(locals("()V", false), Ok(vec![Ref]));
        assert_eq!(
            locals("(ZJ[[DLa/B;FD)I", false),
            Ok(vec![
                Ref,
                Int,
                Long,
                LongSecond,
                Ref,
                Ref,
                Float,
                Double,
                DoubleSecond
            ])
        );
        assert_eq!(locals("(Q)V", true), Err(Refusal::BadDescriptor));
    }

    /// `static int f() { return 7; }` with the map `map`.
    fn verdict(map: StackMap) -> Result<(), Refusal> {
        let attr = CodeAttr {
            max_stack: 1,
            max_locals: 0,
            code: vec![0x10, 7, 0xac],
            handlers: Vec::new(),
            lines: Vec::new(),
            stack_map: map,
        };
        let sig = Signature {
            name: "f",
            descriptor: "()I",
            is_static: true,
        };
        decode_and_check(&sig, &attr, &ConstantPool::default())
    }

    #[test]
    fn a_method_whose_map_is_not_sound_is_refused() {
        assert_eq!(verdict(StackMap::None), Ok(()));
        assert_eq!(verdict(StackMap::Table(vec![0, 0].into())), Ok(()));
        assert_eq!(verdict(StackMap::Several), Err(Refusal::SeveralMaps));
        assert_eq!(
            verdict(StackMap::Table(vec![0, 1].into())),
            Err(Refusal::MapTruncated)
        );
        assert_eq!(
            verdict(StackMap::Cldc(vec![0, 1, 0, 1, 0, 0, 0, 0].into())),
            Err(Refusal::FrameNotAtInstruction { offset: 1 })
        );
    }

    #[test]
    fn code_that_does_not_decode_is_refused() {
        let attr = CodeAttr {
            max_stack: 0,
            max_locals: 0,
            code: vec![0xfe],
            handlers: Vec::new(),
            lines: Vec::new(),
            stack_map: StackMap::None,
        };
        let sig = Signature {
            name: "f",
            descriptor: "()V",
            is_static: true,
        };
        let verdict = decode_and_check(&sig, &attr, &ConstantPool::default());
        assert!(matches!(verdict, Err(Refusal::BadCode(_))), "{verdict:?}");
    }
}
