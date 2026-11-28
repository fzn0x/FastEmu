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
