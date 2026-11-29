//! The view of each object that compiled code reads it through.
//!
//! Compiled code cannot rely on how Rust lays out a [`Body`], an enum of
//! boxed slices. So the heap keeps a table beside its slab, one
//! [`ObjView`] for each slot: the address of the object's body, its
//! length, its kind and its class. Compiled code finds the view of handle
//! `h` at index `h - 1`, as the slab finds the object. Before it reads or
//! writes a body it makes three checks: the index is inside the table, the
//! view has the kind the instruction needs, and the field or element
//! index is below the length. A free slot has a kind of its own, which no
//! instruction needs. So a handle that names no live object, such as a
//! stale handle or a number taken for one, fails the check, and a handle
//! that names another object than the code expects reads or writes only
//! inside that object, as one of its own fields or elements.
//!
//! The heap sets a slot's view when it places an object there, clears it
//! when a collection frees the object, and cuts the table with the slab.
//! A body never moves or changes size once it is placed, so its address
//! is good until the object is freed. A view is 16 bytes of host memory
//! for each slot, which [`super::HeapStats::view_bytes`] reports.

use super::{Body, HeapObject};
use crate::class::ClassId;

/// The kind of an object's body, as compiled code checks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum BodyKind {
    /// A free slot of the slab: no object.
    Free = 0,
    /// Instance fields, one 16-byte `Value` each.
    Fields = 1,
    /// `boolean[]`: one byte each. A store keeps only the low bit.
    Booleans = 2,
    /// `byte[]`. It is one more than `Booleans`, so a load that takes
    /// either checks the kind without its low bit.
    Bytes = 3,
    Chars = 4,
    Shorts = 5,
    Ints = 6,
    Longs = 7,
    Floats = 8,
    Doubles = 9,
    /// Arrays of references: one 4-byte handle each, 0 for `null`.
    Refs = 10,
}

/// The class bits of a view whose class id does not fit in them. No
/// class compiled code compares with has this id.
pub(crate) const NO_CLASS: u32 = (1 << 28) - 1;

/// Where compiled code finds the parts of a view, and the size of one.
pub(crate) const VIEW_DATA: i32 = std::mem::offset_of!(ObjView, data) as i32;
pub(crate) const VIEW_LEN: i32 = std::mem::offset_of!(ObjView, len) as i32;
pub(crate) const VIEW_META: i32 = std::mem::offset_of!(ObjView, meta) as i32;
pub(crate) const VIEW_BYTES: i32 = size_of::<ObjView>() as i32;
/// The bits of `meta` that hold the kind; the class is above them.
pub(crate) const KIND_BITS: u32 = 4;

/// What compiled code knows of one slot of the slab.
///
/// Its layout is fixed: 16 bytes, the address at byte 0, the length at
/// byte 8, and the kind and class at byte 12.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct ObjView {
    /// The address of the body's first field or element, exposed for
    /// compiled code. 0 for a free slot. The address of a body with no
    /// elements is one nothing may read.
    data: usize,
    /// How many fields or elements the body has; 0 for a free slot.
    len: u32,
    /// The [`BodyKind`] in the low 4 bits, the class id in the 28 bits
    /// above them, or [`NO_CLASS`] for an id that does not fit.
    meta: u32,
}

impl ObjView {
    /// The view of a free slot.
    pub(crate) const FREE: ObjView = ObjView {
        data: 0,
        len: 0,
        meta: BodyKind::Free as u32,
    };
}

/// The views of every slot of the slab, in the slab's order.
#[derive(Default)]
pub(crate) struct Views {
    table: Vec<ObjView>,
    /// The class of `boolean[]`. Its bodies hold bytes as `byte[]` does,
    /// but a store keeps only the low bit, so its views have a kind of
    /// their own.
    booleans: Option<ClassId>,
}

/// The address of `body`'s first element, exposed for compiled code.
/// `Box::as_mut_ptr` makes no reference to the elements, so the address
/// keeps the right to write them.
fn address<T>(body: &mut Box<[T]>) -> usize {
    Box::as_mut_ptr(body).cast::<u8>().expose_provenance()
}

impl Views {
    /// Sets the class of `boolean[]`, before the first object is placed.
    pub(crate) fn set_booleans(&mut self, class: ClassId) {
        self.booleans = Some(class);
    }

    /// The view of `obj`. Its body keeps its address when the object
    /// moves into the slab, since the body is a box of its own.
    pub(crate) fn of(&self, obj: &mut HeapObject) -> ObjView {
        let (kind, data, len) = match &mut obj.body {
            Body::Fields(f) => (BodyKind::Fields, address(f), f.len()),
            Body::Bytes(a) if Some(obj.class) == self.booleans => {
                (BodyKind::Booleans, address(a), a.len())
            }
            Body::Bytes(a) => (BodyKind::Bytes, address(a), a.len()),
            Body::Chars(a) => (BodyKind::Chars, address(a), a.len()),
            Body::Shorts(a) => (BodyKind::Shorts, address(a), a.len()),
            Body::Ints(a) => (BodyKind::Ints, address(a), a.len()),
            Body::Longs(a) => (BodyKind::Longs, address(a), a.len()),
            Body::Floats(a) => (BodyKind::Floats, address(a), a.len()),
            Body::Doubles(a) => (BodyKind::Doubles, address(a), a.len()),
            Body::Refs(a) => (BodyKind::Refs, address(a), a.len()),
        };
        ObjView {
            data,
            // A Java array has at most `i32::MAX` elements. A length cut
            // here could only make the view shorter than its body.
            len: len as u32,
            meta: kind as u32 | (obj.class.0.min(NO_CLASS) << KIND_BITS),
        }
    }

    /// Records `view` for slot `index`, which is in the table or one past
    /// its end, for a slot the slab just grew.
    #[inline]
    pub(crate) fn set(&mut self, index: usize, view: ObjView) {
        if index == self.table.len() {
            self.table.push(view);
        } else {
            self.table[index] = view;
        }
    }

    /// Marks slot `index` free.
    #[inline]
    pub(crate) fn free(&mut self, index: usize) {
        self.table[index] = ObjView::FREE;
    }

    /// Cuts the table to the slab's `len` slots.
    pub(crate) fn truncate(&mut self, len: usize) {
        self.table.truncate(len);
    }

    /// The address of the first view, exposed for compiled code, and how
    /// many views there are. The slab has fewer than 2^32 slots, since a
    /// handle is a `u32`.
    pub(crate) fn table(&self) -> (usize, u32) {
        (
            self.table.as_ptr().expose_provenance(),
            self.table.len() as u32,
        )
    }

    /// The kind and class of slot `index`, as `ObjView::meta` has them;
    /// 0, a free slot's, for a slot past the table.
    pub(crate) fn meta(&self, index: usize) -> u32 {
        self.table.get(index).map_or(0, |v| v.meta)
    }

    /// The host bytes the table takes.
    pub(crate) fn bytes(&self) -> usize {
        self.table.capacity() * size_of::<ObjView>()
    }

    /// Panics unless the view of slot `index` is the view of `obj`, the
    /// live object there. Debug builds check every live object at each
    /// collection, so a body replaced behind the heap's back shows in any
    /// test that collects.
    #[cfg(debug_assertions)]
    pub(crate) fn assert_agrees(&self, index: usize, obj: &mut HeapObject) {
        let expected = self.of(obj);
        assert_eq!(
            self.table[index], expected,
            "the view of slot {index} does not describe its object"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::heap::Heap;
    use crate::value::{ObjRef, Value};

    impl ObjView {
        fn kind(self) -> u32 {
            self.meta & 0xF
        }

        fn class(self) -> Option<ClassId> {
            let class = self.meta >> 4;
            (class != NO_CLASS).then_some(ClassId(class))
        }
    }

    impl Views {
        /// The check compiled code makes before it reads or writes field or
        /// element `index` of `handle`, as an instruction of `kind` does:
        /// the view, when it passes.
        fn check(&self, handle: u32, kind: BodyKind, index: u32) -> Option<ObjView> {
            // 0, the null handle, wraps to an index past any table.
            let view = *self.table.get(handle.wrapping_sub(1) as usize)?;
            (view.kind() == kind as u32 && index < view.len).then_some(view)
        }
    }

    const BOOLEANS: ClassId = ClassId(100);

    fn heap() -> Heap {
        Heap::new(1 << 20).with_views(BOOLEANS)
    }

    impl Heap {
        fn v(&self) -> &Views {
            self.views.as_ref().expect("the heap keeps views")
        }
    }

    /// One object of each kind of body, with two elements or fields, of
    /// class 1 to 10, `boolean[]` among them.
    fn one_of_each() -> Vec<HeapObject> {
        let bodies = [
            Body::Fields(Box::new([Value::Int(1), Value::NULL])),
            Body::Bytes(Box::new([1, 0])),
            Body::Bytes(Box::new([-1, 2])),
            Body::Chars(Box::new([1, 2])),
            Body::Shorts(Box::new([1, 2])),
            Body::Ints(Box::new([1, 2])),
            Body::Longs(Box::new([1, 2])),
            Body::Floats(Box::new([1.0, 2.0])),
            Body::Doubles(Box::new([1.0, 2.0])),
            Body::Refs(Box::new([None, None])),
        ];
        bodies
            .into_iter()
            .zip(1..)
            .map(|(body, class)| {
                // The first array is the boolean one.
                let class = if class == 2 { BOOLEANS } else { ClassId(class) };
                HeapObject::new(class, body, None)
            })
            .collect()
    }

    /// The kind, address and length of `body`, worked out apart from
    /// [`Views::of`].
    fn described(body: &Body, boolean: bool) -> (BodyKind, usize, usize) {
        fn at<T>(a: &[T]) -> usize {
            a.as_ptr().addr()
        }
        match body {
            Body::Fields(f) => (BodyKind::Fields, at(f), f.len()),
            Body::Bytes(a) if boolean => (BodyKind::Booleans, at(a), a.len()),
            Body::Bytes(a) => (BodyKind::Bytes, at(a), a.len()),
            Body::Chars(a) => (BodyKind::Chars, at(a), a.len()),
            Body::Shorts(a) => (BodyKind::Shorts, at(a), a.len()),
            Body::Ints(a) => (BodyKind::Ints, at(a), a.len()),
            Body::Longs(a) => (BodyKind::Longs, at(a), a.len()),
            Body::Floats(a) => (BodyKind::Floats, at(a), a.len()),
            Body::Doubles(a) => (BodyKind::Doubles, at(a), a.len()),
            Body::Refs(a) => (BodyKind::Refs, at(a), a.len()),
        }
    }

    /// Every slot's view describes what the slot holds, and the table is
    /// as long as the slab.
    fn assert_views_agree(heap: &Heap) {
        assert_eq!(heap.v().table.len(), heap.objects.len());
        for (index, slot) in heap.objects.iter().enumerate() {
            let view = heap.v().table[index];
            let Some(obj) = slot else {
                assert_eq!(view, ObjView::FREE, "slot {index} is free");
                continue;
            };
            let (kind, data, len) = described(&obj.body, obj.class == BOOLEANS);
            assert_eq!(view.kind(), kind as u32, "slot {index}");
            assert_eq!(view.data, data, "slot {index}");
            assert_eq!(view.len as usize, len, "slot {index}");
            assert_eq!(view.class(), Some(obj.class), "slot {index}");
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_view_is_16_bytes_with_its_fields_where_compiled_code_reads_them() {
        assert_eq!(size_of::<ObjView>(), 16);
        assert_eq!(std::mem::offset_of!(ObjView, data), 0);
        assert_eq!(std::mem::offset_of!(ObjView, len), 8);
        assert_eq!(std::mem::offset_of!(ObjView, meta), 12);
        assert_eq!(BodyKind::Booleans as u32 | 1, BodyKind::Bytes as u32);
    }

    #[test]
    fn every_view_describes_its_slot_through_allocation_collection_and_free() {
        let mut heap = heap();
        let mut handles = Vec::new();
        for _ in 0..3 {
            for obj in one_of_each() {
                handles.push(heap.alloc(obj));
                assert_views_agree(&heap);
            }
        }
        // Keep every other object: the rest leave free slots between.
        let kept: Vec<ObjRef> = handles.iter().copied().step_by(2).collect();
        heap.collect(
            |t| kept.iter().for_each(|&r| t.mark(r)),
            &mut HashMap::new(),
        );
        assert_views_agree(&heap);
        for &r in handles.iter().skip(1).step_by(2) {
            assert!(!heap.contains(r));
        }
        // New objects take the free slots, lowest first.
        for obj in one_of_each() {
            heap.alloc(obj);
            assert_views_agree(&heap);
        }
        // With only the first object kept, the slab shrinks to one slot.
        let first = handles[0];
        heap.collect(|t| t.mark(first), &mut HashMap::new());
        assert_eq!(heap.objects.len(), 1);
        assert_views_agree(&heap);
        heap.collect(|_| {}, &mut HashMap::new());
        assert!(heap.v().table.is_empty());
    }

    #[test]
    fn a_handle_that_names_no_live_object_fails_the_check() {
        let mut heap = heap();
        let kinds = [
            BodyKind::Free,
            BodyKind::Fields,
            BodyKind::Booleans,
            BodyKind::Bytes,
            BodyKind::Chars,
            BodyKind::Shorts,
            BodyKind::Ints,
            BodyKind::Longs,
            BodyKind::Floats,
            BodyKind::Doubles,
            BodyKind::Refs,
        ];
        let handles: Vec<ObjRef> = one_of_each().into_iter().map(|o| heap.alloc(o)).collect();
        let last = *handles.last().expect("ten objects");
        // Keep the last, so the slots before it stay in the slab, free.
        heap.collect(|t| t.mark(last), &mut HashMap::new());
        let mut forged = vec![0, last.to_raw() + 1, last.to_raw() + 1000, u32::MAX];
        forged.extend(handles[..9].iter().map(|r| r.to_raw()));
        for handle in forged {
            for kind in kinds {
                for index in [0, 1, u32::MAX] {
                    assert_eq!(
                        heap.v().check(handle, kind, index),
                        None,
                        "{handle} {kind:?}"
                    );
                }
            }
        }
        // The last object's slot is cut from the table once it is freed.
        heap.collect(|_| {}, &mut HashMap::new());
        assert_eq!(heap.v().check(last.to_raw(), BodyKind::Refs, 0), None);
    }

    #[test]
    fn a_live_handle_passes_only_for_its_kind_and_below_its_length() {
        let mut heap = heap();
        let ints = heap.alloc(HeapObject::new(
            ClassId(1),
            Body::Ints(Box::new([1, 2, 3])),
            None,
        ));
        let fields = heap.alloc(HeapObject::new(
            ClassId(2),
            Body::Fields(Box::new([Value::Int(1), Value::Long(2)])),
            None,
        ));
        let empty = heap.alloc(HeapObject::new(ClassId(3), Body::Refs(Box::new([])), None));
        let booleans = heap.alloc(HeapObject::new(BOOLEANS, Body::Bytes(Box::new([1])), None));
        let v = heap.v();
        for index in 0..3 {
            assert!(v.check(ints.to_raw(), BodyKind::Ints, index).is_some());
        }
        // A negative index is a large unsigned one.
        for index in [3, 4, u32::MAX, -1i32 as u32] {
            assert_eq!(v.check(ints.to_raw(), BodyKind::Ints, index), None);
        }
        for kind in [
            BodyKind::Longs,
            BodyKind::Floats,
            BodyKind::Refs,
            BodyKind::Fields,
        ] {
            assert_eq!(v.check(ints.to_raw(), kind, 0), None, "{kind:?}");
        }
        assert!(v.check(fields.to_raw(), BodyKind::Fields, 1).is_some());
        assert_eq!(v.check(fields.to_raw(), BodyKind::Fields, 2), None);
        assert_eq!(v.check(fields.to_raw(), BodyKind::Refs, 0), None);
        assert_eq!(v.check(empty.to_raw(), BodyKind::Refs, 0), None);
        assert!(v.check(booleans.to_raw(), BodyKind::Booleans, 0).is_some());
        assert_eq!(v.check(booleans.to_raw(), BodyKind::Bytes, 0), None);
    }

    #[test]
    fn a_stale_handle_to_a_reused_slot_reads_only_the_new_object() {
        let mut heap = heap();
        let keep = heap.alloc(HeapObject::new(ClassId(1), Body::Ints(Box::new([0])), None));
        let old = heap.alloc(HeapObject::new(
            ClassId(2),
            Body::Longs(Box::new([0; 100])),
            None,
        ));
        heap.collect(|t| t.mark(keep), &mut HashMap::new());
        let new = heap.alloc(HeapObject::new(
            ClassId(3),
            Body::Ints(Box::new([5, 6])),
            None,
        ));
        assert_eq!(new, old, "the freed slot is reused");
        // The old handle no longer passes as the array of longs it was.
        assert_eq!(heap.v().check(old.to_raw(), BodyKind::Longs, 0), None);
        assert_eq!(heap.v().check(old.to_raw(), BodyKind::Ints, 2), None);
        let view = heap
            .v()
            .check(old.to_raw(), BodyKind::Ints, 1)
            .expect("the new array");
        let Body::Ints(body) = &heap.get(new).body else {
            unreachable!("an int array");
        };
        assert_eq!(view.data, body.as_ptr().addr());
        assert_eq!(view.class(), Some(ClassId(3)));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "does not describe its object")]
    fn a_body_replaced_behind_the_heap_shows_at_the_next_collection() {
        let mut heap = heap();
        let r = heap.alloc(HeapObject::new(ClassId(1), Body::Ints(Box::new([1])), None));
        heap.get_mut(r).body = Body::Ints(Box::new([1, 2]));
        heap.collect(|t| t.mark(r), &mut HashMap::new());
    }

    #[test]
    fn a_class_id_past_28_bits_is_no_class() {
        let views = Views::default();
        let mut big = HeapObject::new(ClassId(1 << 28), Body::Fields(Box::new([])), None);
        assert_eq!(views.of(&mut big).class(), None);
        let mut last = HeapObject::new(ClassId(NO_CLASS - 1), Body::Fields(Box::new([])), None);
        assert_eq!(views.of(&mut last).class(), Some(ClassId(NO_CLASS - 1)));
        assert_eq!(views.of(&mut last).kind(), BodyKind::Fields as u32);
    }

    #[test]
    fn the_views_are_16_bytes_a_slot_in_the_heap_stats() {
        let mut heap = heap();
        assert_eq!(heap.stats().view_bytes, 0);
        for _ in 0..1000 {
            heap.alloc(HeapObject::new(
                ClassId(1),
                Body::Fields(Box::new([])),
                None,
            ));
        }
        let bytes = heap.stats().view_bytes;
        assert!((16 * 1000..=2 * 16 * 1000).contains(&bytes), "{bytes}");
    }

    fn machine(mode: crate::JitMode) -> crate::Vm {
        use std::sync::Arc;

        use crate::{JitConfig, MemorySource, Vm, VmConfig};

        let config = VmConfig {
            jit: JitConfig {
                mode,
                ..JitConfig::default()
            },
            ..VmConfig::default()
        };
        Vm::new(config, Arc::new(MemorySource::new()), Vec::new())
    }

    #[test]
    fn a_machine_that_compiles_tells_boolean_arrays_from_byte_arrays() {
        use crate::class::ArrayType;

        let vm = machine(crate::JitMode::On);
        if vm.jit_stats().mode == crate::JitMode::Off {
            // This system refused compiling, and the machine keeps no views.
            assert_eq!(vm.heap_stats().view_bytes, 0);
            return;
        }
        vm.attach("test", |ctx| {
            let booleans = ctx.new_array(ArrayType::Boolean, 4).expect("boolean[4]");
            let bytes = ctx.new_array(ArrayType::Byte, 4).expect("byte[4]");
            let views = ctx.state.heap.v();
            let kind = |r: ObjRef| views.table[r.index()].kind();
            assert_eq!(kind(booleans), BodyKind::Booleans as u32);
            assert_eq!(kind(bytes), BodyKind::Bytes as u32);
        });
        assert!(vm.heap_stats().view_bytes > 0);
    }

    #[test]
    fn a_machine_that_compiles_nothing_keeps_no_views() {
        use crate::class::ArrayType;

        let vm = machine(crate::JitMode::Off);
        vm.attach("test", |ctx| {
            ctx.new_array(ArrayType::Boolean, 4).expect("boolean[4]");
            assert!(ctx.state.heap.views.is_none());
        });
        assert_eq!(vm.heap_stats().view_bytes, 0);
    }
}
