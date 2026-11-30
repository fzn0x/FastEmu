//! Compiled code keeps the machine's rules: a pause and a stop reach a
//! compiled loop that calls and allocates, a collection from a callee
//! keeps and frees the objects the interpreter would, the frame limit
//! ends a compiled recursion in `StackOverflowError` at the same depth,
//! exceptions have the same stack traces, a native's panic ends only its
//! machine, a deep compiled recursion takes no more of a thread's own
//! stack than it has, `OutOfMemoryError` comes at the same allocation of
//! every kind of object with the same counts, the collections a compiled
//! allocation loop runs free and keep what the interpreter's do, and past
//! the machine's limit of code methods stay interpreted.
//!
//! The same holds where compiled code calls compiled code directly,
//! pushing the callee's frame itself: a pause and a stop reach a
//! recursion with no backward branch, the frame limit and the traces are
//! the same, a collection two direct calls down keeps the caller's
//! objects, a deep direct recursion on a thread that attached goes on in
//! the interpreter when the thread's stack runs short, and a panic under a
//! direct callee ends only its machine.
//!
//! And where compiled code runs small methods inlined in its own code: a
//! pause and a stop reach a loop of nothing but inlined calls, exceptions
//! inside inlined methods have the interpreter's traces, with a frame for
//! each inlined method, a recursion reaches the frame limit at the same
//! inlined call, and the collections a loop runs at the `Object.<init>`
//! of inlined constructors keep and free what the interpreter's do.
//!
//! The methods are in `tests/jit_rules_java/Rules.java`, compiled with
//! `javac --release 8`. The JDK comes from `JAVA_HOME` or the `PATH`.
//! Without one the tests print why and pass, unless
//! `FASTEMU_REQUIRE_JAVA=1` is set (CI sets it).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use fastemu_core::{LogLevel, LogLine};
use fastemu_jvm::{
    Ctx, DirSource, HeapStats, JitConfig, JitMode, JitStats, NativeClass, Throw, Value, Vm,
    VmConfig, VmLimits,
};

/// The JDK tool `name`, from `JAVA_HOME` first, then the `PATH`.
fn tool(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        let candidate = Path::new(&home).join("bin").join(&exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let works = Command::new(name)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success());
    works.then(|| PathBuf::from(name))
}

/// `Rules`, compiled once, or why it could not be.
fn classes() -> &'static Result<PathBuf, String> {
    static CLASSES: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    CLASSES.get_or_init(|| {
        let javac = tool("javac").ok_or("no JDK in JAVA_HOME or on the PATH")?;
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/jit_rules_java/Rules.java");
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("jit-rules");
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        let output = Command::new(javac)
            .args(["--release", "8", "-nowarn", "-d"])
            .arg(&out)
            .arg(&src)
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "javac failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(out)
    })
}

fn compiled(test: &str) -> Option<&'static Path> {
    match classes() {
        Ok(dir) => Some(dir),
        Err(why) => {
            assert!(
                std::env::var("FASTEMU_REQUIRE_JAVA").as_deref() != Ok("1"),
                "FASTEMU_REQUIRE_JAVA=1 but {why}"
            );
            eprintln!("skipping {test}: {why}");
            None
        }
    }
}

/// Interpreted; compiled once hot, after two calls; and compiled at the
/// first call.
const MODES: [JitConfig; 3] = [
    JitConfig {
        mode: JitMode::Off,
        call_threshold: 1000,
        loop_threshold: 2,
        max_insns: usize::MAX,
        fast_above: 500,
        background: false,
    },
    JitConfig {
        mode: JitMode::On,
        call_threshold: 2,
        loop_threshold: 1,
        max_insns: usize::MAX,
        fast_above: 500,
        background: false,
    },
    JitConfig {
        mode: JitMode::Eager,
        call_threshold: 1000,
        loop_threshold: 2,
        max_insns: usize::MAX,
        fast_above: 500,
        background: false,
    },
];

/// A machine with `Rules`, the native `Boom.boom` that panics, and what
/// it logs.
fn machine(
    classes: &Path,
    jit: JitConfig,
    heap_bytes: usize,
    limits: VmLimits,
) -> (Vm, Arc<Mutex<Vec<LogLine>>>) {
    let lines: Arc<Mutex<Vec<LogLine>>> = Arc::default();
    let sink = Arc::clone(&lines);
    let config = VmConfig {
        heap_bytes,
        log: Arc::new(move |line| sink.lock().unwrap().push(line)),
        jit,
        limits,
        ..VmConfig::default()
    };
    let boom = NativeClass::new("Boom").static_method("boom", "()V", |_, _| {
        panic!("a native panicked, as the test asked")
    });
    let vm = Vm::new(config, Arc::new(DirSource::new(classes)), vec![boom]);
    (vm, lines)
}

fn plain(classes: &Path, jit: JitConfig) -> Vm {
    machine(classes, jit, 4 << 20, VmLimits::default()).0
}

/// Calls `Rules.<name>` on an attached thread with the arguments `args`
/// makes there: its result, or the class, message and stack trace of
/// what it threw.
fn call_with(
    vm: &Vm,
    name: &str,
    desc: &str,
    args: impl FnOnce(&mut Ctx<'_>) -> Vec<Value>,
) -> Result<Value, Vec<String>> {
    vm.attach("test", |ctx| {
        let args = args(ctx);
        match ctx.call_static("Rules", name, desc, &args) {
            Ok(v) => Ok(v),
            Err(Throw::Exception(e)) => {
                let mut lines = vec![ctx.describe_exception(e)];
                lines.extend(ctx.stack_trace(e));
                Err(lines)
            }
            Err(Throw::Stop) => Err(vec!["stopped".to_owned()]),
        }
    })
}

fn call(vm: &Vm, name: &str, desc: &str, args: Vec<Value>) -> Result<Value, Vec<String>> {
    call_with(vm, name, desc, |_| args)
}

/// Checks that compiled code called compiled code directly, where the
/// machine compiles.
fn called_directly(stats: &JitStats) {
    if stats.mode != JitMode::Off {
        assert!(stats.direct_calls > 0, "{stats:?}");
    }
}

/// Checks that compiled code inlined methods, where the machine compiles
/// them once hot.
fn inlined_some(stats: &JitStats) {
    if stats.mode == JitMode::On {
        assert!(stats.inlined > 0, "{stats:?}");
    }
}

/// Waits until `vm`'s threads all wait, as a pause leaves them, and says
/// how long that took.
fn parked_within(vm: &Vm, limit: Duration) -> Option<Duration> {
    let start = Instant::now();
    while start.elapsed() < limit {
        if let Some(a) = vm.activity()
            && a.threads > 0
            && a.waiting == a.threads
        {
            return Some(start.elapsed());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    None
}

#[test]
fn a_compiled_loop_that_calls_and_allocates_pauses_and_stops_at_once() {
    let Some(classes) = compiled("pause") else {
        return;
    };
    let vm = plain(classes, MODES[2]);
    vm.spawn("spin", |ctx| {
        ctx.call_static("Rules", "spin", "()V", &[]).map(drop)
    })
    .expect("the thread starts");
    std::thread::sleep(Duration::from_millis(50));
    let start = Instant::now();
    vm.pause();
    // A safepoint comes every 4096 calls, well within this.
    let parked = parked_within(&vm, Duration::from_millis(500));
    assert!(parked.is_some(), "the loop parked");
    vm.resume();
    std::thread::sleep(Duration::from_millis(20));
    let start_stop = Instant::now();
    vm.stop();
    assert!(
        vm.wait_finished(Some(Duration::from_millis(500))),
        "the loop stopped"
    );
    eprintln!(
        "parked {:?} after the pause began, stopped in {:?}",
        start.elapsed(),
        start_stop.elapsed()
    );
    if vm.jit_stats().mode != JitMode::Off {
        assert!(vm.jit_stats().compiled >= 2, "{:?}", vm.jit_stats());
    }
}

#[test]
fn a_direct_recursion_with_no_backward_branch_pauses_and_stops_at_once() {
    let Some(classes) = compiled("tree") else {
        return;
    };
    for jit in [MODES[1], MODES[2]] {
        let vm = plain(classes, jit);
        vm.spawn("tree", |ctx| {
            ctx.call_static("Rules", "tree", "(I)I", &[Value::Int(60)])
                .map(drop)
        })
        .expect("the thread starts");
        std::thread::sleep(Duration::from_millis(50));
        vm.pause();
        // Every call counts against the budget, so a safepoint comes
        // within 4096 calls.
        assert!(
            parked_within(&vm, Duration::from_millis(500)).is_some(),
            "the recursion parked ({:?})",
            jit.mode
        );
        vm.resume();
        std::thread::sleep(Duration::from_millis(20));
        vm.stop();
        assert!(
            vm.wait_finished(Some(Duration::from_millis(500))),
            "the recursion stopped ({:?})",
            jit.mode
        );
        called_directly(&vm.jit_stats());
    }
}

#[test]
fn a_collection_from_a_callee_keeps_and_frees_what_the_interpreter_does() {
    let Some(classes) = compiled("collect") else {
        return;
    };
    for jit in MODES {
        let vm = plain(classes, jit);
        for _ in 0..3 {
            // The sum of 0 to 99, and the weakly held array freed.
            let got = call(&vm, "collect", "(I)I", vec![Value::Int(100)]);
            assert_eq!(got, Ok(Value::Int(4950 * 10 + 1)), "{:?}", jit.mode);
        }
    }
}

#[test]
fn a_collection_two_direct_calls_down_keeps_the_callers_objects() {
    let Some(classes) = compiled("keep") else {
        return;
    };
    for jit in MODES {
        let vm = plain(classes, jit);
        for _ in 0..3 {
            // The sum of 0 to 99, the caller's 100, and the weakly held
            // array freed: no callee's local still holds it.
            let got = call(&vm, "keepAcross", "(I)I", vec![Value::Int(100)]);
            assert_eq!(got, Ok(Value::Int(5050 * 10 + 1)), "{:?}", jit.mode);
        }
        called_directly(&vm.jit_stats());
    }
}

#[test]
fn a_collection_the_heap_asks_for_runs_at_an_empty_call_as_interpreted() {
    let Some(classes) = compiled("empty calls") else {
        return;
    };
    let mut runs = Vec::new();
    for jit in MODES {
        let (vm, _) = machine(classes, jit, 256 << 10, VmLimits::default());
        let mut run = Vec::new();
        for _ in 0..3 {
            let got = call(&vm, "emptyCalls", "(I)I", vec![Value::Int(200_000)]);
            // The bytes, objects, collections and freed objects the heap
            // counts: the collections ran where the interpreter's did, and
            // freed and kept the same objects.
            let h = vm.heap_stats();
            let counts = (h.used_bytes, h.live_objects, h.collections, h.freed_objects);
            run.push((got, counts));
        }
        runs.push((jit.mode, run));
    }
    let (_, want) = &runs[0];
    assert_eq!(want[0].0, Ok(Value::Int(2001)));
    assert!(want[0].1.2 >= 3, "{:?}", want[0]);
    for (mode, run) in &runs {
        assert_eq!(run, want, "{mode:?}");
    }
}

#[test]
fn a_collection_a_compiled_callee_asks_for_runs_where_the_interpreters_does() {
    let Some(classes) = compiled("gc return") else {
        return;
    };
    // Machines that compile `gcReturnMake` and leave `gcReturnLoop`,
    // which is longer, to the interpreter: an interpreted caller of a
    // compiled callee.
    let mut runs = Vec::new();
    for jit in MODES {
        let jit = JitConfig {
            max_insns: 20,
            ..jit
        };
        let (vm, _) = machine(classes, jit, 256 << 10, VmLimits::default());
        let mut run = Vec::new();
        for _ in 0..3 {
            let got = call(&vm, "gcReturnLoop", "(I)I", vec![Value::Int(200_000)]);
            // The bytes, objects, collections and freed objects the heap
            // counts: the collections ran where the interpreter's did, and
            // freed and kept the same objects.
            let h = vm.heap_stats();
            let counts = (h.used_bytes, h.live_objects, h.collections, h.freed_objects);
            run.push((got, counts));
        }
        let stats = vm.jit_stats();
        if stats.mode != JitMode::Off {
            assert!(stats.compiled >= 1, "{stats:?}");
            assert!(
                stats.refused >= 1,
                "the caller stays interpreted: {stats:?}"
            );
        }
        runs.push((jit.mode, run));
    }
    let (_, want) = &runs[0];
    assert!(want[0].1.2 >= 3, "{:?}", want[0]);
    for (mode, run) in &runs {
        assert_eq!(run, want, "{mode:?}");
    }
}

#[test]
fn a_compiled_recursion_overflows_at_the_frame_limit_with_the_same_trace() {
    let Some(classes) = compiled("overflow") else {
        return;
    };
    let mut depths = Vec::new();
    let mut traces = Vec::new();
    for jit in MODES {
        let vm = plain(classes, jit);
        for _ in 0..3 {
            let depth = call(&vm, "overflow", "()I", vec![]);
            depths.push((jit.mode, depth));
        }
        let thrown = call(&vm, "recurse", "(I)I", vec![Value::Int(0)]).unwrap_err();
        traces.push((jit.mode, thrown));
        // The recursion called itself directly until the frames ran out.
        called_directly(&vm.jit_stats());
    }
    let (_, first) = &depths[0];
    assert!(matches!(first, Ok(Value::Int(d)) if *d > 4000), "{first:?}");
    for (mode, depth) in &depths {
        assert_eq!(depth, first, "{mode:?}");
    }
    let (_, want) = &traces[0];
    assert_eq!(want[0], "java.lang.StackOverflowError");
    // A throwable keeps 256 frames, all of them `recurse`.
    assert_eq!(want.len(), 257, "{want:?}");
    for (mode, trace) in &traces {
        assert_eq!(trace, want, "{mode:?}");
    }
}

#[test]
fn exceptions_from_compiled_code_have_the_interpreters_traces() {
    let Some(classes) = compiled("traces") else {
        return;
    };
    type Args = fn(&mut Ctx<'_>) -> Vec<Value>;
    let cases: [(&str, &str, Args); 11] = [
        ("field", "(LRules;)I", |_| vec![Value::NULL]),
        ("index", "([II)I", |_| vec![Value::NULL, Value::Int(0)]),
        // A plain object, which the cast refuses.
        ("cast", "(Ljava/lang/Object;)Ljava/lang/Object;", |ctx| {
            let object = ctx.find_class("java/lang/Object").unwrap();
            vec![Value::from(ctx.new_object(object).unwrap())]
        }),
        ("divide", "(II)I", |_| vec![Value::Int(1), Value::Int(0)]),
        ("parse", "(Ljava/lang/String;)I", |ctx| {
            vec![Value::from(ctx.new_string("12x").unwrap())]
        }),
        ("thrower", "()V", |_| vec![]),
        ("through", "()V", |_| vec![]),
        // An array of strings, which refuses an `Object`.
        ("store", "([Ljava/lang/Object;)V", |ctx| {
            let string = ctx.find_class("java/lang/String").unwrap();
            vec![Value::from(ctx.new_object_array(string, 1).unwrap())]
        }),
        // Inside methods compiled code inlines, once hot: a null field in
        // a getter, an index past the end, and a division by zero two
        // levels down.
        ("inlineField", "(I)I", |_| vec![Value::Int(1)]),
        ("inlineIndex", "(II)I", |_| {
            vec![Value::Int(2), Value::Int(5)]
        }),
        ("inlineDivide", "(II)I", |_| {
            vec![Value::Int(1), Value::Int(0)]
        }),
    ];
    let mut want: Vec<Vec<String>> = Vec::new();
    for (n, jit) in MODES.iter().enumerate() {
        let vm = plain(classes, *jit);
        for (i, &(name, desc, args)) in cases.iter().enumerate() {
            let mut last = None;
            // The third call runs compiled in the hot mode.
            for _ in 0..3 {
                last = Some(call_with(&vm, name, desc, args).unwrap_err());
            }
            let trace = last.expect("three calls");
            assert!(
                trace
                    .iter()
                    .skip(1)
                    .any(|line| line.contains("Rules.java:")),
                "{name}: {trace:?}"
            );
            if n == 0 {
                want.push(trace);
            } else {
                assert_eq!(trace, want[i], "{name}, {:?}", jit.mode);
            }
        }
        inlined_some(&vm.jit_stats());
    }
    // The division's trace names the two inlined methods, then their
    // caller.
    let divide = &want[10];
    let at = |name: &str| divide.iter().position(|l| l.contains(name));
    assert!(
        matches!(
            (at("inlineQuotient("), at("inlineQuotientPlus"), at("inlineDivide")),
            (Some(a), Some(b), Some(c)) if a < b && b < c
        ),
        "{divide:?}"
    );
}

#[test]
fn a_loop_of_inlined_calls_pauses_and_stops_at_once() {
    let Some(classes) = compiled("inline spin") else {
        return;
    };
    let vm = plain(classes, MODES[1]);
    vm.spawn("spin", |ctx| {
        ctx.call_static("Rules", "inlineSpin", "()V", &[]).map(drop)
    })
    .expect("the thread starts");
    // Long enough for the loop to compile, with its callees inlined.
    std::thread::sleep(Duration::from_millis(100));
    for _ in 0..3 {
        vm.pause();
        // The inlined calls and the branch count against the budget, so a
        // safepoint comes within 4096 of them, some of them inside an
        // inlined method.
        assert!(
            parked_within(&vm, Duration::from_millis(500)).is_some(),
            "the loop parked"
        );
        vm.resume();
        std::thread::sleep(Duration::from_millis(20));
    }
    vm.stop();
    assert!(
        vm.wait_finished(Some(Duration::from_millis(500))),
        "the loop stopped"
    );
    inlined_some(&vm.jit_stats());
}

#[test]
fn a_recursion_overflows_at_an_inlined_call_as_interpreted() {
    let Some(classes) = compiled("inline overflow") else {
        return;
    };
    let mut runs = Vec::new();
    for jit in MODES {
        let vm = plain(classes, jit);
        let mut run = Vec::new();
        for _ in 0..3 {
            run.push(call(&vm, "inlineOverflow", "()I", vec![]));
        }
        let thrown = call(&vm, "inlineRecurse", "(I)I", vec![Value::Int(0)]).unwrap_err();
        inlined_some(&vm.jit_stats());
        runs.push((jit.mode, run, thrown));
    }
    let (_, want, trace) = &runs[0];
    assert!(matches!(want[0], Ok(Value::Int(d)) if d > 4000), "{want:?}");
    assert_eq!(trace[0], "java.lang.StackOverflowError");
    // A throwable keeps 256 frames, all of them `inlineRecurse`, whose
    // call of the inlined method overflowed.
    assert_eq!(trace.len(), 257, "{trace:?}");
    for (mode, run, thrown) in &runs {
        assert_eq!(run, want, "{mode:?}");
        assert_eq!(thrown, trace, "{mode:?}");
    }
}

#[test]
fn the_collections_at_inlined_constructors_free_and_keep_what_the_interpreters_do() {
    let Some(classes) = compiled("inline cells") else {
        return;
    };
    let mut runs = Vec::new();
    for jit in MODES {
        let (vm, _) = machine(classes, jit, 256 << 10, VmLimits::default());
        let mut run = Vec::new();
        for _ in 0..3 {
            let got = call(&vm, "inlineCells", "(I)I", vec![Value::Int(200_000)]);
            run.push((got, counted(vm.heap_stats())));
        }
        inlined_some(&vm.jit_stats());
        runs.push((jit.mode, run));
    }
    let (_, want) = &runs[0];
    // The values 0 to 7 a quarter million times over, and the last cell's.
    assert_eq!(want[0].0, Ok(Value::Int(200_000 / 8 * 28 + 7)));
    // 6 MB made on a heap of 256 KiB.
    assert!(want[0].1[2] >= 10, "{:?}", want[0]);
    for (mode, run) in &runs {
        assert_eq!(run, want, "{mode:?}");
    }
}

#[test]
fn a_native_that_panics_under_compiled_code_ends_only_its_machine() {
    let Some(classes) = compiled("panic") else {
        return;
    };
    let (broken, lines) = machine(classes, MODES[2], 4 << 20, VmLimits::default());
    let other = plain(classes, MODES[2]);
    broken
        .spawn("bomb", |ctx| {
            ctx.call_static("Rules", "bomb", "()V", &[]).map(drop)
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
        call(&other, "deep", "(I)I", vec![Value::Int(100)]),
        Ok(Value::Int(100))
    );
}

#[test]
fn a_native_that_panics_under_a_direct_callee_ends_only_its_machine() {
    let Some(classes) = compiled("panic deep") else {
        return;
    };
    let (broken, lines) = machine(classes, MODES[2], 4 << 20, VmLimits::default());
    let other = plain(classes, MODES[2]);
    broken
        .spawn("bomb", |ctx| {
            ctx.call_static("Rules", "bombDeep", "()V", &[]).map(drop)
        })
        .expect("the thread starts");
    assert!(
        broken.wait_finished(Some(Duration::from_secs(10))),
        "the thread ended"
    );
    assert!(broken.is_stopping(), "the panic stopped its machine");
    assert!(
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.level == LogLevel::Err && l.text.contains("internal error")),
        "the panic was logged"
    );
    called_directly(&broken.jit_stats());
    assert_eq!(
        call(&other, "deep", "(I)I", vec![Value::Int(100)]),
        Ok(Value::Int(100))
    );
}

#[test]
fn a_deep_compiled_recursion_fits_the_stack_of_any_thread() {
    let Some(classes) = compiled("deep") else {
        return;
    };
    for jit in [MODES[1], MODES[2]] {
        // On a thread of the machine, which knows its stack.
        let vm = plain(classes, jit);
        for _ in 0..3 {
            let (tx, rx) = std::sync::mpsc::channel();
            vm.spawn("deep", move |ctx| {
                let v = ctx.call_static("Rules", "deep", "(I)I", &[Value::Int(4000)])?;
                tx.send(v).ok();
                Ok(())
            })
            .expect("the thread starts");
            let got = rx.recv_timeout(Duration::from_secs(60)).expect("a result");
            assert_eq!(got, Value::Int(4000), "{:?}", jit.mode);
        }
        // On a host thread of 512 KiB that attaches, whose stack the
        // machine does not know.
        let host = vm.clone();
        let got = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                (0..3)
                    .map(|_| call(&host, "deep", "(I)I", vec![Value::Int(3000)]))
                    .collect::<Vec<_>>()
            })
            .expect("the host thread starts")
            .join()
            .expect("the host thread did not overflow its stack");
        assert!(
            got.iter().all(|r| *r == Ok(Value::Int(3000))),
            "{:?}: {got:?}",
            jit.mode
        );
        // Nearly the frame limit, on a host thread of 384 KiB: compiled
        // code calls itself directly until it reaches the 128 KiB the
        // machine keeps free of the 256 KiB it takes the thread to have,
        // and the interpreter runs the rest.
        let host = vm.clone();
        let got = std::thread::Builder::new()
            .stack_size(384 * 1024)
            .spawn(move || call(&host, "deep", "(I)I", vec![Value::Int(4000)]))
            .expect("the host thread starts")
            .join()
            .expect("the host thread did not overflow its stack");
        assert_eq!(got, Ok(Value::Int(4000)), "{:?}", jit.mode);
        called_directly(&vm.jit_stats());
    }
}

#[test]
fn out_of_memory_comes_at_the_same_allocation_in_a_compiled_loop() {
    let Some(classes) = compiled("fill") else {
        return;
    };
    let mut counts = Vec::new();
    for jit in MODES {
        let (vm, _) = machine(classes, jit, 1 << 20, VmLimits::default());
        // Enough passes that the hot loop is entered compiled.
        for _ in 0..3 {
            let got = call(&vm, "fill", "(I)I", vec![Value::Int(4)]);
            counts.push((jit.mode, got));
        }
    }
    let (_, first) = &counts[0];
    assert!(matches!(first, Ok(Value::Int(n)) if *n > 8192), "{first:?}");
    for (mode, count) in &counts {
        assert_eq!(count, first, "{mode:?}");
    }
}

/// What a heap has counted: the bytes it holds, its objects, its
/// collections and the objects they freed. The views of compiled code
/// are left out, since an interpreted machine keeps none.
fn counted(heap: HeapStats) -> [u64; 4] {
    [
        heap.used_bytes as u64,
        heap.live_objects as u64,
        heap.collections,
        heap.freed_objects,
    ]
}

#[test]
fn out_of_memory_comes_at_the_same_allocation_of_every_kind_of_object() {
    let Some(classes) = compiled("fill kinds") else {
        return;
    };
    // Plain objects, buffers, the eight primitive arrays, `String[]` and
    // `Rules[][]`, as `fillWith` numbers them. A machine for each, so the
    // hot mode compiles the loop once its allocations have run and their
    // classes are resolved, and makes them in compiled code.
    for kind in 0..12 {
        let mut runs = Vec::new();
        for jit in MODES {
            let (vm, _) = machine(classes, jit, 1 << 20, VmLimits::default());
            let mut run = Vec::new();
            // Enough passes that the hot loop is entered compiled.
            for _ in 0..3 {
                let got = call(&vm, "fillWith", "(I)I", vec![Value::Int(kind)]);
                run.push((got, counted(vm.heap_stats())));
            }
            let stats = vm.jit_stats();
            if stats.mode != JitMode::Off {
                assert!(stats.compiled >= 1, "{kind}: {stats:?}");
                assert_eq!((stats.refused, stats.failed), (0, 0), "{stats:?}");
            }
            runs.push((jit.mode, run));
        }
        let (_, want) = &runs[0];
        let first = &want[0].0;
        assert!(
            matches!(first, Ok(Value::Int(n)) if *n > 4096),
            "{kind}: {first:?}"
        );
        for (mode, run) in &runs {
            assert_eq!(run, want, "{kind}, {mode:?}");
        }
    }
}

#[test]
fn the_collections_a_compiled_allocation_loop_runs_free_and_keep_what_the_interpreters_do() {
    let Some(classes) = compiled("churn") else {
        return;
    };
    let mut runs = Vec::new();
    for jit in MODES {
        let (vm, _) = machine(classes, jit, 1 << 20, VmLimits::default());
        let mut run = Vec::new();
        for _ in 0..3 {
            let got = call(&vm, "churn", "(I)I", vec![Value::Int(200_000)]);
            run.push((got, counted(vm.heap_stats())));
        }
        runs.push((jit.mode, run));
    }
    let (_, want) = &runs[0];
    // Half of the 200000 objects' fields, the one array in a hundred
    // kept, and the weakly held array freed.
    let kept: i32 = (0..2000).map(|k| k * 100).sum();
    assert_eq!(want[0].0, Ok(Value::Int((100_000 + kept) * 10 + 1)));
    // 8 MB made on a heap of 1 MiB: a collection every megabyte or so.
    assert!(want[0].1[2] >= 6, "{:?}", want[0]);
    for (mode, run) in &runs {
        assert_eq!(run, want, "{mode:?}");
    }
}

#[test]
fn the_collections_a_loop_of_library_leaves_runs_free_and_keep_what_the_interpreters_do() {
    let Some(classes) = compiled("leaf churn") else {
        return;
    };
    let mut runs = Vec::new();
    for jit in MODES {
        let (vm, _) = machine(classes, jit, 1 << 20, VmLimits::default());
        let mut run = Vec::new();
        for _ in 0..3 {
            let got = call(&vm, "leafChurn", "(I)I", vec![Value::Int(30_000)]);
            run.push((got, counted(vm.heap_stats())));
        }
        runs.push((jit.mode, run));
    }
    let (_, want) = &runs[0];
    assert!(matches!(want[0].0, Ok(Value::Int(_))), "{:?}", want[0]);
    // Some 6 MB of strings and buffers on a heap of 1 MiB.
    assert!(want[0].1[2] >= 3, "{:?}", want[0]);
    for (mode, run) in &runs {
        assert_eq!(run, want, "{mode:?}");
    }
}

#[test]
fn past_the_limit_of_code_methods_stay_interpreted_and_say_so_once() {
    let Some(classes) = compiled("limit") else {
        return;
    };
    let limits = VmLimits {
        max_code_bytes: 1,
        ..VmLimits::default()
    };
    let (vm, lines) = machine(classes, MODES[2], 4 << 20, limits);
    for _ in 0..3 {
        assert_eq!(
            call(&vm, "deep", "(I)I", vec![Value::Int(50)]),
            Ok(Value::Int(50))
        );
        assert_eq!(
            call(&vm, "collect", "(I)I", vec![Value::Int(10)]),
            Ok(Value::Int(451))
        );
    }
    let stats = vm.jit_stats();
    if stats.mode == JitMode::Off {
        return;
    }
    assert_eq!((stats.compiled, stats.code_bytes), (0, 0), "{stats:?}");
    assert!(stats.refused >= 3, "{stats:?}");
    let said = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.text.contains("compiled code, its limit"))
        .count();
    assert_eq!(said, 1);
}
