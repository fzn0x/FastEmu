//! When the compiler finds a method hot: after its calls, from bytecode
//! or from native code, reach the threshold, or after its loops have run
//! the safepoint budget out twice. Nothing compiles yet, so the test
//! reads the counts in `Vm::jit_stats`.
//!
//! The class is assembled by hand, so the loops are exactly as long as
//! each test needs.

mod support;

use std::sync::Arc;

use fastemu_jvm::{JitConfig, JitMode, JitStats, Value, Vm, VmConfig};
use support::{ClassBuilder, STATIC, idx};

/// `class Hot`:
///
/// - `one()`: returns 1.
/// - `calls(n)`: calls `one()` `n` times in a loop, and returns `n`.
/// - `spin(n)`: loops `n` times, with one backward branch each, and
///   returns the sum of 0 to `n - 1`.
fn hot() -> Vec<u8> {
    let mut c = ClassBuilder::new("Hot", "java/lang/Object", 49, 0);
    let one = c.method_ref("Hot", "one", "()I");
    let [oh, ol] = idx(one);
    #[rustfmt::skip]
    let calls = [
        0x03, 0x3c,                 // 0: iconst_0 istore_1
        0x03, 0x3d,                 // 2: iconst_0 istore_2
        0x1c, 0x1a,                 // 4: iload_2 iload_0
        0xa2, 0x00, 0x0f,           // 6: if_icmpge 21
        0x1b,                       // 9: iload_1
        0xb8, oh, ol,               // 10: invokestatic one
        0x60, 0x3c,                 // 13: iadd istore_1
        0x84, 0x02, 0x01,           // 15: iinc 2 1
        0xa7, 0xff, 0xf2,           // 18: goto 4
        0x1b, 0xac,                 // 21: iload_1 ireturn
    ];
    #[rustfmt::skip]
    let spin = [
        0x03, 0x3c,                 // 0: iconst_0 istore_1
        0x03, 0x3d,                 // 2: iconst_0 istore_2
        0x1c, 0x1a,                 // 4: iload_2 iload_0
        0xa2, 0x00, 0x0d,           // 6: if_icmpge 19
        0x1b, 0x1c, 0x60, 0x3c,     // 9: iload_1 iload_2 iadd istore_1
        0x84, 0x02, 0x01,           // 13: iinc 2 1
        0xa7, 0xff, 0xf4,           // 16: goto 4
        0x1b, 0xac,                 // 19: iload_1 ireturn
    ];
    c.method(STATIC, "one", "()I", 1, 0, &[0x04, 0xac], &[]);
    c.method(STATIC, "calls", "(I)I", 2, 3, &calls, &[]);
    c.method(STATIC, "spin", "(I)I", 2, 3, &spin, &[]);
    c.build()
}

fn vm(mode: JitMode) -> Vm {
    let config = VmConfig {
        log: Arc::new(|_| {}),
        // 1000 calls, so a loop of 999 calls stays under the 4096 steps
        // between safepoints.
        jit: JitConfig {
            mode,
            call_threshold: 1000,
            ..JitConfig::default()
        },
        ..VmConfig::default()
    };
    Vm::new(
        config,
        Arc::new(support::source(&[("Hot", hot())])),
        Vec::new(),
    )
}

/// Calls each `(method, n)` in turn on one attached thread, and returns
/// the counts after each.
fn run(vm: &Vm, calls: &[(&str, i32)]) -> Vec<JitStats> {
    vm.attach("test", |ctx| {
        calls
            .iter()
            .map(|&(method, n)| {
                ctx.call_static("Hot", method, "(I)I", &[Value::Int(n)])
                    .expect("the method returns");
                vm.jit_stats()
            })
            .collect()
    })
}

#[cfg(feature = "jit")]
#[test]
fn the_thousandth_call_from_bytecode_makes_a_method_hot() {
    let vm = vm(JitMode::On);
    // 999 calls of `one` and its loop's backward branches stay under the
    // 4096 between safepoints.
    let stats = run(&vm, &[("calls", 999), ("calls", 1)]);
    assert_eq!(stats[0].mode, JitMode::On);
    assert_eq!((stats[0].hot_by_calls, stats[0].hot_by_loops), (0, 0));
    assert_eq!((stats[1].hot_by_calls, stats[1].hot_by_loops), (1, 0));
}

#[cfg(feature = "jit")]
#[test]
fn the_thousandth_call_from_native_code_makes_a_method_hot() {
    let vm = vm(JitMode::On);
    let mut calls = vec![("spin", 0); 999];
    calls.push(("spin", 0));
    let stats = run(&vm, &calls);
    assert_eq!(stats[998].hot_by_calls, 0);
    assert_eq!(stats[999].hot_by_calls, 1);
}

#[cfg(feature = "jit")]
#[test]
fn a_loop_that_runs_the_budget_out_twice_makes_its_method_hot() {
    let vm = vm(JitMode::On);
    // A new thread has 4096 steps. The first loop leaves 96 of them, and
    // the second runs them out, and 4096 more.
    let stats = run(&vm, &[("spin", 4000), ("spin", 4096 + 96)]);
    assert_eq!((stats[0].hot_by_calls, stats[0].hot_by_loops), (0, 0));
    assert_eq!((stats[1].hot_by_calls, stats[1].hot_by_loops), (0, 1));
}

#[cfg(feature = "jit")]
#[test]
fn eager_makes_every_method_hot_at_its_first_call() {
    let vm = vm(JitMode::Eager);
    let stats = run(&vm, &[("calls", 3)]);
    assert_eq!(stats[0].mode, JitMode::Eager);
    assert_eq!(stats[0].hot_by_calls, 2, "calls and one");
}

#[test]
fn off_counts_nothing() {
    let vm = vm(JitMode::Off);
    let stats = run(&vm, &[("calls", 5000), ("spin", 20_000)]);
    let s = stats[1];
    assert_eq!(s.mode, JitMode::Off);
    assert_eq!(
        (s.hot_by_calls, s.hot_by_loops, s.compiled, s.code_bytes),
        (0, 0, 0, 0)
    );
}
