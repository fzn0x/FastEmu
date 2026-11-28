//! Reading a method's stack map, in either of its two formats.
//!
//! A map lists frames. A frame names an instruction and gives the kind of
//! each local and of each operand stack entry when that instruction
//! starts. Both formats spell a kind with the same tags, and in both a
//! `long` or a `double` is one entry that stands for two locals or two
//! stack slots.
//!
//! - The CLDC `StackMap`, which the CLDC preverifier writes, gives every
//!   frame whole, at an absolute offset. Its counts and offsets are all
//!   two bytes long. The offsets must increase.
//! - The `StackMapTable` of JVMS 4.7.4 gives each frame as a change to the
//!   one before it: the same locals, the same locals and one stack entry,
//!   fewer locals or more locals, or a whole frame. The first one changes
//!   the frame the method starts with. Each offset is the one before it,
//!   plus a delta, plus one, and the first is its delta.
//!
//! Every frame decodes to one list of local kinds and one of stack kinds.
//! Reading refuses a map that is not sound: cut short, bytes left over, an
//! unknown tag, a reserved frame type, an offset that is not an
//! instruction start or does not increase, an `Object` that is not a class,
//! an `Uninitialized` that does not name a `new`, more locals or stack
//! than the method declares, or a chop of more locals than the frame has.

use super::{Budget, Refusal, Slot};
use crate::classfile::{ConstantPool, StackMap};
use crate::interp::Insn;

/// What reading a map needs of its method.
pub(super) struct Bounds<'a> {
    pub(super) insns: &'a [Insn],
    /// The bytecode offset of each instruction, increasing.
    pub(super) pcs: &'a [u32],
    pub(super) cp: &'a ConstantPool,
    pub(super) max_locals: u16,
    pub(super) max_stack: u16,
}

impl Bounds<'_> {
    /// The index of the instruction that starts at bytecode offset `pc`.
    pub(super) fn insn_at(&self, pc: u32) -> Option<u32> {
        self.pcs.binary_search(&pc).ok().map(|i| i as u32)
    }
}

/// A decoded frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code, reason = "the kind check reads the frames")]
pub(super) struct Frame<'a> {
    /// The kinds of the first locals, one for each slot: a `long` is
    /// [`Slot::Long`] and then [`Slot::LongSecond`]. Every local after
    /// these is [`Slot::Top`].
    pub(super) locals: &'a [Slot],
    /// The operand stack from its bottom, one kind for each value: a
    /// `long` is one [`Slot::Long`].
    pub(super) stack: &'a [Slot],
}

#[derive(Clone, Copy, Debug)]
#[allow(dead_code, reason = "the kind check reads the frames")]
struct Span {
    start: u32,
    locals: u16,
    stack: u16,
}

/// The frames of a map, by instruction index.
#[derive(Debug, Default)]
pub(super) struct Frames {
    /// The instruction index of each frame, increasing.
    at: Vec<u32>,
    spans: Vec<Span>,
    /// The kinds of every frame, one after another.
    kinds: Vec<Slot>,
}

#[allow(dead_code, reason = "the kind check reads the frames")]
impl Frames {
    /// How many frames there are.
    pub(super) fn len(&self) -> usize {
        self.at.len()
    }

    /// The instruction index of frame `n`.
    pub(super) fn insn(&self, n: usize) -> u32 {
        self.at[n]
    }

    /// Frame `n`.
    pub(super) fn get(&self, n: usize) -> Frame<'_> {
        let span = self.spans[n];
        let start = span.start as usize;
        let locals_end = start + usize::from(span.locals);
        Frame {
            locals: &self.kinds[start..locals_end],
            stack: &self.kinds[locals_end..locals_end + usize::from(span.stack)],
        }
    }

    /// The frame at instruction `insn`, if it has one.
    pub(super) fn find(&self, insn: u32) -> Option<Frame<'_>> {
        self.at.binary_search(&insn).ok().map(|n| self.get(n))
    }

    /// Adds a frame at instruction `insn`, which comes after every frame
    /// so far.
    fn push(
        &mut self,
        insn: u32,
        locals: &[Slot],
        stack: &[Slot],
        budget: &mut Budget,
    ) -> Result<(), Refusal> {
        budget.spend(locals.len() + stack.len())?;
        debug_assert!(self.at.last().is_none_or(|&last| last < insn));
        self.at.push(insn);
        self.spans.push(Span {
            start: self.kinds.len() as u32,
            locals: locals.len() as u16,
            stack: stack.len() as u16,
        });
        self.kinds.extend_from_slice(locals);
        self.kinds.extend_from_slice(stack);
        Ok(())
    }
}

/// A cursor over the bytes of a map.
struct Bytes<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Bytes<'_> {
    fn u8(&mut self) -> Result<u8, Refusal> {
        let b = *self.bytes.get(self.pos).ok_or(Refusal::MapTruncated)?;
        self.pos += 1;
        Ok(b)
    }

    fn u16(&mut self) -> Result<u16, Refusal> {
        Ok(u16::from(self.u8()?) << 8 | u16::from(self.u8()?))
    }

    /// Refuses the bytes left after the last frame.
    fn finish(&self) -> Result<(), Refusal> {
        match self.bytes.len() - self.pos {
            0 => Ok(()),
            bytes => Err(Refusal::MapTrailing { bytes }),
        }
    }
}

/// Reads the frames of `map`. `initial` is the locals the method starts
/// with, which the first frame of a `StackMapTable` changes.
pub(super) fn read(
    map: &StackMap,
    bounds: &Bounds<'_>,
    initial: &[Slot],
    budget: &mut Budget,
) -> Result<Frames, Refusal> {
    let mut frames = Frames::default();
    match map {
        StackMap::None => {}
        StackMap::Several => return Err(Refusal::SeveralMaps),
        StackMap::Cldc(bytes) => {
            let mut r = Reader::new(bytes, bounds, budget);
            r.cldc(&mut frames)?;
            r.bytes.finish()?;
        }
        StackMap::Table(bytes) => {
            let mut r = Reader::new(bytes, bounds, budget);
            r.table(initial, &mut frames)?;
            r.bytes.finish()?;
        }
    }
    Ok(frames)
}

struct Reader<'a, 'b> {
    bytes: Bytes<'a>,
    bounds: &'b Bounds<'b>,
    budget: &'b mut Budget,
    /// The locals and the stack of the frame being read.
    locals: Vec<Slot>,
    stack: Vec<Slot>,
    /// The slots the stack takes.
    height: u32,
}

impl<'a, 'b> Reader<'a, 'b> {
    fn new(bytes: &'a [u8], bounds: &'b Bounds<'b>, budget: &'b mut Budget) -> Self {
        Self {
            bytes: Bytes { bytes, pos: 0 },
            bounds,
            budget,
            locals: Vec::new(),
            stack: Vec::new(),
            height: 0,
        }
    }

    /// The instruction a frame at bytecode offset `offset` names.
    fn insn(&self, offset: u32) -> Result<u32, Refusal> {
        self.bounds
            .insn_at(offset)
            .ok_or(Refusal::FrameNotAtInstruction { offset })
    }

    /// One kind, its tag and what follows the tag.
    fn kind(&mut self) -> Result<Slot, Refusal> {
        self.budget.spend(1)?;
        let tag = self.bytes.u8()?;
        Ok(match tag {
            0 => Slot::Top,
            1 => Slot::Int,
            2 => Slot::Float,
            3 => Slot::Double,
            4 => Slot::Long,
            // Null and UninitializedThis.
            5 | 6 => Slot::Ref,
            7 => {
                let index = self.bytes.u16()?;
                if self.bounds.cp.class_name(index).is_err() {
                    return Err(Refusal::ObjectNotClass { index });
                }
                Slot::Ref
            }
            8 => {
                // `new` never fuses, so the instruction is the class
                // file's own.
                let offset = self.bytes.u16()?;
                match self.bounds.insn_at(u32::from(offset)) {
                    Some(i) if matches!(self.bounds.insns[i as usize], Insn::New(_)) => Slot::Ref,
                    _ => return Err(Refusal::UninitializedNotNew { offset }),
                }
            }
            _ => return Err(Refusal::UnknownTag { tag }),
        })
    }

    /// Reads one kind and adds it to the locals of the frame at `offset`.
    fn local(&mut self, offset: u32) -> Result<(), Refusal> {
        let kind = self.kind()?;
        let second = kind.second();
        let width = 1 + usize::from(second.is_some());
        if self.locals.len() + width > usize::from(self.bounds.max_locals) {
            return Err(Refusal::MapTooManyLocals { offset });
        }
        self.locals.push(kind);
        self.locals.extend(second);
        Ok(())
    }

    /// Reads one kind and pushes it on the stack of the frame at `offset`.
    fn push(&mut self, offset: u32) -> Result<(), Refusal> {
        let kind = self.kind()?;
        self.height += kind.width();
        if self.height > u32::from(self.bounds.max_stack) {
            return Err(Refusal::MapStackTooDeep { offset });
        }
        self.stack.push(kind);
        Ok(())
    }

    /// Takes the last `k` locals of the frame at `offset` away, a `long` or
    /// a `double` as one.
    fn chop(&mut self, k: u8, offset: u32) -> Result<(), Refusal> {
        for _ in 0..k {
            let take = match self.locals.last() {
                None => return Err(Refusal::ChopTooMany { offset }),
                Some(Slot::LongSecond | Slot::DoubleSecond) => 2,
                Some(_) => 1,
            };
            self.locals.truncate(self.locals.len() - take);
        }
        Ok(())
    }

    /// The frames of a CLDC `StackMap`.
    fn cldc(&mut self, frames: &mut Frames) -> Result<(), Refusal> {
        let mut last = None;
        for _ in 0..self.bytes.u16()? {
            let offset = u32::from(self.bytes.u16()?);
            if last.is_some_and(|last| offset <= last) {
                return Err(Refusal::FrameOutOfOrder { offset });
            }
            last = Some(offset);
            let insn = self.insn(offset)?;
            self.locals.clear();
            for _ in 0..self.bytes.u16()? {
                self.local(offset)?;
            }
            self.stack.clear();
            self.height = 0;
            for _ in 0..self.bytes.u16()? {
                self.push(offset)?;
            }
            frames.push(insn, &self.locals, &self.stack, self.budget)?;
        }
        Ok(())
    }

    /// The frames of a `StackMapTable`, the first a change to `initial`.
    fn table(&mut self, initial: &[Slot], frames: &mut Frames) -> Result<(), Refusal> {
        self.budget.spend(initial.len())?;
        self.locals.clear();
        self.locals.extend_from_slice(initial);
        let mut last: Option<u32> = None;
        for _ in 0..self.bytes.u16()? {
            let frame_type = self.bytes.u8()?;
            let delta = match frame_type {
                0..=63 => u32::from(frame_type),
                64..=127 => u32::from(frame_type - 64),
                128..=246 => return Err(Refusal::ReservedFrameType { frame_type }),
                _ => u32::from(self.bytes.u16()?),
            };
            let offset = last.map_or(delta, |last| last + delta + 1);
            last = Some(offset);
            let insn = self.insn(offset)?;
            self.stack.clear();
            self.height = 0;
            match frame_type {
                // same_frame and same_frame_extended.
                0..=63 | 251 => {}
                // same_locals_1_stack_item and its extended form.
                64..=127 | 247 => self.push(offset)?,
                // chop_frame.
                248..=250 => self.chop(251 - frame_type, offset)?,
                // append_frame.
                252..=254 => {
                    for _ in 251..frame_type {
                        self.local(offset)?;
                    }
                }
                // full_frame.
                _ => {
                    self.locals.clear();
                    for _ in 0..self.bytes.u16()? {
                        self.local(offset)?;
                    }
                    for _ in 0..self.bytes.u16()? {
                        self.push(offset)?;
                    }
                }
            }
            frames.push(insn, &self.locals, &self.stack, self.budget)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classfile::{Constant, Utf8};

    /// Frames as instruction indices, locals and stacks.
    type Decoded = Vec<(u32, Vec<Slot>, Vec<Slot>)>;

    /// `0: new #1; 3: dup; 4: iconst_0; 5: istore 4 (two bytes); 7: return`,
    /// a pool whose entry 1 is a class and entry 2 is not.
    fn method() -> (Vec<Insn>, Vec<u32>, ConstantPool) {
        let insns = vec![
            Insn::New(1),
            Insn::Dup,
            Insn::Iconst(0),
            Insn::IStore(4),
            Insn::Return,
        ];
        let pcs = vec![0, 3, 4, 5, 7];
        let cp = ConstantPool::from_entries(vec![
            Constant::Unused,
            Constant::Class(2),
            Constant::Utf8(Utf8 {
                text: "C".into(),
                exact: None,
            }),
        ]);
        (insns, pcs, cp)
    }

    /// Reads `map` for [`method`] with 5 locals, a stack of 4 and the
    /// locals `initial` to start with.
    fn read_with(map: &StackMap, initial: &[Slot]) -> Result<Decoded, Refusal> {
        let (insns, pcs, cp) = method();
        let bounds = Bounds {
            insns: &insns,
            pcs: &pcs,
            cp: &cp,
            max_locals: 5,
            max_stack: 4,
        };
        let frames = read(map, &bounds, initial, &mut Budget::new())?;
        Ok((0..frames.len())
            .map(|n| {
                let f = frames.get(n);
                (frames.insn(n), f.locals.to_vec(), f.stack.to_vec())
            })
            .collect())
    }

    fn table(bytes: &[u8]) -> Result<Decoded, Refusal> {
        read_with(&StackMap::Table(bytes.into()), &[Slot::Int])
    }

    fn cldc(bytes: &[u8]) -> Result<Decoded, Refusal> {
        read_with(&StackMap::Cldc(bytes.into()), &[Slot::Int])
    }

    use Slot::{Double, DoubleSecond, Float, Int, Long, LongSecond, Ref, Top};

    #[test]
    fn the_two_formats_read_to_the_same_frames() {
        // At 3: locals int, long; stack the new object. At 4: locals int,
        // long, float; stack the object twice. At 7: locals int.
        #[rustfmt::skip]
        let cldc_map = [
            0, 3,
            0, 3, 0, 2, 1, 4, 0, 1, 8, 0, 0,
            0, 4, 0, 3, 1, 4, 2, 0, 2, 8, 0, 0, 7, 0, 1,
            0, 7, 0, 1, 1, 0, 0,
        ];
        #[rustfmt::skip]
        let table_map = [
            0, 3,
            // full_frame at 3: int, long; the uninitialized object.
            255, 0, 3, 0, 2, 1, 4, 0, 1, 8, 0, 0,
            // full_frame at 4, 0 after 3.
            255, 0, 0, 0, 3, 1, 4, 2, 0, 2, 8, 0, 0, 7, 0, 1,
            // chop_frame of 2 at 7, 2 after 4.
            249, 0, 2,
        ];
        let expected = vec![
            (1, vec![Int, Long, LongSecond], vec![Ref]),
            (2, vec![Int, Long, LongSecond, Float], vec![Ref, Ref]),
            (4, vec![Int], vec![]),
        ];
        assert_eq!(cldc(&cldc_map), Ok(expected.clone()));
        assert_eq!(table(&table_map), Ok(expected));
    }

    #[test]
    fn each_kind_of_table_frame_changes_the_one_before() {
        #[rustfmt::skip]
        let map = [
            0, 5,
            // same_locals_1_stack_item at 3: a double on the stack.
            64 + 3, 3,
            // same_frame at 4.
            0,
            // append_frame of a long and a float at 5.
            253, 0, 0, 4, 2,
            // same_locals_1_stack_item_extended at 7: a reference.
            247, 0, 1, 5,
            // A frame with no map left: same_frame_extended is cut short.
        ];
        let got = table(&map[..map.len()]);
        assert_eq!(got, Err(Refusal::MapTruncated), "five frames are named");
        let mut four = map;
        four[1] = 4;
        assert_eq!(
            table(&four),
            Ok(vec![
                (1, vec![Int], vec![Double]),
                (2, vec![Int], vec![]),
                (3, vec![Int, Long, LongSecond, Float], vec![]),
                (4, vec![Int, Long, LongSecond, Float], vec![Ref]),
            ])
        );
        // same_frame_extended, and a first frame at offset 0.
        assert_eq!(
            table(&[0, 2, 251, 0, 0, 251, 0, 6]),
            Ok(vec![(0, vec![Int], vec![]), (4, vec![Int], vec![])])
        );
    }

    #[test]
    fn a_map_cut_short_is_refused() {
        #[rustfmt::skip]
        let map = [0, 2, 255, 0, 3, 0, 2, 1, 4, 0, 1, 7, 0, 1, 249, 0, 3];
        assert!(table(&map).is_ok());
        for len in 0..map.len() {
            assert_eq!(table(&map[..len]), Err(Refusal::MapTruncated), "{len}");
        }
        let cldc_map = [0, 1, 0, 7, 0, 1, 1, 0, 0];
        assert!(cldc(&cldc_map).is_ok());
        for len in 0..cldc_map.len() {
            assert_eq!(cldc(&cldc_map[..len]), Err(Refusal::MapTruncated), "{len}");
        }
    }

    #[test]
    fn bytes_after_the_last_frame_are_refused() {
        assert_eq!(table(&[0, 1, 3, 0]), Err(Refusal::MapTrailing { bytes: 1 }));
        assert_eq!(
            cldc(&[0, 0, 9, 9, 9]),
            Err(Refusal::MapTrailing { bytes: 3 })
        );
        assert_eq!(table(&[0, 0]), Ok(vec![]));
    }

    #[test]
    fn an_unknown_tag_is_refused() {
        for tag in [9, 10, 200, 255] {
            assert_eq!(
                table(&[0, 1, 64 + 3, tag]),
                Err(Refusal::UnknownTag { tag })
            );
            assert_eq!(
                cldc(&[0, 1, 0, 3, 0, 1, tag, 0, 0]),
                Err(Refusal::UnknownTag { tag })
            );
        }
    }

    #[test]
    fn a_reserved_frame_type_is_refused() {
        for frame_type in [128, 200, 246] {
            assert_eq!(
                table(&[0, 1, frame_type, 0, 0]),
                Err(Refusal::ReservedFrameType { frame_type })
            );
        }
    }

    #[test]
    fn a_frame_between_instructions_or_past_the_code_is_refused() {
        // Offset 1 is inside `new`, 6 inside `istore`, 8 past the end.
        for offset in [1u8, 6, 8, 200] {
            assert_eq!(
                table(&[0, 1, 251, 0, offset]),
                Err(Refusal::FrameNotAtInstruction {
                    offset: offset.into()
                })
            );
            assert_eq!(
                cldc(&[0, 1, 0, offset, 0, 0, 0, 0]),
                Err(Refusal::FrameNotAtInstruction {
                    offset: offset.into()
                })
            );
        }
        // A second frame whose delta takes it past the code.
        assert_eq!(
            table(&[0, 2, 3, 251, 0xff, 0xff]),
            Err(Refusal::FrameNotAtInstruction { offset: 65539 })
        );
    }

    #[test]
    fn cldc_frames_whose_offsets_do_not_increase_are_refused() {
        let frame = |offset: u8| [0, offset, 0, 0, 0, 0];
        let map = |offsets: &[u8]| {
            let mut b = vec![0, offsets.len() as u8];
            for &o in offsets {
                b.extend(frame(o));
            }
            b
        };
        assert!(cldc(&map(&[0, 3, 7])).is_ok());
        assert_eq!(
            cldc(&map(&[3, 3])),
            Err(Refusal::FrameOutOfOrder { offset: 3 })
        );
        assert_eq!(
            cldc(&map(&[4, 3])),
            Err(Refusal::FrameOutOfOrder { offset: 3 })
        );
    }

    #[test]
    fn an_object_that_is_not_a_class_is_refused() {
        // Entry 1 is a class. Entry 2 is text, 0 is nothing, 9 is past the
        // pool.
        assert!(table(&[0, 1, 64 + 3, 7, 0, 1]).is_ok());
        for index in [0u8, 2, 9] {
            assert_eq!(
                table(&[0, 1, 64 + 3, 7, 0, index]),
                Err(Refusal::ObjectNotClass {
                    index: index.into()
                })
            );
            assert_eq!(
                cldc(&[0, 1, 0, 3, 0, 1, 7, 0, index, 0, 0]),
                Err(Refusal::ObjectNotClass {
                    index: index.into()
                })
            );
        }
    }

    #[test]
    fn an_uninitialized_object_must_name_a_new() {
        assert!(table(&[0, 1, 64 + 3, 8, 0, 0]).is_ok());
        // 3 is a `dup`, 1 is inside the `new`, 9 is past the code.
        for offset in [3u8, 1, 9] {
            assert_eq!(
                table(&[0, 1, 64 + 3, 8, 0, offset]),
                Err(Refusal::UninitializedNotNew {
                    offset: offset.into()
                })
            );
            assert_eq!(
                cldc(&[0, 1, 0, 3, 0, 0, 0, 1, 8, 0, offset]),
                Err(Refusal::UninitializedNotNew {
                    offset: offset.into()
                })
            );
        }
    }

    #[test]
    fn locals_past_max_locals_are_refused() {
        // Five locals fit, a sixth does not, and a long at the fifth needs
        // a sixth.
        assert!(table(&[0, 1, 254, 0, 3, 4, 1, 2]).is_ok());
        assert_eq!(
            table(&[0, 2, 254, 0, 3, 4, 1, 2, 252, 0, 0, 1]),
            Err(Refusal::MapTooManyLocals { offset: 4 })
        );
        let over = Err(Refusal::MapTooManyLocals { offset: 3 });
        assert_eq!(table(&[0, 1, 254, 0, 3, 4, 1, 4]), over);
        assert_eq!(
            table(&[0, 1, 255, 0, 3, 0, 6, 0, 0, 0, 0, 0, 0, 0, 0]),
            over
        );
        assert_eq!(cldc(&[0, 1, 0, 3, 0, 3, 3, 3, 3, 0, 0]), over);
        assert!(cldc(&[0, 1, 0, 3, 0, 3, 1, 3, 3, 0, 0]).is_ok());
    }

    #[test]
    fn a_stack_past_max_stack_is_refused() {
        // Four slots fit: two longs. A long on three ints does not.
        assert!(table(&[0, 1, 255, 0, 3, 0, 0, 0, 2, 4, 3]).is_ok());
        let over = Err(Refusal::MapStackTooDeep { offset: 3 });
        assert_eq!(table(&[0, 1, 255, 0, 3, 0, 0, 0, 4, 1, 1, 1, 4]), over);
        assert_eq!(table(&[0, 1, 255, 0, 3, 0, 0, 0, 5, 1, 1, 1, 1, 1]), over);
        assert_eq!(cldc(&[0, 1, 0, 3, 0, 0, 0, 3, 4, 4, 1]), over);
    }

    #[test]
    fn a_chop_takes_whole_values_and_no_more_than_there_are() {
        // The method starts with an int; append a double, chop it as one.
        assert_eq!(
            table(&[0, 2, 252, 0, 3, 3, 250, 0, 0]),
            Ok(vec![
                (1, vec![Int, Double, DoubleSecond], vec![]),
                (2, vec![Int], vec![]),
            ])
        );
        // Two locals in all: a chop of three takes more than there are.
        assert_eq!(
            table(&[0, 2, 252, 0, 3, 3, 248, 0, 0]),
            Err(Refusal::ChopTooMany { offset: 4 })
        );
        assert_eq!(
            read_with(&StackMap::Table(vec![0, 1, 250, 0, 3].into()), &[]),
            Err(Refusal::ChopTooMany { offset: 3 })
        );
        // A chop of the last of the locals leaves Top behind it.
        assert_eq!(
            table(&[0, 2, 255, 0, 3, 0, 2, 0, 1, 0, 0, 250, 0, 0]),
            Ok(vec![(1, vec![Top, Int], vec![]), (2, vec![Top], vec![])])
        );
    }

    #[test]
    fn two_maps_are_refused() {
        assert_eq!(
            read_with(&StackMap::Several, &[]),
            Err(Refusal::SeveralMaps)
        );
        assert_eq!(read_with(&StackMap::None, &[Int]), Ok(vec![]));
    }

    #[test]
    fn reading_spends_the_budget() {
        let (insns, pcs, cp) = method();
        let bounds = Bounds {
            insns: &insns,
            pcs: &pcs,
            cp: &cp,
            max_locals: 5,
            max_stack: 4,
        };
        let map = StackMap::Table(vec![0, 2, 252, 0, 3, 1, 0].into());
        let frames = |budget: &mut Budget| read(&map, &bounds, &[Int], budget).map(|f| f.len());
        assert_eq!(frames(&mut Budget::with(3)), Err(Refusal::TooCostly));
        assert_eq!(frames(&mut Budget::new()), Ok(2));
    }
}
