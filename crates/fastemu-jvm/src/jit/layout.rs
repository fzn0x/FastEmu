//! The bytes of values and handles, as compiled code reads them.

use crate::value::{ObjRef, Value};

/// The tag byte of `v`.
fn tag(v: &Value) -> u8 {
    // SAFETY: byte 0 of a `repr(u8)` enum is its tag, always initialized.
    unsafe { (&raw const *v).cast::<u8>().read() }
}

/// The 32-bit payload of a value that has one.
fn narrow(v: &Value) -> u32 {
    assert!(matches!(
        v,
        Value::Int(_) | Value::Float(_) | Value::Ref(_) | Value::RetAddr(_)
    ));
    // SAFETY: the variants above hold four bytes at byte 4 of the 16,
    // which are initialized.
    unsafe {
        (&raw const *v)
            .cast::<u8>()
            .add(4)
            .cast::<u32>()
            .read_unaligned()
    }
}

/// The 64-bit payload of a `long` or a `double`.
fn wide(v: &Value) -> u64 {
    assert!(matches!(v, Value::Long(_) | Value::Double(_)));
    // SAFETY: these variants hold eight initialized bytes at byte 8, and a
    // `Value` is 16 bytes.
    unsafe {
        (&raw const *v)
            .cast::<u8>()
            .add(8)
            .cast::<u64>()
            .read_unaligned()
    }
}

#[test]
fn every_value_has_its_tag_in_byte_0() {
    let tags = [
        (Value::Void, 0),
        (Value::Int(-1), 1),
        (Value::Long(-1), 2),
        (Value::Float(1.5), 3),
        (Value::Double(1.5), 4),
        (Value::NULL, 5),
        (Value::RetAddr(7), 6),
    ];
    for (v, t) in tags {
        assert_eq!(tag(&v), t, "{v:?}");
    }
}

#[test]
fn narrow_payloads_sit_at_byte_4_and_wide_ones_at_byte_8() {
    assert_eq!(narrow(&Value::Int(-123_456)), (-123_456i32) as u32);
    assert_eq!(narrow(&Value::Float(-2.5)), (-2.5f32).to_bits());
    assert_eq!(narrow(&Value::RetAddr(77)), 77);
    let long = 0x0123_4567_89ab_cdef_i64;
    assert_eq!(wide(&Value::Long(long)), long as u64);
    assert_eq!(wide(&Value::Double(-0.1)), (-0.1f64).to_bits());
}

#[test]
fn a_reference_is_its_handle_and_null_is_0() {
    let r = ObjRef::from_index(41);
    assert_eq!(narrow(&Value::from(r)), 42);
    assert_eq!(narrow(&Value::NULL), 0);
}

#[test]
fn the_budget_stays_within_reach_of_a_short_displacement() {
    // The interpreter's loop reads and writes the budget through the
    // thread's stack. Past byte 127 the access takes a longer encoding,
    // which made the loop kernels several percent slower.
    let at = std::mem::offset_of!(crate::thread::ThreadStack, budget);
    assert!(at < 128, "the budget is at byte {at}");
}

/// A frame as compiled code writes it for a direct call: the method, `pc`,
/// `bp` and `sp` as `u32`s at their offsets, and two words of 0 for
/// `sync`, `native` and the padding.
#[cfg(feature = "jit")]
#[test]
fn a_frame_compiled_code_writes_is_the_frame_rust_reads() {
    use super::enter::{
        FRAME_BP, FRAME_BYTES, FRAME_METHOD, FRAME_NATIVE, FRAME_PC, FRAME_SP, FRAME_SYNC,
    };
    use crate::class::MethodId;
    use crate::thread::Frame;

    assert_eq!(FRAME_BYTES, 24);
    assert_eq!(
        (
            FRAME_METHOD,
            FRAME_PC,
            FRAME_BP,
            FRAME_SP,
            FRAME_SYNC,
            FRAME_NATIVE
        ),
        (0, 4, 8, 12, 16, 20)
    );
    let mut bytes = [0xAAu8; 24];
    for (at, v) in [
        (FRAME_METHOD, 7u32),
        (FRAME_PC, 3),
        (FRAME_BP, 100),
        (FRAME_SP, 104),
    ] {
        let at = at as usize;
        bytes[at..at + 4].copy_from_slice(&v.to_ne_bytes());
    }
    bytes[FRAME_SYNC as usize..].fill(0);
    // SAFETY: the bytes hold a `u32` for each of the four ids and indices,
    // 0 for `Option<ObjRef>`, which is a `NonZeroU32` with 0 for `None`,
    // and 0 for `false`; `read_unaligned` copes with the array's alignment.
    let frame = unsafe { bytes.as_ptr().cast::<Frame>().read_unaligned() };
    assert_eq!(frame.method, MethodId::from_raw(7));
    assert_eq!((frame.pc, frame.bp, frame.sp), (3, 100, 104));
    assert_eq!(frame.sync, None);
    assert!(!frame.native);
}

/// A call record and a call site's cell, as compiled code reads them: the
/// entry first, then the method, its locals and its frame's slots; the
/// key, then the record's address.
#[cfg(feature = "jit")]
#[test]
fn a_call_record_and_a_cell_have_the_offsets_compiled_code_reads() {
    use super::enter::{
        CELL_BYTES, CELL_KEY, CELL_RECORD, RECORD_ENTRY, RECORD_FRAME_SLOTS, RECORD_MAX_LOCALS,
        RECORD_METHOD,
    };
    let word = size_of::<usize>() as i32;
    assert_eq!(
        (
            RECORD_ENTRY,
            RECORD_METHOD,
            RECORD_MAX_LOCALS,
            RECORD_FRAME_SLOTS
        ),
        (0, word, word + 4, word + 8)
    );
    assert_eq!((CELL_KEY, CELL_RECORD), (0, 8));
    assert_eq!(CELL_BYTES, 8 + size_of::<usize>());
}
