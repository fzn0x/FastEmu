//! Tests of the type check, on methods assembled here.

use super::*;
use crate::classfile::{Constant, ExceptionHandler, StackMap, Utf8};

use Slot::{Double, DoubleSecond, Float, Int, Long, LongSecond, Ref};

/// The constant pool of the tests, and its entries.
struct Pool {
    cp: ConstantPool,
    /// The class `C`.
    class: u16,
    int_field: u16,
    long_field: u16,
    float_field: u16,
    double_field: u16,
    ref_field: u16,
    /// A method `(IJLC;)D`.
    call: u16,
    /// A method `()V`.
    void_call: u16,
    /// A text entry, which is no class, field or method.
    text: u16,
    string: u16,
}

fn pool() -> Pool {
    let mut entries = vec![Constant::Unused];
    let mut add = |c: Constant| {
        entries.push(c);
        (entries.len() - 1) as u16
    };
    let utf8 = |text: &str| {
        Constant::Utf8(Utf8 {
            text: text.into(),
            exact: None,
        })
    };
    let name = add(utf8("C"));
    let class = add(Constant::Class(name));
    let f = add(utf8("f"));
    let mut member = |field: bool, desc: &str| {
        let descriptor = add(utf8(desc));
        let name_and_type = add(Constant::NameAndType {
            name: f,
            descriptor,
        });
        add(if field {
            Constant::FieldRef {
                class,
                name_and_type,
            }
        } else {
            Constant::MethodRef {
                class,
                name_and_type,
            }
        })
    };
    let int_field = member(true, "I");
    let long_field = member(true, "J");
    let float_field = member(true, "F");
    let double_field = member(true, "D");
    let ref_field = member(true, "[Ljava/lang/Object;");
    let call = member(false, "(IJLC;)D");
    let void_call = member(false, "()V");
    let text = add(utf8("text"));
    let string = add(Constant::String(text));
    Pool {
        cp: ConstantPool::from_entries(entries),
        class,
        int_field,
        long_field,
        float_field,
        double_field,
        ref_field,
        call,
        void_call,
        text,
        string,
    }
}

/// The two bytes of a pool index operand.
fn ix(index: u16) -> [u8; 2] {
    index.to_be_bytes()
}

/// A method to check: `static void m()` with 8 stack slots and 4 locals
/// unless a test says otherwise.
struct Method {
    name: &'static str,
    desc: &'static str,
    is_static: bool,
    max_stack: u16,
    max_locals: u16,
    code: Vec<u8>,
    handlers: Vec<ExceptionHandler>,
    map: StackMap,
}

fn method(code: &[u8]) -> Method {
    Method {
        name: "m",
        desc: "()V",
        is_static: true,
        max_stack: 8,
        max_locals: 4,
        code: code.to_vec(),
        handlers: Vec::new(),
        map: StackMap::None,
    }
}

impl Method {
    fn desc(mut self, desc: &'static str) -> Self {
        self.desc = desc;
        self
    }

    fn locals(mut self, max_locals: u16) -> Self {
        self.max_locals = max_locals;
        self
    }

    fn stack(mut self, max_stack: u16) -> Self {
        self.max_stack = max_stack;
        self
    }

    fn table(mut self, bytes: &[u8]) -> Self {
        self.map = StackMap::Table(bytes.into());
        self
    }

    fn cldc(mut self, bytes: &[u8]) -> Self {
        self.map = StackMap::Cldc(bytes.into());
        self
    }

    /// A handler of everything from `start` to `end` at `target`.
    fn handler(mut self, start: u16, end: u16, target: u16) -> Self {
        self.handlers.push(ExceptionHandler {
            start_pc: start,
            end_pc: end,
            handler_pc: target,
            catch_type: 0,
        });
        self
    }

    fn check(&self) -> Result<(), Refusal> {
        let attr = CodeAttr {
            max_stack: self.max_stack,
            max_locals: self.max_locals,
            code: self.code.clone(),
            handlers: self.handlers.clone(),
            lines: Vec::new(),
            stack_map: self.map.clone(),
        };
        let sig = Signature {
            name: self.name,
            descriptor: self.desc,
            is_static: self.is_static,
        };
        decode_and_check(&sig, &attr, &pool().cp)
    }
}

/// `static int sum(int n) { int s = 0; for (int i = 0; i < n; i++) s += i;
/// return s; }`, as javac compiles it. Its loop fuses.
#[rustfmt::skip]
const SUM: [u8; 21] = [
    0x03, 0x3c,       // 0: iconst_0; istore_1
    0x03, 0x3d,       // 2: iconst_0; istore_2
    0x1c, 0x1a,       // 4: iload_2; iload_0
    0xa2, 0x00, 0x0d, // 6: if_icmpge 19
    0x1b, 0x1c, 0x60, // 9: iload_1; iload_2; iadd
    0x3c,             // 12: istore_1
    0x84, 0x02, 0x01, // 13: iinc 2 1
    0xa7, 0xff, 0xf4, // 16: goto 4
    0x1b, 0xac,       // 19: iload_1; ireturn
];

fn sum() -> Method {
    method(&SUM).desc("(I)I").locals(3).stack(2)
}

/// The loop's frames: two ints appended at 4, the same at 19.
const SUM_TABLE: [u8; 8] = [0, 2, 253, 0, 4, 1, 1, 14];

#[test]
fn a_method_starts_with_this_and_its_parameters() {
    let locals = |descriptor, is_static| {
        let sig = Signature {
            name: "m",
            descriptor,
            is_static,
        };
        initial_locals(&sig, &mut Budget::new())
    };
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

#[test]
fn straight_line_code_needs_no_map() {
    let add = method(&[0x1a, 0x1b, 0x60, 0xac]).desc("(II)I").locals(2);
    assert_eq!(add.check(), Ok(()));
    let [h, l] = ix(pool().int_field);
    let field = method(&[0x2a, 0xb4, h, l, 0xac]).desc("(LC;)I").locals(1);
    assert_eq!(field.check(), Ok(()));
}

#[test]
fn a_loop_passes_with_its_frames_in_either_format() {
    assert_eq!(sum().table(&SUM_TABLE).check(), Ok(()));
    #[rustfmt::skip]
    let cldc = [
        0, 2,
        0, 4, 0, 3, 1, 1, 1, 0, 0,
        0, 19, 0, 3, 1, 1, 1, 0, 0,
    ];
    assert_eq!(sum().cldc(&cldc).check(), Ok(()));
}

#[test]
fn a_method_whose_map_is_not_sound_is_refused() {
    assert_eq!(
        sum().table(&SUM_TABLE[..7]).check(),
        Err(Refusal::MapTruncated)
    );
    let mut several = sum();
    several.map = StackMap::Several;
    assert_eq!(several.check(), Err(Refusal::SeveralMaps));
    assert_eq!(
        sum().cldc(&[0, 1, 0, 7, 0, 0, 0, 0]).check(),
        Err(Refusal::FrameNotAtInstruction { offset: 7 })
    );
}

#[test]
fn code_that_does_not_decode_is_refused() {
    let verdict = method(&[0xfe]).check();
    assert!(matches!(verdict, Err(Refusal::BadCode(_))), "{verdict:?}");
}

#[test]
fn a_branch_target_without_a_frame_is_refused() {
    // Without a map, the loop's first branch goes to 19, after the goto.
    assert_eq!(sum().check(), Err(Refusal::NoFrameAfterTransfer { pc: 19 }));
    // With the frame at 19 alone, the goto back to 4 finds none.
    let at_19 = [0, 1, 255, 0, 19, 0, 3, 1, 1, 1, 0, 0];
    assert_eq!(
        sum().table(&at_19).check(),
        Err(Refusal::NoFrameAtTarget { pc: 4 })
    );
    // With the frame at 4 alone, the exit at 19 has none.
    assert_eq!(
        sum().table(&[0, 1, 253, 0, 4, 1, 1]).check(),
        Err(Refusal::NoFrameAfterTransfer { pc: 19 })
    );
}

#[test]
fn an_instruction_after_a_transfer_is_dead_code_unless_something_reaches_it() {
    // 0: goto 5; 3: fconst_0; 4: athrow; 5: return. Nothing reaches 3, so
    // it needs no frame and its athrow of a float is not checked.
    let dead = method(&[0xa7, 0, 5, 0x0b, 0xbf, 0xb1]).table(&[0, 1, 5]);
    assert_eq!(dead.check(), Ok(()));
    // 0: iconst_0; 1: ifeq 7; 4: goto 8; 7: return; 8: return. The ifeq
    // reaches 7, after the goto, and 7 has no frame.
    let code = [0x03, 0x99, 0, 6, 0xa7, 0, 4, 0xb1, 0xb1];
    assert_eq!(
        method(&code).table(&[0, 1, 8]).check(),
        Err(Refusal::NoFrameAfterTransfer { pc: 7 })
    );
    assert_eq!(method(&code).table(&[0, 2, 7, 0]).check(), Ok(()));
}

#[test]
fn kinds_that_do_not_match_a_frame_are_refused() {
    // The frame at 4 says local 1 is a float: the ints that fall in from 3
    // do not match it.
    let float_local = [0, 2, 255, 0, 4, 0, 3, 1, 2, 1, 0, 0, 14];
    assert_eq!(
        sum().table(&float_local).check(),
        Err(Refusal::FrameMismatch { pc: 4, from: 3 })
    );
    // The frame at 19 has an int on its stack: the branch at 6 has none.
    let int_on_stack = [0, 2, 253, 0, 4, 1, 1, 64 + 14, 1];
    assert_eq!(
        sum().table(&int_on_stack).check(),
        Err(Refusal::FrameMismatch { pc: 19, from: 6 })
    );
    // Top in a frame takes any kind, and then the local cannot be read.
    let top_local = [0, 2, 255, 0, 4, 0, 3, 1, 1, 0, 0, 0, 14];
    assert_eq!(
        sum().table(&top_local).check(),
        Err(Refusal::ReadsTop { pc: 4, local: 2 })
    );
    // The method's first locals must match a frame at offset 0.
    let at_0 = method(&[0x1a, 0x57, 0xb1]).desc("(I)V").locals(1);
    assert_eq!(at_0.table(&[0, 1, 0]).check(), Ok(()));
    let at_0 = method(&[0x1a, 0x57, 0xb1]).desc("(I)V").locals(1);
    assert_eq!(
        at_0.table(&[0, 1, 255, 0, 0, 0, 1, 2, 0, 0]).check(),
        Err(Refusal::FrameMismatch { pc: 0, from: 0 })
    );
}

#[test]
fn operands_of_another_kind_are_refused() {
    let p = pool();
    let wrong = |pc, expected, found| {
        Err(Refusal::WrongKind {
            pc,
            expected,
            found,
        })
    };
    let [ih, il] = ix(p.int_field);
    let [lh, ll] = ix(p.long_field);
    let [ch, cl] = ix(p.call);
    let [vh, vl] = ix(p.void_call);
    let cases: Vec<(&str, Vec<u8>, Result<(), Refusal>)> = vec![
        // iconst_0; fconst_0; iadd
        (
            "int arithmetic",
            vec![0x03, 0x0b, 0x60, 0x57, 0xb1],
            wrong(2, Int, Float),
        ),
        // lconst_1; lconst_1; lshl, whose count is an int
        (
            "long shift",
            vec![0x0a, 0x0a, 0x79, 0x58, 0x57, 0xb1],
            wrong(2, Int, Long),
        ),
        // iconst_0; iconst_0; l2i
        (
            "conversion",
            vec![0x03, 0x03, 0x88, 0x57, 0xb1],
            wrong(2, Long, Int),
        ),
        // dconst_0; dconst_0; lcmp
        (
            "compare",
            vec![0x0e, 0x0e, 0x94, 0x57, 0xb1],
            wrong(2, Long, Double),
        ),
        // fconst_0; istore_0
        ("istore", vec![0x0b, 0x3b, 0xb1], wrong(1, Int, Float)),
        // iconst_0; astore_0
        ("astore", vec![0x03, 0x4b, 0xb1], wrong(1, Ref, Int)),
        // iconst_0; iconst_0; iaload: the array is an int
        (
            "array",
            vec![0x03, 0x03, 0x2e, 0x57, 0xb1],
            wrong(2, Ref, Int),
        ),
        // aconst_null; fconst_0; iaload: the index is a float
        (
            "index",
            vec![0x01, 0x0b, 0x2e, 0x57, 0xb1],
            wrong(2, Int, Float),
        ),
        // iconst_1; newarray long; iconst_0; dconst_0; lastore
        (
            "array store",
            vec![0x04, 0xbc, 11, 0x03, 0x0e, 0x50, 0xb1],
            wrong(5, Long, Double),
        ),
        // iconst_0; getfield: the object is an int
        (
            "getfield",
            vec![0x03, 0xb4, ih, il, 0x57, 0xb1],
            wrong(1, Ref, Int),
        ),
        // aconst_null; fconst_0; putfield of an int field
        (
            "putfield",
            vec![0x01, 0x0b, 0xb5, ih, il, 0xb1],
            wrong(2, Int, Float),
        ),
        // iconst_0; iconst_0; putstatic of a long field
        (
            "putstatic",
            vec![0x03, 0x03, 0xb3, lh, ll, 0xb1],
            wrong(2, Long, Int),
        ),
        // iconst_0; dconst_0; aconst_null; invokestatic (IJLC;)D
        (
            "argument",
            vec![0x03, 0x0e, 0x01, 0xb8, ch, cl, 0x58, 0xb1],
            wrong(3, Long, Double),
        ),
        // iconst_0; invokevirtual ()V: the receiver is an int
        (
            "receiver",
            vec![0x03, 0xb6, vh, vl, 0xb1],
            wrong(1, Ref, Int),
        ),
        // iconst_0; monitorenter
        ("monitor", vec![0x03, 0xc2, 0xb1], wrong(1, Ref, Int)),
        // iconst_0; arraylength
        (
            "arraylength",
            vec![0x03, 0xbe, 0x57, 0xb1],
            wrong(1, Ref, Int),
        ),
        // iconst_0; athrow
        ("athrow", vec![0x03, 0xbf], wrong(1, Ref, Int)),
        // iconst_0; ifnull 5; return; 5: return
        (
            "ifnull",
            vec![0x03, 0xc6, 0, 4, 0xb1, 0xb1],
            wrong(1, Ref, Int),
        ),
        // aconst_null; aconst_null; if_icmpeq 6; return; 6: return
        (
            "if_icmpeq",
            vec![0x01, 0x01, 0x9f, 0, 4, 0xb1, 0xb1],
            wrong(2, Int, Ref),
        ),
    ];
    for (what, code, verdict) in cases {
        assert_eq!(method(&code).check(), verdict, "{what}");
    }
    // Returns of the method's width but another kind.
    assert_eq!(
        method(&[0x0b, 0xac]).desc("()I").check(),
        wrong(1, Int, Float)
    );
    assert_eq!(
        method(&[0x0e, 0xad]).desc("()J").check(),
        wrong(1, Long, Double)
    );
    assert_eq!(
        method(&[0x03, 0xb0]).desc("()LC;").check(),
        wrong(1, Ref, Int)
    );
}

#[test]
fn every_group_of_instructions_passes_with_the_right_kinds() {
    let p = pool();
    let [ch, cl] = ix(p.class);
    let [rh, rl] = ix(p.ref_field);
    let [lh, ll] = ix(p.long_field);
    let [dh, dl] = ix(p.double_field);
    let [fh, fl] = ix(p.float_field);
    let [mh, ml] = ix(p.call);
    let [vh, vl] = ix(p.void_call);
    let [sh, sl] = ix(p.string);
    #[rustfmt::skip]
    let groups: Vec<(&str, Vec<u8>)> = vec![
        ("constants", vec![
            0x02, 0x10, 0xff, 0x11, 0x01, 0x2c, 0x60, 0x60, 0x57, // iconst_m1 bipush sipush
            0x13, sh, sl, 0x01, 0x58,                            // ldc_w string, aconst_null
            0x09, 0x0e, 0x58, 0x58, 0x0b, 0x57,                  // lconst_0 dconst_0 fconst_0
            0xb1,
        ]),
        ("locals", vec![
            0x03, 0x3b, 0x1a, 0x57,       // istore_0 iload_0
            0x84, 0x00, 0x05,             // iinc 0 5
            0x09, 0x40, 0x1f, 0x58,       // lstore_1 lload_1
            0x0b, 0x46, 0x25, 0x57,       // fstore_3 fload_3
            0x0e, 0x48, 0x27, 0x58,       // dstore_1 dload_1, over the long
            0x01, 0x4b, 0x2a, 0x57,       // astore_0 aload_0
            0xb1,
        ]),
        ("arithmetic", vec![
            0x04, 0x05, 0x60, 0x85, 0x0a, 0x61, 0x89, 0x0c, 0x6a, 0x8d, // iadd i2l ladd l2f fmul f2d
            0x0f, 0x6f, 0x8e, 0x74, 0x91, 0x92, 0x93, 0x57,             // ddiv d2i ineg i2b i2c i2s
            0x0a, 0x04, 0x79, 0x58,                                     // lshl
            // f2l l2d d2f f2i i2f f2i i2d d2l l2f f2i i2l l2i i2d d2i
            0x0c, 0x8c, 0x8a, 0x90, 0x8b, 0x86, 0x8b, 0x87, 0x8f, 0x89, 0x8b, 0x85, 0x88, 0x87, 0x8e, 0x57,
            0x09, 0x0a, 0x94, 0x0b, 0x0c, 0x95, 0x0e, 0x0f, 0x98, 0x60, 0x60, 0x57, // lcmp fcmpl dcmpg
            0xb1,
        ]),
        ("arrays", vec![
            0x05, 0xbc, 10, 0x59, 0x03, 0x08, 0x4f, // newarray int, dup, iastore
            0x04, 0x2e, 0x57,                       // iaload
            0x04, 0xbd, ch, cl, 0x03, 0x32, 0x57,   // anewarray C, aaload
            0x04, 0xbc, 7, 0x03, 0x0e, 0x52,        // newarray double, dastore
            0x04, 0x04, 0xc5, ch, cl, 2, 0xbe, 0x57, // multianewarray, arraylength
            0xb1,
        ]),
        ("fields", vec![
            0xb2, rh, rl, 0x57,             // getstatic of a reference
            0x01, 0xb4, lh, ll, 0x58,       // getfield of a long
            0x01, 0x0f, 0xb5, dh, dl,       // putfield of a double
            0xb2, fh, fl, 0xb3, fh, fl,     // getstatic, putstatic of a float
            0xb1,
        ]),
        ("calls and objects", vec![
            0x03, 0x09, 0x01, 0xb8, mh, ml, 0x58, // invokestatic (IJLC;)D
            0xbb, ch, cl, 0x59, 0xb7, vh, vl,     // new C, dup, invokespecial ()V
            0xc0, ch, cl, 0xc1, ch, cl, 0x57,     // checkcast, instanceof
            0x01, 0xc2, 0x01, 0xc3,               // monitorenter, monitorexit
            0x01, 0xb6, vh, vl,                   // invokevirtual ()V
            0xb1,
        ]),
    ];
    for (what, code) in groups {
        assert_eq!(method(&code).check(), Ok(()), "{what}");
    }
}

#[test]
fn stack_operations_keep_longs_and_doubles_whole() {
    let splits = |pc| Err(Refusal::SplitsValue { pc });
    // lconst_0; pop; pop
    assert_eq!(method(&[0x09, 0x57, 0x57, 0xb1]).check(), splits(1));
    // lconst_0; dup; pop2; pop
    assert_eq!(method(&[0x09, 0x59, 0x58, 0x57, 0xb1]).check(), splits(1));
    // iconst_0; lconst_0; swap; pop2; pop
    assert_eq!(
        method(&[0x03, 0x09, 0x5f, 0x58, 0x57, 0xb1]).check(),
        splits(2)
    );
    // lconst_0; iconst_0; pop2: an int and half of the long
    assert_eq!(method(&[0x09, 0x03, 0x58, 0x57, 0xb1]).check(), splits(2));
    // Each form of each instruction, with the result stored at its kinds
    // from the top down: a form that put a kind in the wrong place would
    // store it at another kind.
    #[rustfmt::skip]
    let forms: [(&str, &[u8]); 12] = [
        ("dup_x1", &[0x03, 0x0b, 0x5a, 0x44, 0x3b, 0x45]),
        ("dup_x2 of three", &[0x03, 0x0b, 0x01, 0x5b, 0x4b, 0x44, 0x3d, 0x4e]),
        ("dup_x2 over a long", &[0x09, 0x03, 0x5b, 0x3b, 0x40, 0x3e]),
        ("dup2 of two", &[0x03, 0x0b, 0x5c, 0x43, 0x3c, 0x45, 0x3e]),
        ("dup2 of a long", &[0x09, 0x5c, 0x3f, 0x41]),
        ("dup2_x1 of three", &[0x03, 0x0b, 0x01, 0x5d, 0x4b, 0x44, 0x3d, 0x4e, 0x38, 4]),
        ("dup2_x1 of a long", &[0x03, 0x09, 0x5d, 0x3f, 0x3d, 0x42]),
        ("dup2_x2 of four", &[0x03, 0x0b, 0x01, 0x04, 0x5e, 0x3b, 0x4c, 0x45, 0x3e, 0x36, 4, 0x3a, 5]),
        ("dup2_x2 of a long over two", &[0x03, 0x0b, 0x09, 0x5e, 0x3f, 0x45, 0x3e, 0x37, 4]),
        ("dup2_x2 of two over a long", &[0x09, 0x03, 0x0b, 0x5e, 0x43, 0x3c, 0x41, 0x38, 4, 0x36, 5]),
        ("dup2_x2 of a double over a long", &[0x09, 0x0e, 0x5e, 0x47, 0x41, 0x39, 4]),
        ("swap", &[0x03, 0x0b, 0x5f, 0x3b, 0x44]),
    ];
    for (what, code) in forms {
        let mut code = code.to_vec();
        code.push(0xb1);
        assert_eq!(method(&code).locals(6).check(), Ok(()), "{what}");
    }
}

#[test]
fn reading_nothing_or_half_of_a_value_is_refused() {
    let top = |pc, local| Err(Refusal::ReadsTop { pc, local });
    let half = |pc, local| Err(Refusal::ReadsHalf { pc, local });
    assert_eq!(method(&[0x1a, 0x57, 0xb1]).check(), top(0, 0));
    let long = |code: &[u8]| method(code).desc("(J)V").locals(3);
    assert_eq!(long(&[0x1b, 0x57, 0xb1]).check(), half(0, 1));
    assert_eq!(long(&[0x1a, 0x57, 0xb1]).check(), half(0, 0));
    assert_eq!(long(&[0x22, 0x57, 0xb1]).check(), half(0, 0));
    assert_eq!(long(&[0x1f, 0x58, 0xb1]).check(), half(0, 1));
    assert_eq!(
        long(&[0x26, 0x58, 0xb1]).check(),
        Err(Refusal::WrongLocal {
            pc: 0,
            local: 0,
            expected: Double,
            found: Long
        })
    );
    assert_eq!(
        method(&[0x2a, 0x57, 0xb1]).desc("(I)V").check(),
        Err(Refusal::WrongLocal {
            pc: 0,
            local: 0,
            expected: Ref,
            found: Int
        })
    );
    assert_eq!(
        method(&[0x84, 0, 1, 0xb1]).desc("(F)V").check(),
        Err(Refusal::WrongLocal {
            pc: 0,
            local: 0,
            expected: Int,
            found: Float
        })
    );
}

#[test]
fn a_store_into_half_of_a_long_leaves_the_other_half_unreadable() {
    let long = |code: &[u8]| method(code).desc("(J)V").locals(3).check();
    // istore_1 over the second half: the first is gone.
    assert_eq!(
        long(&[0x03, 0x3c, 0x1e, 0x58, 0xb1]),
        Err(Refusal::ReadsTop { pc: 2, local: 0 })
    );
    // istore_0 over the first half: the second is gone.
    assert_eq!(
        long(&[0x03, 0x3b, 0x1b, 0x57, 0xb1]),
        Err(Refusal::ReadsTop { pc: 2, local: 1 })
    );
    assert_eq!(long(&[0x03, 0x3b, 0x1a, 0x57, 0xb1]), Ok(()));
    // lstore_1 over the second half: local 0 is gone, 1 and 2 are a long.
    assert_eq!(
        long(&[0x09, 0x40, 0x1e, 0x58, 0xb1]),
        Err(Refusal::ReadsTop { pc: 2, local: 0 })
    );
    assert_eq!(long(&[0x09, 0x40, 0x1f, 0x58, 0xb1]), Ok(()));
}

#[test]
fn code_only_a_frame_reaches_is_checked_too() {
    // 0: goto 4; 3: something with the frame at 3; 4: return. The decoder
    // does not walk 3, as nothing branches there, but the check does.
    let dead = |op: u8, frame: &[u8]| {
        let mut map = vec![0, 2];
        map.extend(frame);
        map.push(0);
        method(&[0xa7, 0, 4, op, 0xb1]).stack(1).table(&map).check()
    };
    assert_eq!(dead(0x57, &[3]), Err(Refusal::Underflow { pc: 3 }));
    assert_eq!(dead(0x03, &[67, 1]), Err(Refusal::Overflow { pc: 3 }));
    assert_eq!(dead(0xac, &[67, 1]), Err(Refusal::WrongReturn { pc: 3 }));
    // 0: return; 1: nop, with a frame, runs off the end.
    let off = method(&[0xb1, 0x00]).table(&[0, 1, 1]);
    assert_eq!(off.check(), Err(Refusal::FallsOffEnd));
    // 0: return; 1: aconst_null; 2: getfield of a text entry; pop; return.
    let [th, tl] = ix(pool().text);
    let bad = method(&[0xb1, 0x01, 0xb4, th, tl, 0x57, 0xb1]).table(&[0, 1, 1]);
    assert_eq!(
        bad.check(),
        Err(Refusal::BadConstant {
            pc: 2,
            index: pool().text
        })
    );
}

#[test]
fn switches_need_frames_at_every_target() {
    // 0: iload_0; 1: tableswitch 0 to 1: 24, 25, default 26.
    let mut code = vec![0x1a, 0xaa, 0, 0];
    for v in [25i32, 0, 1, 23, 24] {
        code.extend(v.to_be_bytes());
    }
    code.extend([0xb1, 0xb1, 0xb1]);
    let all = [0, 3, 255, 0, 24, 0, 1, 1, 0, 0, 0, 0];
    let switch = || method(&code).desc("(I)V").locals(1);
    assert_eq!(switch().table(&all).check(), Ok(()));
    assert_eq!(
        switch()
            .table(&[0, 2, 255, 0, 24, 0, 1, 1, 0, 0, 1])
            .check(),
        Err(Refusal::NoFrameAfterTransfer { pc: 25 })
    );
    let mut float_key = switch().table(&all);
    float_key.code[0] = 0x22;
    float_key.desc = "(F)V";
    let float_frames = [0, 3, 255, 0, 24, 0, 1, 2, 0, 0, 0, 0];
    assert_eq!(
        float_key.table(&float_frames).check(),
        Err(Refusal::WrongKind {
            pc: 1,
            expected: Int,
            found: Float
        })
    );
}

#[test]
fn exception_handlers_need_frames_that_hold_the_exception() {
    // 0: iconst_0; istore_0; 2: return; 3: astore_1; return. Everything
    // from 0 to 2 goes to 3.
    let [ch, cl] = ix(pool().class);
    let code = [0x03, 0x3b, 0xb1, 0x4c, 0xb1];
    let guarded = || method(&code).locals(2).stack(1).handler(0, 2, 3);
    assert_eq!(guarded().check(), Err(Refusal::NoFrameAtHandler { pc: 3 }));
    let exception = [0, 1, 255, 0, 3, 0, 0, 0, 1, 7, ch, cl];
    assert_eq!(guarded().table(&exception).check(), Ok(()));
    assert_eq!(
        guarded().table(&[0, 1, 3]).check(),
        Err(Refusal::HandlerStack { pc: 3 })
    );
    assert_eq!(
        guarded().table(&[0, 1, 67, 1]).check(),
        Err(Refusal::HandlerStack { pc: 3 })
    );
    // A handler whose frame says local 0 is an int: at 0 it holds nothing.
    let int_local = [0, 1, 255, 0, 3, 0, 1, 1, 0, 1, 7, ch, cl];
    assert_eq!(
        guarded().table(&int_local).check(),
        Err(Refusal::HandlerMismatch { pc: 0, handler: 3 })
    );
    // Covering only the return at 2, where local 0 is an int, it matches.
    let late = method(&code).locals(2).stack(1).handler(2, 3, 3);
    assert_eq!(late.table(&int_local).check(), Ok(()));
}

#[test]
fn subroutines_are_refused_wherever_they_are() {
    // jsr 4; return; 4: astore_0; ret 0
    let jsr = method(&[0xa8, 0, 4, 0xb1, 0x4b, 0xa9, 0])
        .locals(1)
        .stack(1);
    assert_eq!(jsr.check(), Err(Refusal::Subroutine { pc: 0 }));
    // jsr_w 6; return; 6: astore_0; ret 0
    let wide = method(&[0xc9, 0, 0, 0, 6, 0xb1, 0x4b, 0xa9, 0])
        .locals(1)
        .stack(1);
    assert_eq!(wide.check(), Err(Refusal::Subroutine { pc: 0 }));
    // A ret no path reaches.
    let dead = method(&[0xb1, 0xa9, 0]).locals(1);
    assert_eq!(dead.check(), Err(Refusal::Subroutine { pc: 1 }));
}

#[test]
fn methods_past_the_size_limits_are_refused() {
    let mut code = vec![0; MAX_CODE - 1];
    code.push(0xb1);
    assert_eq!(method(&code).check(), Ok(()));
    code.insert(0, 0);
    assert_eq!(
        method(&code).check(),
        Err(Refusal::CodeTooLong {
            bytes: MAX_CODE + 1
        })
    );
    assert_eq!(method(&[0xb1]).locals(1000).stack(24).check(), Ok(()));
    assert_eq!(
        method(&[0xb1]).locals(1000).stack(25).check(),
        Err(Refusal::TooManySlots { slots: 1025 })
    );
}

#[test]
fn class_initializers_are_refused() {
    let mut clinit = method(&[0xb1]);
    clinit.name = "<clinit>";
    assert_eq!(clinit.check(), Err(Refusal::ClassInit));
    // A constructor is checked as any other method.
    let [vh, vl] = ix(pool().void_call);
    let mut init = method(&[0x2a, 0xb7, vh, vl, 0xb1]);
    init.name = "<init>";
    init.is_static = false;
    assert_eq!(init.check(), Ok(()));
}

#[test]
fn the_budget_bounds_the_work_on_a_crafted_method() {
    // 1000 locals, 1000 instructions and 64 handlers that each cover all
    // of them, with a frame of 1000 locals: every instruction compares
    // its locals with every handler's.
    let mut code = vec![0; 1000];
    code.extend([0xb1, 0x57, 0xb1]);
    let mut map = vec![0, 1, 255, 0x03, 0xe9, 0x03, 0xe8];
    map.extend([0; 1000]);
    map.extend([0, 1, 5]);
    let mut crafted = method(&code).locals(1000).stack(1).table(&map);
    for _ in 0..64 {
        crafted = crafted.handler(0, 1000, 1001);
    }
    assert_eq!(crafted.check(), Err(Refusal::TooCostly));
    // With one handler it is cheap.
    let mut one = method(&code).locals(1000).stack(1).table(&map);
    one = one.handler(0, 1000, 1001);
    assert_eq!(one.check(), Ok(()));
}

#[test]
fn every_refusal_says_why_in_words() {
    let p = pool();
    let refusals = [
        Refusal::ClassInit,
        Refusal::WrongKind {
            pc: 3,
            expected: Int,
            found: Float,
        },
        Refusal::NoFrameAfterTransfer { pc: 19 },
        Refusal::BadConstant {
            pc: 2,
            index: p.text,
        },
    ];
    let texts: Vec<String> = refusals.iter().map(ToString::to_string).collect();
    assert_eq!(texts[0], "a class initializer runs once");
    assert_eq!(
        texts[1],
        "the instruction at 3 takes an int and finds a float"
    );
    assert!(texts[2].contains("19"), "{}", texts[2]);
    assert!(texts[3].contains("constant pool entry"), "{}", texts[3]);
}
