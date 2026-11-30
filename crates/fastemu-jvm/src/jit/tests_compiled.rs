//! Compiled code in a machine: methods compile and give the
//! interpreter's results, leave for the interpreter where they must, reach
//! safepoints in their loops, are entered in the middle of a loop, and a
//! panic in a helper ends only its own game.
//!
//! The classes are assembled here, with CLDC stack maps, so each test has
//! exactly the code it needs.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fastemu_core::{LogLevel, LogLine};

use super::enter;
use crate::{JitConfig, JitMode, JitStats, MemorySource, Throw, Value, Vm, VmConfig};

/// CLDC stack map kinds.
const INT: u8 = 1;
const LONG: u8 = 4;

/// A static method to assemble: its name, descriptor, `max_stack`,
/// `max_locals`, code, and frames (offset, local kinds, stack kinds).
struct M {
    name: &'static str,
    desc: &'static str,
    stack: u16,
    locals: u16,
    code: Vec<u8>,
    frames: Vec<(u16, Vec<u8>, Vec<u8>)>,
}

/// Class `J` with `methods`, version 49, with a `StackMap` in each
/// method's code.
fn class(methods: &[M]) -> Vec<u8> {
    class_with(0x0021, methods)
}

/// Class `J` with access flags `flags` and `methods`, as [`class`] makes
/// it. Its pool holds the names, then `J`'s entry, at
/// `5 + 2 * methods.len()`, and `Object`'s.
fn class_with(flags: u16, methods: &[M]) -> Vec<u8> {
    let mut pool: Vec<Vec<u8>> = Vec::new();
    let mut utf8 = |s: &str| {
        let mut e = vec![1];
        e.extend((s.len() as u16).to_be_bytes());
        e.extend(s.as_bytes());
        pool.push(e);
        pool.len() as u16
    };
    let this = utf8("J");
    let object = utf8("java/lang/Object");
    let code_name = utf8("Code");
    let map_name = utf8("StackMap");
    let names: Vec<(u16, u16)> = methods
        .iter()
        .map(|m| (utf8(m.name), utf8(m.desc)))
        .collect();
    pool.push(vec![7, 0, this as u8]);
    let this_class = pool.len() as u16;
    pool.push(vec![7, 0, object as u8]);
    let super_class = pool.len() as u16;

    let mut b = vec![0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 49];
    b.extend((pool.len() as u16 + 1).to_be_bytes());
    for e in &pool {
        b.extend(e);
    }
    b.extend(flags.to_be_bytes());
    b.extend(this_class.to_be_bytes());
    b.extend(super_class.to_be_bytes());
    b.extend([0, 0, 0, 0]);
    b.extend((methods.len() as u16).to_be_bytes());
    for (m, &(name, desc)) in methods.iter().zip(&names) {
        let mut map = Vec::new();
        map.extend((m.frames.len() as u16).to_be_bytes());
        for (offset, locals, stack) in &m.frames {
            map.extend(offset.to_be_bytes());
            map.extend((locals.len() as u16).to_be_bytes());
            map.extend(locals);
            map.extend((stack.len() as u16).to_be_bytes());
            map.extend(stack);
        }
        let mut code = Vec::new();
        code.extend(m.stack.to_be_bytes());
        code.extend(m.locals.to_be_bytes());
        code.extend((m.code.len() as u32).to_be_bytes());
        code.extend(&m.code);
        code.extend([0, 0, 0, 1]);
        code.extend(map_name.to_be_bytes());
        code.extend((map.len() as u32).to_be_bytes());
        code.extend(map);
        b.extend([0x00, 0x09]);
        b.extend(name.to_be_bytes());
        b.extend(desc.to_be_bytes());
        b.extend([0, 1]);
        b.extend(code_name.to_be_bytes());
        b.extend((code.len() as u32).to_be_bytes());
        b.extend(code);
    }
    b.extend([0, 0]);
    b
}

/// `static int sum(int n)`: the sum of 0 to `n - 1`, in a loop.
fn sum() -> M {
    M {
        name: "sum",
        desc: "(I)I",
        stack: 2,
        locals: 3,
        #[rustfmt::skip]
        code: vec![
            0x03, 0x3c,             // 0: iconst_0 istore_1
            0x03, 0x3d,             // 2: iconst_0 istore_2
            0x1c, 0x1a,             // 4: iload_2 iload_0
            0xa2, 0x00, 0x0d,       // 6: if_icmpge 19
            0x1b, 0x1c, 0x60, 0x3c, // 9: iload_1 iload_2 iadd istore_1
            0x84, 0x02, 0x01,       // 13: iinc 2 1
            0xa7, 0xff, 0xf4,       // 16: goto 4
            0x1b, 0xac,             // 19: iload_1 ireturn
        ],
        frames: vec![(4, vec![INT; 3], vec![]), (19, vec![INT; 3], vec![])],
    }
}

/// `static long mix(long x, int n)`: `n` rounds of `x ^= x << 13; x *=
/// 31`.
fn mix() -> M {
    M {
        name: "mix",
        desc: "(JI)J",
        stack: 5,
        locals: 3,
        #[rustfmt::skip]
        code: vec![
            0x1c, 0x9e, 0x00, 0x16, // 0: iload_2 ifle 23
            0x1e, 0x1e, 0x10, 0x0d, // 4: lload_0 lload_0 bipush 13
            0x79, 0x83, 0x3f,       // 8: lshl lxor lstore_0
            0x1e, 0x10, 0x1f, 0x85, // 11: lload_0 bipush 31 i2l
            0x69, 0x3f,             // 15: lmul lstore_0
            0x84, 0x02, 0xff,       // 17: iinc 2 -1
            0xa7, 0xff, 0xec,       // 20: goto 0
            0x1e, 0xad,             // 23: lload_0 lreturn
        ],
        frames: vec![(0, vec![LONG, INT], vec![]), (23, vec![LONG, INT], vec![])],
    }
}

/// `static int div(int a, int b)` and `rem`: `a / b` and `a % b`.
fn div(name: &'static str, op: u8) -> M {
    M {
        name,
        desc: "(II)I",
        stack: 2,
        locals: 2,
        code: vec![0x1a, 0x1b, op, 0xac],
        frames: vec![],
    }
}

/// `static int nullLoad()`: `((int[]) null)[0]`, which the interpreter
/// runs.
fn null_load() -> M {
    M {
        name: "nullLoad",
        desc: "()I",
        stack: 2,
        locals: 0,
        code: vec![0x01, 0x03, 0x2e, 0xac],
        frames: vec![],
    }
}

/// `static void forever()`: a loop with no end.
fn forever() -> M {
    M {
        name: "forever",
        desc: "()V",
        stack: 0,
        locals: 0,
        code: vec![0xa7, 0x00, 0x00],
        frames: vec![(0, vec![], vec![])],
    }
}

/// `static int pick(int k)`: a `tableswitch` over 1 to 3, and for any
/// other key a `lookupswitch` over -5, 100 and 7000.
fn pick() -> M {
    #[rustfmt::skip]
    let code = vec![
        0x1a,                               // 0: iload_0
        0xaa, 0x00, 0x00,                   // 1: tableswitch, padded to 4
        0x00, 0x00, 0x00, 0x24,             // 4: default 37
        0x00, 0x00, 0x00, 0x01,             // 8: low 1
        0x00, 0x00, 0x00, 0x03,             // 12: high 3
        0x00, 0x00, 0x00, 0x1b,             // 16: 1 -> 28
        0x00, 0x00, 0x00, 0x1e,             // 20: 2 -> 31
        0x00, 0x00, 0x00, 0x21,             // 24: 3 -> 34
        0x10, 0x0b, 0xac,                   // 28: bipush 11 ireturn
        0x10, 0x16, 0xac,                   // 31: bipush 22 ireturn
        0x10, 0x21, 0xac,                   // 34: bipush 33 ireturn
        0x1a,                               // 37: iload_0
        0xab, 0x00,                         // 38: lookupswitch, padded to 40
        0x00, 0x00, 0x00, 0x28,             // 40: default 78
        0x00, 0x00, 0x00, 0x03,             // 44: 3 pairs
        0xff, 0xff, 0xff, 0xfb, 0x00, 0x00, 0x00, 0x22, // 48: -5 -> 72
        0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x24, // 56: 100 -> 74
        0x00, 0x00, 0x1b, 0x58, 0x00, 0x00, 0x00, 0x26, // 64: 7000 -> 76
        0x04, 0xac,                         // 72: iconst_1 ireturn
        0x05, 0xac,                         // 74: iconst_2 ireturn
        0x06, 0xac,                         // 76: iconst_3 ireturn
        0x02, 0xac,                         // 78: iconst_m1 ireturn
    ];
    M {
        name: "pick",
        desc: "(I)I",
        stack: 1,
        locals: 1,
        code,
        frames: [28, 31, 34, 37, 72, 74, 76, 78]
            .into_iter()
            .map(|o| (o, vec![INT], vec![]))
            .collect(),
    }
}

/// `static long shuffle(int a, long b)`: the stack instructions on a mix
/// of `int` and `long` values.
fn shuffle() -> M {
    M {
        name: "shuffle",
        desc: "(IJ)J",
        stack: 6,
        locals: 3,
        #[rustfmt::skip]
        code: vec![
            0x1f, 0x1a, 0x5b, 0x85, // 0: lload_1 iload_0 dup_x2 i2l
            0x61, 0x5d, 0x58, 0x85, // 4: ladd dup2_x1 pop2 i2l
            0x69, 0x1a, 0x06, 0x5f, // 8: lmul iload_0 iconst_3 swap
            0x64, 0x85, 0x5e, 0x58, // 12: isub i2l dup2_x2 pop2
            0x65, 0x5c, 0x61, 0xad, // 16: lsub dup2 ladd lreturn
        ],
        frames: vec![],
    }
}

/// `static int alloc(int n)`: makes `n` arrays of one `int`, and adds
/// their lengths.
fn alloc() -> M {
    M {
        name: "alloc",
        desc: "(I)I",
        stack: 2,
        locals: 3,
        #[rustfmt::skip]
        code: vec![
            0x03, 0x3c,             // 0: iconst_0 istore_1
            0x03, 0x3d,             // 2: iconst_0 istore_2
            0x1c, 0x1a,             // 4: iload_2 iload_0
            0xa2, 0x00, 0x10,       // 6: if_icmpge 22
            0x1b, 0x04,             // 9: iload_1 iconst_1
            0xbc, 0x0a,             // 11: newarray int
            0xbe, 0x60, 0x3c,       // 13: arraylength iadd istore_1
            0x84, 0x02, 0x01,       // 16: iinc 2 1
            0xa7, 0xff, 0xf1,       // 19: goto 4
            0x1b, 0xac,             // 22: iload_1 ireturn
        ],
        frames: vec![(4, vec![INT; 3], vec![]), (22, vec![INT; 3], vec![])],
    }
}

/// `static Object make()`: `new J`, which is entry 7 of a class of this
/// method alone.
fn make() -> M {
    M {
        name: "make",
        desc: "()Ljava/lang/Object;",
        stack: 1,
        locals: 0,
        code: vec![0xbb, 0x00, 0x07, 0xb0],
        frames: vec![],
    }
}

/// The methods every test's class holds.
fn methods() -> Vec<M> {
    vec![
        sum(),
        mix(),
        div("div", 0x6c),
        div("rem", 0x70),
        null_load(),
        forever(),
        pick(),
        shuffle(),
    ]
}

fn vm_with(mode: JitMode, call_threshold: u32, lines: Option<Arc<Mutex<Vec<LogLine>>>>) -> Vm {
    let heap = VmConfig::default().heap_bytes;
    vm_of(class(&methods()), heap, mode, call_threshold, lines)
}

/// A machine whose class `J` is `j`, on a heap of `heap` bytes.
fn vm_of(
    j: Vec<u8>,
    heap: usize,
    mode: JitMode,
    call_threshold: u32,
    lines: Option<Arc<Mutex<Vec<LogLine>>>>,
) -> Vm {
    let mut source = MemorySource::new();
    source.add_class("J", j);
    let config = VmConfig {
        heap_bytes: heap,
        log: Arc::new(move |line| {
            if let Some(lines) = &lines {
                lines.lock().unwrap().push(line);
            }
        }),
        jit: JitConfig {
            mode,
            call_threshold,
            background: false,
            ..JitConfig::default()
        },
        ..VmConfig::default()
    };
    Vm::new(config, Arc::new(source), Vec::new())
}

/// Calls `J.<name>` with `args` on an attached thread.
fn call(vm: &Vm, name: &str, desc: &str, args: &[Value]) -> Result<Value, String> {
    vm.attach("test", |ctx| match ctx.call_static("J", name, desc, args) {
        Ok(v) => Ok(v),
        Err(Throw::Exception(e)) => Err(ctx.describe_exception(e)),
        Err(Throw::Stop) => Err("stopped".to_owned()),
    })
}

/// The answers of every method to a few arguments.
fn answers(vm: &Vm) -> Vec<Result<Value, String>> {
    let mut all = Vec::new();
    for n in [0, 1, 10, 5000] {
        all.push(call(vm, "sum", "(I)I", &[Value::Int(n)]));
    }
    for (x, n) in [(1, 0), (0x1234_5678_9abc, 7), (-1, 100)] {
        all.push(call(vm, "mix", "(JI)J", &[Value::Long(x), Value::Int(n)]));
    }
    for (a, b) in [(7, 2), (-7, 2), (i32::MIN, -1), (5, 0), (i32::MAX, -1)] {
        all.push(call(vm, "div", "(II)I", &[Value::Int(a), Value::Int(b)]));
        all.push(call(vm, "rem", "(II)I", &[Value::Int(a), Value::Int(b)]));
    }
    all.push(call(vm, "nullLoad", "()I", &[]));
    for k in [i32::MIN, -5, 0, 1, 2, 3, 4, 100, 7000, 7001] {
        all.push(call(vm, "pick", "(I)I", &[Value::Int(k)]));
    }
    for (a, b) in [(5, 100), (-3, i64::MIN), (0, 0)] {
        all.push(call(
            vm,
            "shuffle",
            "(IJ)J",
            &[Value::Int(a), Value::Long(b)],
        ));
    }
    all
}

#[test]
fn compiled_methods_answer_as_the_interpreter_does() {
    let interpreted = vm_with(JitMode::Off, 1000, None);
    let compiled = vm_with(JitMode::Eager, 1000, None);
    let want = answers(&interpreted);
    assert_eq!(answers(&compiled), want);
    assert_eq!(
        want[0..4],
        [
            Ok(Value::Int(0)),
            Ok(Value::Int(0)),
            Ok(Value::Int(45)),
            Ok(Value::Int(12_497_500))
        ]
    );
    let stats = compiled.jit_stats();
    assert_eq!(
        (stats.compiled, stats.refused, stats.failed),
        (7, 0, 0),
        "{stats:?}"
    );
    // The division by zero and the null array left for the interpreter,
    // which threw.
    assert_eq!(stats.exits, 3, "{stats:?}");
    assert_eq!(interpreted.jit_stats().compiled, 0);
}

#[test]
fn a_loop_entered_from_the_interpreter_finishes_in_compiled_code() {
    // Calls never make `sum` hot; its loop does, at its second run of the
    // budget, and the interpreter goes on in the compiled loop at the
    // third.
    let vm = vm_with(JitMode::On, 0, None);
    let n = 100_000;
    let got = call(&vm, "sum", "(I)I", &[Value::Int(n)]);
    let want = (0..i64::from(n)).sum::<i64>() as i32;
    assert_eq!(got, Ok(Value::Int(want)));
    let stats = vm.jit_stats();
    assert_eq!(
        (stats.hot_by_loops, stats.compiled, stats.loops_entered),
        (1, 1, 1),
        "{stats:?}"
    );
}

#[test]
fn a_method_longer_than_the_limit_stays_interpreted() {
    let mut source = MemorySource::new();
    source.add_class("J", class(&methods()));
    let config = VmConfig {
        log: Arc::new(|_| {}),
        jit: JitConfig {
            mode: JitMode::Eager,
            max_insns: 0,
            ..JitConfig::default()
        },
        ..VmConfig::default()
    };
    let vm = Vm::new(config, Arc::new(source), Vec::new());
    assert_eq!(
        call(&vm, "sum", "(I)I", &[Value::Int(10)]),
        Ok(Value::Int(45))
    );
    let stats = vm.jit_stats();
    assert_eq!(
        (stats.hot_by_calls, stats.compiled, stats.refused),
        (1, 0, 1),
        "{stats:?}"
    );
}

/// Waits until `vm`'s threads all wait, as a pause leaves them.
fn parks(vm: &Vm) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if let Some(a) = vm.activity()
            && a.threads > 0
            && a.waiting == a.threads
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn a_compiled_loop_pauses_and_stops() {
    let vm = vm_with(JitMode::Eager, 1000, None);
    vm.spawn("spin", |ctx| {
        ctx.call_static("J", "forever", "()V", &[]).map(drop)
    })
    .expect("the thread starts");
    vm.pause();
    assert!(parks(&vm), "the loop reached a safepoint and parked");
    vm.resume();
    vm.stop();
    assert!(
        vm.wait_finished(Some(Duration::from_secs(10))),
        "the loop stopped"
    );
    assert_eq!(vm.jit_stats().compiled, 1);
}

#[test]
fn a_panic_in_a_helper_ends_only_its_own_game() {
    let lines: Arc<Mutex<Vec<LogLine>>> = Arc::default();
    let broken = vm_with(JitMode::Eager, 1000, Some(Arc::clone(&lines)));
    let other = vm_with(JitMode::Eager, 1000, None);
    enter::tests::PANIC_IN.store(broken.shared.id, Ordering::Relaxed);
    broken
        .spawn("spin", |ctx| {
            ctx.call_static("J", "forever", "()V", &[]).map(drop)
        })
        .expect("the thread starts");
    assert!(
        broken.wait_finished(Some(Duration::from_secs(10))),
        "the thread ended"
    );
    assert!(broken.is_stopping(), "the panic stopped its machine");
    let logged = lines.lock().unwrap();
    assert!(
        logged
            .iter()
            .any(|l| l.level == LogLevel::Err && l.text.contains("internal error")),
        "{logged:?}"
    );
    drop(logged);
    // The other game runs on, compiled.
    assert_eq!(
        call(&other, "sum", "(I)I", &[Value::Int(10)]),
        Ok(Value::Int(45))
    );
    assert!(other.jit_stats().compiled >= 1);
}

#[test]
fn a_hot_method_whose_check_always_fails_compiles_and_throws_as_interpreted() {
    let vm = vm_with(JitMode::On, 2, None);
    for _ in 0..3 {
        let thrown = call(&vm, "nullLoad", "()I", &[]).unwrap_err();
        assert!(thrown.contains("NullPointerException"), "{thrown}");
        call(&vm, "div", "(II)I", &[Value::Int(9), Value::Int(3)]).unwrap();
    }
    let stats = vm.jit_stats();
    // `nullLoad`'s array load leaves for the interpreter at the check, and
    // `div` for a zero divisor. Both compile.
    assert_eq!((stats.compiled, stats.refused), (2, 0), "{stats:?}");
}

#[test]
fn methods_compile_once_hot_and_not_before() {
    let vm = vm_with(JitMode::On, 3, None);
    for _ in 0..2 {
        call(&vm, "sum", "(I)I", &[Value::Int(5)]).unwrap();
    }
    assert_eq!(vm.jit_stats().compiled, 0);
    call(&vm, "sum", "(I)I", &[Value::Int(5)]).unwrap();
    let stats: JitStats = vm.jit_stats();
    assert_eq!(
        (stats.compiled, stats.code_bytes > 0),
        (1, true),
        "{stats:?}"
    );
}

#[test]
fn compiled_code_makes_objects_itself_and_leaves_collections_to_the_interpreter() {
    // 256 KiB of heap and 16 bytes an array: a collection about every
    // 14000 arrays.
    let vm = vm_of(class(&[alloc()]), 256 << 10, JitMode::Eager, 1000, None);
    enter::tests::COUNT_IN.store(vm.shared.id, Ordering::Relaxed);
    let n = 200_000;
    let got = call(&vm, "alloc", "(I)I", &[Value::Int(n)]);
    assert_eq!(got, Ok(Value::Int(n)));
    let made = enter::tests::MADE.load(Ordering::Relaxed);
    let collections = vm.heap_stats().collections;
    assert!(collections >= 10, "{collections} collections");
    // Every array the helper made, but those whose allocation found a
    // collection asked for: those ran in the interpreter's path, which
    // collected first.
    let n = n as u64;
    assert!(
        made <= n && made + collections >= n,
        "{made} of {n} arrays made by the helper, {collections} collections"
    );
    assert_eq!(vm.jit_stats().compiled, 1);
}

#[test]
fn new_of_an_abstract_class_throws_compiled_as_interpreted() {
    // Abstract `J`: the third call is compiled, with `J` resolved and
    // initialized.
    let vm = vm_of(class_with(0x0421, &[make()]), 1 << 20, JitMode::On, 2, None);
    for _ in 0..4 {
        let thrown = call(&vm, "make", "()Ljava/lang/Object;", &[]).unwrap_err();
        assert_eq!(thrown, "java.lang.InstantiationError: J");
    }
    let stats = vm.jit_stats();
    assert_eq!((stats.compiled, stats.refused), (1, 0), "{stats:?}");
}

#[test]
fn a_panic_in_an_allocation_helper_ends_only_its_own_game() {
    let lines: Arc<Mutex<Vec<LogLine>>> = Arc::default();
    let heap = VmConfig::default().heap_bytes;
    let broken = vm_of(
        class(&[alloc()]),
        heap,
        JitMode::Eager,
        1000,
        Some(Arc::clone(&lines)),
    );
    let other = vm_of(class(&[alloc()]), heap, JitMode::Eager, 1000, None);
    enter::tests::ALLOC_PANIC_IN.store(broken.shared.id, Ordering::Relaxed);
    broken
        .spawn("alloc", |ctx| {
            ctx.call_static("J", "alloc", "(I)I", &[Value::Int(10)])
                .map(drop)
        })
        .expect("the thread starts");
    assert!(
        broken.wait_finished(Some(Duration::from_secs(10))),
        "the thread ended"
    );
    assert!(broken.is_stopping(), "the panic stopped its machine");
    let logged = lines.lock().unwrap();
    assert!(
        logged
            .iter()
            .any(|l| l.level == LogLevel::Err && l.text.contains("internal error")),
        "{logged:?}"
    );
    drop(logged);
    assert_eq!(
        call(&other, "alloc", "(I)I", &[Value::Int(10)]),
        Ok(Value::Int(10))
    );
}

/// `static int longSum(int n, int d)`: `n` rounds of adding 1 600 times,
/// over `d`. Its 613 instructions compile with the settings of long
/// methods.
fn long_sum() -> M {
    const ADDS: i16 = 600;
    let end: i16 = 15 + 3 * ADDS;
    #[rustfmt::skip]
    let mut code = vec![
        0x03, 0x3d,             // 0: iconst_0 istore_2
        0x03, 0x3e,             // 2: iconst_0 istore_3
        0x1d, 0x1a,             // 4: iload_3 iload_0
        0xa2,                   // 6: if_icmpge end
    ];
    code.extend((end - 6).to_be_bytes());
    for _ in 0..ADDS {
        code.extend([0x84, 0x02, 0x01]); // iinc 2 1
    }
    code.extend([0x84, 0x03, 0x01, 0xa7]); // iinc 3 1, goto 4
    code.extend((4 - (end - 3)).to_be_bytes());
    code.extend([0x1c, 0x1b, 0x6c, 0xac]); // end: iload_2 iload_1 idiv ireturn
    M {
        name: "longSum",
        desc: "(II)I",
        stack: 2,
        locals: 4,
        code,
        frames: vec![
            (4, vec![INT; 4], vec![]),
            (end as u16, vec![INT; 4], vec![]),
        ],
    }
}

/// A machine whose class `J` is `j` and whose methods compile once hot, on
/// the compile thread while the game goes on, as a player runs them.
fn background_vm(j: Vec<u8>, call_threshold: u32) -> Vm {
    let mut source = MemorySource::new();
    source.add_class("J", j);
    let config = VmConfig {
        log: Arc::new(|_| {}),
        jit: JitConfig {
            mode: JitMode::On,
            call_threshold,
            ..JitConfig::default()
        },
        ..VmConfig::default()
    };
    Vm::new(config, Arc::new(source), Vec::new())
}

/// Whether the compile thread makes the machine code of `vm`, which
/// compiles in the background: `FASTEMU_JIT_STRICT=1` compiles on the
/// calling thread, and a system that refuses compiling compiles nothing.
fn in_background(vm: &Vm) -> bool {
    !super::strict() && vm.jit_stats().mode == JitMode::On
}

/// Waits up to 10 seconds for `done`, and says whether it came.
fn until(done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn a_long_method_runs_interpreted_until_the_compile_thread_installs_its_code() {
    let vm = background_vm(class(&[long_sum()]), 2);
    if !in_background(&vm) {
        return;
    }
    let hold = super::worker::Hold::new();
    let sum = |d: i32| call(&vm, "longSum", "(II)I", &[Value::Int(10), Value::Int(d)]);
    // The second call makes it hot, and its job waits in the queue.
    assert_eq!(sum(1), Ok(Value::Int(6000)));
    assert_eq!(sum(2), Ok(Value::Int(3000)));
    let stats = vm.jit_stats();
    assert_eq!(
        (stats.hot_by_calls, stats.compiles_waiting, stats.compiled),
        (1, 1, 0),
        "{stats:?}"
    );
    assert_eq!(super::worker::queued(Some(&vm)), 1);
    // Interpreted meanwhile: a division by zero throws where it is.
    let zero = Err("java.lang.ArithmeticException: / by zero".to_owned());
    assert_eq!(sum(3), Ok(Value::Int(2000)));
    assert_eq!(sum(0), zero);
    assert_eq!(vm.jit_stats().exits, 0);
    drop(hold);
    assert!(
        until(|| vm.jit_stats().compiles_waiting == 0),
        "{:?}",
        vm.jit_stats()
    );
    let stats = vm.jit_stats();
    assert_eq!(
        (
            stats.compiled,
            stats.refused,
            stats.failed,
            stats.code_bytes > 0
        ),
        (1, 0, 0, true),
        "{stats:?}"
    );
    // Compiled from the next call: the same answers, and the division by
    // zero leaves for the interpreter, which throws.
    assert_eq!(sum(1), Ok(Value::Int(6000)));
    assert_eq!(sum(3), Ok(Value::Int(2000)));
    assert_eq!(sum(0), zero);
    assert_eq!(vm.jit_stats().exits, 1);
}

#[test]
fn a_machine_freed_with_compiles_waiting_frees_them_at_once() {
    let vm = background_vm(class(&[sum(), mix()]), 2);
    if !in_background(&vm) {
        return;
    }
    let hold = super::worker::Hold::new();
    for _ in 0..2 {
        call(&vm, "sum", "(I)I", &[Value::Int(5)]).unwrap();
        call(&vm, "mix", "(JI)J", &[Value::Long(3), Value::Int(2)]).unwrap();
    }
    assert_eq!(vm.jit_stats().compiles_waiting, 2);
    assert_eq!(super::worker::queued(Some(&vm)), 2);
    let methods: Vec<std::sync::Weak<crate::class::Method>> = {
        let state = vm.shared.state.lock();
        let j = state.classes.lookup("J").expect("J is loaded");
        let class = state.classes.get(j);
        [("sum", "(I)I"), ("mix", "(JI)J")]
            .iter()
            .map(|&(name, desc)| Arc::downgrade(class.declared_method(name, desc).unwrap()))
            .collect()
    };
    let machine = vm.downgrade();
    drop(vm);
    assert!(machine.upgrade().is_none(), "the machine is freed");
    assert!(
        methods.iter().all(|m| m.upgrade().is_none()),
        "the methods whose compiles waited are freed, with their IR"
    );
    // Another test's machine may be on its way out meanwhile.
    assert!(
        until(|| super::worker::queued(None) == 0),
        "no job of a freed machine waits"
    );
    drop(hold);
}

#[test]
fn a_loop_pauses_and_stops_while_its_compile_waits() {
    // Calls never make `forever` hot; its loop does.
    let vm = background_vm(class(&[forever()]), 0);
    if !in_background(&vm) {
        return;
    }
    let spin = |vm: &Vm| {
        vm.spawn("spin", |ctx| {
            ctx.call_static("J", "forever", "()V", &[]).map(drop)
        })
        .expect("the thread starts");
    };
    let hold = super::worker::Hold::new();
    spin(&vm);
    assert!(
        until(|| vm.jit_stats().compiles_waiting == 1),
        "the loop is hot"
    );
    vm.pause();
    assert!(
        parks(&vm),
        "the interpreted loop parked, its compile waiting"
    );
    assert_eq!(vm.jit_stats().compiled, 0);
    vm.resume();
    drop(hold);
    // Installed, the code takes the loop over at its next safepoint, and
    // pauses and stops there.
    assert!(
        until(|| vm.jit_stats().loops_entered == 1),
        "{:?}",
        vm.jit_stats()
    );
    vm.pause();
    assert!(parks(&vm), "the compiled loop parked");
    vm.resume();
    vm.stop();
    assert!(
        vm.wait_finished(Some(Duration::from_secs(10))),
        "the loop stopped"
    );

    // Stopped and freed while its compile waits.
    let vm = background_vm(class(&[forever()]), 0);
    let hold = super::worker::Hold::new();
    spin(&vm);
    assert!(
        until(|| vm.jit_stats().compiles_waiting == 1),
        "the loop is hot"
    );
    vm.stop();
    assert!(
        vm.wait_finished(Some(Duration::from_secs(10))),
        "the loop stopped, its compile waiting"
    );
    assert_eq!(vm.jit_stats().compiled, 0);
    // The thread that ran the loop lets the machine go as it ends.
    let machine = vm.downgrade();
    drop(vm);
    assert!(until(|| machine.is_freed()), "the machine is freed");
    assert!(
        until(|| super::worker::queued(None) == 0),
        "no job of a freed machine waits"
    );
    drop(hold);
}
