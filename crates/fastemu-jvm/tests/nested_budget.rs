//! A native that calls Java again and again counts every call's backward
//! branches on the thread's one safepoint budget. A run nested in a
//! native does not start a budget of its own, so a loop of calls to a
//! method with a short loop still reaches safepoints, where a pause parks
//! the thread and other threads get the VM lock.
//!
//! The class is assembled by hand, so the loop is exactly as long as the
//! test needs.

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use fastemu_jvm::{Vm, VmConfig};
use support::{ClassBuilder, STATIC};

/// How long a test waits for something that takes milliseconds: far longer
/// than that, so that a busy machine waits instead of failing.
const LONG: Duration = Duration::from_secs(10);

/// `class Short`: `run()` loops 64 times and returns, 64 backward
/// branches, far fewer than the 4096 between safepoints.
fn short() -> Vec<u8> {
    let mut c = ClassBuilder::new("Short", "java/lang/Object", 49, 0);
    #[rustfmt::skip]
    let run = [
        0x03, 0x3b,                 // 0: iconst_0 istore_0
        0x1a, 0x10, 0x40,           // 2: iload_0 bipush 64
        0xa2, 0x00, 0x09,           // 5: if_icmpge 14
        0x84, 0x00, 0x01,           // 8: iinc 0 1
        0xa7, 0xff, 0xf7,           // 11: goto 2
        0xb1,                       // 14: return
    ];
    c.method(STATIC, "run", "()V", 2, 1, &run, &[]);
    c.build()
}

#[test]
fn a_native_that_calls_short_loops_reaches_safepoints() {
    let source = support::source(&[("Short", short())]);
    let config = VmConfig {
        log: Arc::new(|_| {}),
        ..VmConfig::default()
    };
    let vm = Vm::new(config, Arc::new(source), Vec::new());
    // The body is native code that calls Java and never waits. Each call
    // runs 64 backward branches in a run of its own.
    vm.spawn("pump", |ctx| {
        loop {
            ctx.call_static("Short", "run", "()V", &[])?;
        }
    })
    .expect("the thread starts");
    vm.pause();
    // Only a safepoint lets the host have the lock and parks the thread.
    let start = Instant::now();
    loop {
        if let Some(activity) = vm.activity()
            && activity.threads == 1
            && activity.waiting == 1
        {
            break;
        }
        assert!(
            start.elapsed() < LONG,
            "the thread never parked at a safepoint"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    vm.stop();
    assert!(vm.wait_finished(Some(LONG)), "the thread ended");
}
