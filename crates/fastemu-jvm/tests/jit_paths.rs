//! Compiled code's paths into the machine give the interpreter's results:
//! fields, statics and array elements read and written in place, calls,
//! allocation, casts, throws and monitors through the interpreter's own
//! paths, and the exceptions their checks throw.
//!
//! Each program in `tests/jit_java/` runs on the JDK and on FastEmu three
//! times: interpreted, compiled once a method is hot, after two calls,
//! when its pool entries are resolved and its classes initialized, and
//! compiled at the first call, when they are not. Each method runs three
//! times, before and after it compiles. All four outputs must match.
//!
//! And crafted classes: methods of the programs and of the bench's
//! kernels, changed at random in the ways a damaged or crafted class
//! could be, that the type check still accepts, run twice interpreted,
//! compiled at their first call, and compiled at their second, when the
//! methods they call have run and inline into them, and must print the
//! same and end the same. The rounds are seeded, so a failure names a round that fails
//! again. An ignored test runs many more of them:
//!
//! ```text
//! FASTEMU_CRAFTED=20000 cargo test -p fastemu-jvm --release --test jit_paths -- --ignored --nocapture
//! ```
//!
//! The programs compile with `javac --release 8`, so their methods carry
//! the stack maps compiled code needs. The JDK comes from `JAVA_HOME` or
//! the `PATH`. Without one the tests print why and pass, unless
//! `FASTEMU_REQUIRE_JAVA=1` is set (CI sets it).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use fastemu_core::{LogLevel, LogLine};
use fastemu_jvm::{DirSource, JitConfig, JitMode, JitStats, Value, Vm, VmConfig};

/// The reference JVM's flags that keep its own messages out of the
/// output compared: no perf-data file, whose lock HotSpot warns about
/// when tests run JVMs at once, and its log's warnings on stderr, not
/// stdout, where it writes them by default (#121).
const QUIET_JVM: [&str; 3] = [
    "-XX:-UsePerfData",
    "-Xlog:disable",
    "-Xlog:all=warning:stderr",
];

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

/// The programs, compiled once, or why they could not be.
fn classes() -> &'static Result<PathBuf, String> {
    static CLASSES: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    CLASSES.get_or_init(|| {
        let javac = tool("javac").ok_or("no JDK in JAVA_HOME or on the PATH")?;
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/jit_java");
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("jit-paths");
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        let mut files: Vec<PathBuf> = std::fs::read_dir(&src)
            .map_err(|e| e.to_string())?
            .map(|e| e.map(|e| e.path()).map_err(|e| e.to_string()))
            .collect::<Result<_, _>>()?;
        files.sort();
        // The bench's kernels, as seeds of the crafted methods below.
        files.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/xtask/bench/midlet/fastemu/bench/Kernels.java"),
        );
        let output = Command::new(javac)
            .args(["--release", "8", "-nowarn", "-encoding", "UTF-8", "-d"])
            .arg(&out)
            .args(&files)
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

/// The compiled programs, or `None` when the test should skip.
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

/// What `class` prints on the JDK.
fn on_jdk(classes: &Path, class: &str) -> String {
    let java = tool("java").expect("the JDK that compiled the programs");
    let output = Command::new(java)
        .args(QUIET_JVM)
        .args(["-Xss8m", "-cp"])
        .arg(classes)
        .arg(class)
        .output()
        .expect("running java");
    String::from_utf8_lossy(&output.stdout)
        .replace("\r\n", "\n")
        .trim_end()
        .to_owned()
}

/// What `class` prints on FastEmu with compiling `jit`, and the
/// compiler's counts.
fn on_fastemu(classes: &Path, class: &str, jit: JitConfig) -> (String, JitStats) {
    let lines: Arc<Mutex<Vec<LogLine>>> = Arc::default();
    let sink = Arc::clone(&lines);
    let config = VmConfig {
        log: Arc::new(move |line| sink.lock().unwrap().push(line)),
        jit,
        ..VmConfig::default()
    };
    let vm = Vm::new(config, Arc::new(DirSource::new(classes)), Vec::new());
    vm.run_main(class, &[]).expect("starting the main thread");
    assert!(
        vm.wait_finished(Some(Duration::from_secs(120))),
        "{class} finished"
    );
    let lines = lines.lock().unwrap();
    let err: Vec<&str> = lines
        .iter()
        .filter(|l| l.level != LogLevel::Out)
        .map(|l| l.text.as_str())
        .collect();
    assert!(err.is_empty(), "{class} ({:?}) wrote: {err:?}", jit.mode);
    let out = lines
        .iter()
        .filter(|l| l.level == LogLevel::Out)
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (out, vm.jit_stats())
}

fn first_difference(want: &str, got: &str) -> String {
    for (i, (w, g)) in want.lines().zip(got.lines()).enumerate() {
        if w != g {
            return format!("line {}: expected {w:?}, got {g:?}", i + 1);
        }
    }
    format!(
        "{} lines expected, {} printed",
        want.lines().count(),
        got.lines().count()
    )
}

/// Runs `class` in the four ways and checks each against the JDK.
/// Returns the counts of the two compiled runs, hot and eager, that wait
/// for their code.
fn agrees(class: &str) -> Option<(JitStats, JitStats)> {
    let classes = compiled(class)?;
    let want = on_jdk(classes, class);
    assert!(!want.is_empty(), "{class} printed nothing on the JDK");
    let off = JitConfig {
        mode: JitMode::Off,
        ..JitConfig::default()
    };
    // Once hot, every method compiles with the single-pass allocator that
    // long methods take; at the first call, with the default.
    let hot = JitConfig {
        mode: JitMode::On,
        call_threshold: 2,
        loop_threshold: 1,
        max_insns: usize::MAX,
        fast_above: 0,
        background: false,
    };
    let eager = JitConfig {
        mode: JitMode::Eager,
        max_insns: usize::MAX,
        ..JitConfig::default()
    };
    // Once hot, with the machine code made on the compile thread while the
    // program goes on, as a player runs it: each method runs interpreted
    // until its code is installed, whenever that is, so only the output
    // is checked.
    let background = JitConfig {
        mode: JitMode::On,
        call_threshold: 2,
        loop_threshold: 1,
        max_insns: usize::MAX,
        ..JitConfig::default()
    };
    let mut stats = Vec::new();
    for jit in [off, hot, eager, background] {
        let (got, s) = on_fastemu(classes, class, jit);
        assert!(
            got == want,
            "{class}, {:?}, in the background {}: {}",
            jit.mode,
            jit.background,
            first_difference(&want, &got)
        );
        stats.push(s);
    }
    Some((stats[1], stats[2]))
}

/// Checks that the run compiled methods, where the build has the compiler
/// and the system allows it.
fn compiled_some(stats: &JitStats) {
    if stats.mode != JitMode::Off {
        assert!(stats.compiled > 0, "{stats:?}");
        assert_eq!(stats.failed, 0, "{stats:?}");
    }
}

#[test]
fn fields_statics_and_arrays_give_the_interpreters_values_and_exceptions() {
    if let Some((hot, eager)) = agrees("Fields") {
        compiled_some(&hot);
        compiled_some(&eager);
    }
}

#[test]
fn calls_natives_synchronized_methods_and_exceptions_give_the_interpreters_results() {
    if let Some((hot, eager)) = agrees("Calls") {
        compiled_some(&hot);
        compiled_some(&eager);
        for stats in [hot, eager] {
            if stats.mode != JitMode::Off {
                assert!(stats.direct_calls > 0, "{stats:?}");
            }
        }
    }
}

#[test]
fn inlined_methods_and_their_exceptions_give_the_interpreters_results() {
    if let Some((hot, eager)) = agrees("Inline") {
        compiled_some(&hot);
        compiled_some(&eager);
        // Once hot, the callers compile with their callees resolved, and
        // inline them.
        if hot.mode != JitMode::Off {
            assert!(hot.inlined > 0, "{hot:?}");
        }
    }
}

#[test]
fn library_leaves_and_every_way_they_leave_to_the_native_give_the_interpreters_results() {
    if let Some((hot, eager)) = agrees("LibraryLeaves") {
        compiled_some(&hot);
        compiled_some(&eager);
    }
}

#[test]
fn allocation_casts_throws_monitors_and_constants_give_the_interpreters_results() {
    if let Some((hot, eager)) = agrees("Objects") {
        compiled_some(&hot);
        compiled_some(&eager);
    }
}

// Crafted classes: methods of the programs and of the bench's kernels,
// changed at random, that the type check still accepts, run twice
// interpreted, compiled at their first call and compiled at their second,
// and must print the same and give the same results or throw the same.

/// A xorshift generator: a seed gives the same rounds everywhere.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Where a method's code is in the bytes of its class file.
#[derive(Clone)]
struct Code {
    name: String,
    desc: String,
    is_static: bool,
    /// The offset of `max_stack`; `max_locals` follows it.
    max_at: usize,
    /// The code's first byte and its length.
    start: usize,
    len: usize,
    /// The exception table's first entry and the number of entries.
    handlers_at: usize,
    handlers: usize,
    /// The body of the method's stack map, if it has one.
    map: Option<(usize, usize)>,
}

/// Reads the class file `b` far enough to find each method's code: its
/// name and the offsets of what a round may change.
fn code_of(b: &[u8]) -> (String, Vec<Code>) {
    let u2 = |at: usize| usize::from(u16::from_be_bytes([b[at], b[at + 1]]));
    let u4 = |at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize;
    let mut utf8 = std::collections::HashMap::new();
    let mut classes = std::collections::HashMap::new();
    let count = u2(8);
    let mut at = 10;
    let mut i = 1;
    while i < count {
        let tag = b[at];
        let size = match tag {
            1 => {
                let len = u2(at + 1);
                let text = String::from_utf8_lossy(&b[at + 3..at + 3 + len]).into_owned();
                utf8.insert(i, text);
                3 + len
            }
            7 => {
                classes.insert(i, u2(at + 1));
                3
            }
            8 | 16 | 19 | 20 => 3,
            15 => 4,
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => 5,
            5 | 6 => 9,
            _ => panic!("constant pool tag {tag}"),
        };
        i += if matches!(tag, 5 | 6) { 2 } else { 1 };
        at += size;
    }
    let this = utf8[&classes[&u2(at + 2)]].clone();
    at += 6;
    at += 2 + 2 * u2(at);
    let skip_attributes = |mut at: usize| {
        let n = u2(at);
        at += 2;
        for _ in 0..n {
            at += 6 + u4(at + 2);
        }
        at
    };
    let fields = u2(at);
    at += 2;
    for _ in 0..fields {
        at = skip_attributes(at + 6);
    }
    let methods = u2(at);
    at += 2;
    let mut found = Vec::new();
    for _ in 0..methods {
        let access = u2(at);
        let name = utf8[&u2(at + 2)].clone();
        let desc = utf8[&u2(at + 4)].clone();
        let attributes = u2(at + 6);
        at += 8;
        for _ in 0..attributes {
            let len = u4(at + 2);
            if utf8[&u2(at)] == "Code" {
                let max_at = at + 6;
                let code_len = u4(at + 10);
                let code_at = at + 14;
                let handlers_at = code_at + code_len + 2;
                let handlers = u2(code_at + code_len);
                let mut inner = handlers_at + 8 * handlers;
                let mut map = None;
                let n = u2(inner);
                inner += 2;
                for _ in 0..n {
                    let inner_len = u4(inner + 2);
                    if matches!(utf8[&u2(inner)].as_str(), "StackMapTable" | "StackMap") {
                        map = Some((inner + 6, inner_len));
                    }
                    inner += 6 + inner_len;
                }
                found.push(Code {
                    name: name.clone(),
                    desc: desc.clone(),
                    is_static: access & 0x0008 != 0,
                    max_at,
                    start: code_at,
                    len: code_len,
                    handlers_at,
                    handlers,
                    map,
                });
            }
            at += 6 + len;
        }
    }
    (this, found)
}

/// Changes method `m` of class file `b` in one of the ways a damaged or
/// crafted class could, keeping every length.
fn mutate(b: &mut [u8], m: &Code, rng: &mut Rng) {
    let code = m.start..m.start + m.len;
    match rng.below(8) {
        0 | 1 => {
            let at = code.start + rng.below(m.len);
            b[at] ^= 1 << rng.below(8);
        }
        2 => {
            // A load or store of another local or kind.
            let at: Vec<usize> = code
                .clone()
                .filter(|&i| matches!(b[i], 0x1a..=0x2d | 0x3b..=0x4e))
                .collect();
            if let Some(&i) = at.get(rng.below(at.len())) {
                let base = if b[i] <= 0x2d { 0x1a } else { 0x3b };
                b[i] = base + rng.below(20) as u8;
            }
        }
        3 => {
            // An instruction swapped for another of the same length.
            let at: Vec<usize> = code
                .clone()
                .filter(|&i| matches!(b[i], 0x60..=0x83 | 0x2e..=0x35 | 0x4f..=0x56))
                .collect();
            if let Some(&i) = at.get(rng.below(at.len())) {
                b[i] = match b[i] {
                    0x60..=0x83 => 0x60 + rng.below(0x24) as u8,
                    0x2e..=0x35 => 0x2e + rng.below(8) as u8,
                    _ => 0x4f + rng.below(8) as u8,
                };
            }
        }
        4 => {
            // A branch written over three bytes of the code, to anywhere.
            if m.len >= 3 {
                let at = code.start + rng.below(m.len - 2);
                let op = [0xa7, 0x99, 0x9a, 0xc6, 0xa2][rng.below(5)];
                let offset = (rng.below(2 * m.len + 1) as i64 - m.len as i64) as i16;
                let [hi, lo] = offset.to_be_bytes();
                b[at..at + 3].copy_from_slice(&[op, hi, lo]);
            }
        }
        5 => {
            let value = rng.below(12) as u16;
            let at = m.max_at + 2 * rng.below(2);
            b[at..at + 2].copy_from_slice(&value.to_be_bytes());
        }
        6 => {
            if let Some((at, len)) = m.map.filter(|&(_, len)| len > 0) {
                let i = at + rng.below(len);
                b[i] ^= 1 << rng.below(8);
            }
        }
        _ => {
            if m.handlers > 0 {
                let entry = m.handlers_at + 8 * rng.below(m.handlers);
                let field = entry + 2 * rng.below(3);
                let pc = rng.below(m.len + 2) as u16;
                b[field..field + 2].copy_from_slice(&pc.to_be_bytes());
            }
        }
    }
}

/// Arguments of the kinds `desc` names: small numbers, and `null`.
fn arguments(desc: &str, rng: &mut Rng) -> Option<Vec<Value>> {
    let params = &desc[1..desc.find(')')?];
    let mut args = Vec::new();
    let mut chars = params.chars().peekable();
    while let Some(c) = chars.next() {
        let v = match c {
            'Z' | 'B' | 'C' | 'S' | 'I' => Value::Int(rng.below(9) as i32 - 1),
            'J' => Value::Long(rng.below(9) as i64 - 1),
            'F' => Value::Float(rng.below(9) as f32 * 0.5),
            'D' => Value::Double(rng.below(9) as f64 * 0.25),
            'L' => {
                for c in chars.by_ref() {
                    if c == ';' {
                        break;
                    }
                }
                Value::NULL
            }
            '[' => {
                while chars.peek() == Some(&'[') {
                    chars.next();
                }
                if chars.next() == Some('L') {
                    for c in chars.by_ref() {
                        if c == ';' {
                            break;
                        }
                    }
                }
                Value::NULL
            }
            _ => return None,
        };
        args.push(v);
    }
    Some(args)
}

/// What a run of two calls printed and how each call ended, or `None` when
/// they did not end in time.
fn run_crafted(
    classes: &[(String, Vec<u8>)],
    class: &str,
    m: &Code,
    args: &[Value],
    jit: JitConfig,
) -> Option<String> {
    let mut source = fastemu_jvm::MemorySource::new();
    for (name, bytes) in classes {
        source.add_class(name.clone(), bytes.clone());
    }
    let lines: Arc<Mutex<Vec<LogLine>>> = Arc::default();
    let sink = Arc::clone(&lines);
    let config = VmConfig {
        heap_bytes: 1 << 20,
        log: Arc::new(move |line| sink.lock().unwrap().push(line)),
        jit,
        ..VmConfig::default()
    };
    let vm = Vm::new(config, Arc::new(source), Vec::new());
    let (tx, rx) = std::sync::mpsc::channel();
    let (owner, name, desc, args) = (
        class.to_owned(),
        m.name.clone(),
        m.desc.clone(),
        args.to_vec(),
    );
    vm.spawn("crafted", move |ctx| {
        let mut ended = Vec::new();
        for _ in 0..2 {
            let one = match ctx.call_static(&owner, &name, &desc, &args) {
                Ok(Value::Ref(Some(r))) => {
                    let class = ctx.class_name(ctx.class_of(r)).to_owned();
                    let text = if class == "java/lang/String" {
                        ctx.string(r).unwrap_or_default()
                    } else {
                        String::new()
                    };
                    format!("returned {class} {text}")
                }
                Ok(v) => format!("returned {v:?}"),
                Err(fastemu_jvm::Throw::Exception(e)) => {
                    format!(
                        "threw {} {:?}",
                        ctx.describe_exception(e),
                        ctx.stack_trace(e)
                    )
                }
                Err(fastemu_jvm::Throw::Stop) => "stopped".to_owned(),
            };
            let stopped = one == "stopped";
            ended.push(one);
            if stopped {
                break;
            }
        }
        tx.send(ended.join("\n")).ok();
        Ok(())
    })
    .expect("the thread starts");
    let ended = match rx.recv_timeout(Duration::from_secs(4)) {
        Ok(ended) => ended,
        // A panic ends the thread, and its machine.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => "an internal error".to_owned(),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            vm.stop();
            vm.wait_finished(Some(Duration::from_secs(5)));
            return None;
        }
    };
    vm.wait_finished(Some(Duration::from_secs(5)));
    let stats = vm.jit_stats();
    assert_eq!(stats.failed, 0, "{class}.{}: {stats:?}", m.name);
    let printed: Vec<String> = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.level != LogLevel::Warn)
        .map(|l| l.text.clone())
        .collect();
    Some(format!("{printed:?}\n{ended}"))
}

/// Runs `rounds` crafted methods from `seed` that the type check accepts.
fn crafted(seed: u64, rounds: usize) {
    let Some(dir) = compiled("crafted") else {
        return;
    };
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).expect("reading the classes") {
            let path = e.expect("an entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "class") {
                files.push(path);
            }
        }
    }
    files.sort();
    let classes: Vec<(String, Vec<u8>)> = files
        .iter()
        .map(|f| {
            let bytes = std::fs::read(f).expect("a class file");
            (code_of(&bytes).0, bytes)
        })
        .collect();
    let mut rng = Rng(seed | 1);
    let (mut ran, mut tried, mut endless) = (0, 0, 0);
    while ran < rounds {
        tried += 1;
        assert!(tried < rounds * 400, "too few mutations pass the check");
        let k = rng.below(classes.len());
        let (class, bytes) = &classes[k];
        let (_, methods) = code_of(bytes);
        let runnable: Vec<&Code> = methods
            .iter()
            .filter(|m| m.is_static && m.name != "<clinit>" && m.name != "main")
            .collect();
        let Some(&m) = runnable.get(rng.below(runnable.len())) else {
            continue;
        };
        let mut bytes = bytes.clone();
        for _ in 0..=rng.below(3) {
            mutate(&mut bytes, m, &mut rng);
        }
        let Ok(parsed) = fastemu_jvm::classfile::ClassFile::parse(&bytes) else {
            continue;
        };
        let accepted = fastemu_jvm::typecheck::check_class(&parsed)
            .iter()
            .any(|c| *c.name == m.name && *c.descriptor == m.desc && c.verdict.is_ok());
        if !accepted {
            continue;
        }
        let Some(args) = arguments(&m.desc, &mut rng) else {
            continue;
        };
        let mut set = classes.clone();
        set[k].1 = bytes;
        let mode = |mode| JitConfig {
            mode,
            ..JitConfig::default()
        };
        // Compiled at the second call, once its callees have run.
        let warm = JitConfig {
            call_threshold: 2,
            loop_threshold: 1,
            background: false,
            ..mode(JitMode::On)
        };
        let interpreted = run_crafted(&set, class, m, &args, mode(JitMode::Off));
        let eager = run_crafted(&set, class, m, &args, mode(JitMode::Eager));
        let warm = run_crafted(&set, class, m, &args, warm);
        ran += 1;
        match (interpreted, eager, warm) {
            (Some(want), Some(eager), Some(warm)) => {
                for (got, how) in [(eager, "at the first call"), (warm, "at the second call")] {
                    assert!(
                        want == got,
                        "round {tried} of seed {seed}, {class}.{}{}:\ninterpreted {want}\ncompiled {how} {got}",
                        m.name,
                        m.desc
                    );
                }
            }
            _ => endless += 1,
        }
    }
    eprintln!(
        "{rounds} crafted methods ran from seed {seed} in {tried} tries; {endless} did not end"
    );
}

#[test]
fn crafted_methods_that_pass_the_type_check_run_the_same_compiled() {
    crafted(0x5EED_0115, 60);
}

#[test]
#[ignore = "runs many crafted methods; set FASTEMU_CRAFTED and run in release"]
fn many_crafted_methods_run_the_same_compiled() {
    let rounds = std::env::var("FASTEMU_CRAFTED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2000);
    let seed = std::env::var("FASTEMU_CRAFTED_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5EED_0078);
    crafted(seed, rounds);
}
