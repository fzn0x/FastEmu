//! Compiled and interpreted arithmetic agree: methods generated from a
//! seed, of `int`, `long`, `float` and `double` arithmetic, conversions,
//! compares, loops, switches, divisions that may throw and calls of small
//! static methods, some of which call another, run on the JDK and on
//! FastEmu with every method interpreted, with every method compiled at
//! its first call, by each of the register allocators Cranelift has, and
//! with every method compiled at its second call, when the small methods
//! it calls have run and compiled code inlines them, so their divisions
//! throw from inside its code. The five outputs must match.
//!
//! The program is written as Java and compiled with `javac --release 8`,
//! so its methods carry the stack maps compiled code needs. The JDK comes
//! from `JAVA_HOME` or the `PATH`. Without one the test prints why and
//! passes, unless `FASTEMU_REQUIRE_JAVA=1` is set (CI sets it).
//!
//! `FASTEMU_AGREE_SEED` picks another seed and `FASTEMU_AGREE_METHODS`
//! the number of methods, for a longer run:
//!
//! ```text
//! FASTEMU_AGREE_SEED=7 FASTEMU_AGREE_METHODS=2000 cargo test -p fastemu-jvm --release --test jit_agree -- --nocapture
//! ```

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fastemu_core::{LogLevel, LogLine};
use fastemu_jvm::{DirSource, JitConfig, JitMode, JitStats, Vm, VmConfig, VmLimits};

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

/// A xorshift generator: the same seed gives the same program everywhere.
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

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    Int,
    Long,
    Float,
    Double,
}

const TYPES: [Ty; 4] = [Ty::Int, Ty::Long, Ty::Float, Ty::Double];

impl Ty {
    /// The small static methods of this type that a generated method
    /// calls with two values of it, each at most 35 bytes of bytecode with
    /// no loop, so that compiled code inlines them; the second of `int` and
    /// of `double` calls the first.
    fn leaves(self) -> [(&'static str, &'static str); 2] {
        match self {
            Ty::Int => [
                ("leafI0", "return x / y;"),
                (
                    "leafI1",
                    "return x > y ? x - y : leafI0(y, x | 1) + (x << 3);",
                ),
            ],
            Ty::Long => [
                ("leafL0", "return x * 31L + (y ^ (y >>> 7));"),
                ("leafL1", "return x < y ? x % y : y - x;"),
            ],
            Ty::Float => [
                ("leafF0", "return x * y - x / 2.0f;"),
                ("leafF1", "return x > y ? x % y : -y;"),
            ],
            Ty::Double => [
                ("leafD0", "return x < y ? x : y * 0.5;"),
                ("leafD1", "return (x + y) * leafD0(x, -y);"),
            ],
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Ty::Int => "i",
            Ty::Long => "l",
            Ty::Float => "f",
            Ty::Double => "d",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Ty::Int => "int",
            Ty::Long => "long",
            Ty::Float => "float",
            Ty::Double => "double",
        }
    }
}

/// Locals of each type every method has.
const LOCALS: usize = 3;

/// Writes the methods of one program.
struct Gen {
    rng: Rng,
    /// Loop variables in scope, innermost last.
    loops: Vec<String>,
    next_loop: usize,
}

impl Gen {
    fn local(&mut self, ty: Ty) -> String {
        format!("{}{}", ty.prefix(), self.rng.below(LOCALS as u64))
    }

    fn constant(&mut self, ty: Ty) -> String {
        match ty {
            Ty::Int => (*self.rng.pick(&[
                "0",
                "1",
                "-1",
                "3",
                "31",
                "255",
                "65535",
                "-129",
                "0x7fffffff",
                "0x80000000",
                "123456789",
            ]))
            .to_owned(),
            Ty::Long => (*self.rng.pick(&[
                "0L",
                "1L",
                "-1L",
                "31L",
                "0x7fffffffffffffffL",
                "0x8000000000000000L",
                "1234567890123L",
                "-77L",
            ]))
            .to_owned(),
            Ty::Float => (*self.rng.pick(&[
                "0.0f",
                "-0.0f",
                "1.0f",
                "0.5f",
                "-3.25f",
                "1e30f",
                "1e-30f",
                "(0.0f / 0.0f)",
                "(1.0f / 0.0f)",
                "16777217.0f",
            ]))
            .to_owned(),
            Ty::Double => (*self.rng.pick(&[
                "0.0",
                "-0.0",
                "1.0",
                "0.1",
                "-2.5",
                "1e300",
                "1e-300",
                "(0.0 / 0.0)",
                "(-1.0 / 0.0)",
                "9007199254740993.0",
            ]))
            .to_owned(),
        }
    }

    /// An expression of type `ty`, at most `depth` operations deep.
    fn expr(&mut self, ty: Ty, depth: u32) -> String {
        if depth == 0 || self.rng.below(4) == 0 {
            return match self.rng.below(4) {
                0 => self.constant(ty),
                1 if ty == Ty::Int && !self.loops.is_empty() => {
                    let k = self.rng.below(self.loops.len() as u64) as usize;
                    self.loops[k].clone()
                }
                _ => self.local(ty),
            };
        }
        let d = depth - 1;
        match self.rng.below(7) {
            // A conversion from another type.
            0 => {
                let from = *self.rng.pick(&TYPES);
                let inner = self.expr(from, d);
                if ty == Ty::Int && from == Ty::Int {
                    let cast = self.rng.pick(&["byte", "char", "short", "int"]);
                    format!("(({cast}) ({inner}))")
                } else {
                    format!("(({}) ({inner}))", ty.name())
                }
            }
            // A choice, which leaves a value on the stack at a branch.
            1 => {
                let c = self.cond(d);
                let a = self.expr(ty, d);
                let b = self.expr(ty, d);
                format!("({c} ? {a} : {b})")
            }
            2 => {
                let a = self.expr(ty, d);
                format!("(- {a})")
            }
            // A call of a small method, which compiled code inlines.
            6 => {
                let (name, _) = *self.rng.pick(&ty.leaves());
                let a = self.expr(ty, d);
                let b = self.expr(ty, d);
                format!("{name}({a}, {b})")
            }
            _ => {
                let ops: &[&str] = match ty {
                    Ty::Int | Ty::Long => {
                        &["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", ">>>"]
                    }
                    Ty::Float | Ty::Double => &["+", "-", "*", "/", "%"],
                };
                let op = *self.rng.pick(ops);
                let a = self.expr(ty, d);
                // A shift's count is an int.
                let b = if matches!(op, "<<" | ">>" | ">>>") {
                    self.expr(Ty::Int, d)
                } else {
                    self.expr(ty, d)
                };
                format!("({a} {op} {b})")
            }
        }
    }

    fn cond(&mut self, depth: u32) -> String {
        let ty = *self.rng.pick(&TYPES);
        let op = *self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
        let a = self.expr(ty, depth);
        let b = self.expr(ty, depth);
        format!("({a} {op} {b})")
    }

    fn statements(&mut self, out: &mut String, indent: usize, depth: u32, count: u64) {
        for _ in 0..count {
            self.statement(out, indent, depth);
        }
    }

    fn statement(&mut self, out: &mut String, indent: usize, depth: u32) {
        let pad = "    ".repeat(indent);
        let kind = if depth == 0 { 0 } else { self.rng.below(8) };
        match kind {
            4 => {
                let c = self.cond(2);
                let _ = writeln!(out, "{pad}if {c} {{");
                let count = 1 + self.rng.below(3);
                self.statements(out, indent + 1, depth - 1, count);
                let _ = writeln!(out, "{pad}}} else {{");
                let count = 1 + self.rng.below(2);
                self.statements(out, indent + 1, depth - 1, count);
                let _ = writeln!(out, "{pad}}}");
            }
            5 => {
                let k = format!("k{}", self.next_loop);
                self.next_loop += 1;
                let n = 1 + self.rng.below(24);
                let _ = writeln!(out, "{pad}for (int {k} = 0; {k} < {n}; {k}++) {{");
                self.loops.push(k);
                let count = 1 + self.rng.below(3);
                self.statements(out, indent + 1, depth - 1, count);
                self.loops.pop();
                let _ = writeln!(out, "{pad}}}");
            }
            6 => {
                let key = self.expr(Ty::Int, 2);
                // Close keys make a tableswitch, far ones a lookupswitch.
                let keys: Vec<i64> = if self.rng.below(2) == 0 {
                    (0..4).collect()
                } else {
                    vec![-1000, 3, 77, 100_000]
                };
                let _ = writeln!(out, "{pad}switch ({key} & 7 | ({key} >> 30) * 1000) {{");
                for k in keys {
                    let _ = writeln!(out, "{pad}case {k}:");
                    self.statements(out, indent + 1, depth - 1, 1);
                    let _ = writeln!(out, "{pad}    break;");
                }
                let _ = writeln!(out, "{pad}default:");
                self.statements(out, indent + 1, depth - 1, 1);
                let _ = writeln!(out, "{pad}}}");
            }
            _ => {
                let ty = *self.rng.pick(&TYPES);
                let target = self.local(ty);
                let e = self.expr(ty, 3);
                let _ = writeln!(out, "{pad}{target} = {e};");
            }
        }
    }

    fn method(&mut self, out: &mut String, n: usize) {
        let _ = writeln!(
            out,
            "    static long m{n}(int a, long b, float c, double d) {{"
        );
        for ty in TYPES {
            let seeds: [&str; LOCALS] = match ty {
                Ty::Int => ["a", "a ^ 0x5bd1e995", "7"],
                Ty::Long => ["b", "b * 31L", "-3L"],
                Ty::Float => ["c", "1.5f", "-c"],
                Ty::Double => ["d", "-0.25", "d * 3.0"],
            };
            for (i, seed) in seeds.iter().enumerate() {
                let _ = writeln!(out, "        {} {}{i} = {seed};", ty.name(), ty.prefix());
            }
        }
        // Every few methods one loop is long, so compiled code reaches its
        // safepoints.
        if n.is_multiple_of(8) {
            let _ = writeln!(out, "        for (int k = 0; k < 20000; k++) {{");
            let _ = writeln!(
                out,
                "            i0 = i0 * 31 + k; l0 += i0; d0 = d0 * 0.5 + k;"
            );
            let _ = writeln!(out, "        }}");
        }
        let count = 3 + self.rng.below(6);
        self.statements(out, 2, 3, count);
        let _ = writeln!(
            out,
            "        return l0 + 31L * l1 + l2 + i0 + 17L * i1 + i2 + (long) f0 + 3L * (long) f1 \
             + Float.floatToIntBits(f2) + (long) d0 + (long) (d1 * 7.0) + Double.doubleToLongBits(d2);"
        );
        let _ = writeln!(out, "    }}");
    }

    fn program(&mut self, methods: usize) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "public final class Agree {{");
        for ty in TYPES {
            for (name, body) in ty.leaves() {
                let t = ty.name();
                let _ = writeln!(out, "    static {t} {name}({t} x, {t} y) {{");
                let _ = writeln!(out, "        {body}");
                let _ = writeln!(out, "    }}");
            }
        }
        for n in 0..methods {
            self.method(&mut out, n);
        }
        let _ = writeln!(
            out,
            "    static void call(int n, int a, long b, float c, double d) {{"
        );
        let _ = writeln!(out, "        try {{");
        let _ = writeln!(out, "            long r;");
        let _ = writeln!(out, "            switch (n) {{");
        for n in 0..methods {
            let _ = writeln!(out, "            case {n}: r = m{n}(a, b, c, d); break;");
        }
        let _ = writeln!(out, "            default: r = 0;");
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "            System.out.println(n + \" \" + r);");
        let _ = writeln!(out, "        }} catch (ArithmeticException e) {{");
        let _ = writeln!(out, "            System.out.println(n + \" / by zero\");");
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    public static void main(String[] args) {{");
        let _ = writeln!(
            out,
            "        int[] as = {{0, 1, -1, 1000, 0x7fffffff, 0x80000000}};"
        );
        let _ = writeln!(
            out,
            "        long[] bs = {{0L, 5L, -1L, 0x123456789abcdefL, 0x8000000000000000L, 77L}};"
        );
        let _ = writeln!(
            out,
            "        float[] cs = {{0.0f, -0.0f, 2.5f, 1e20f, -7.75f, 0.0f / 0.0f}};"
        );
        let _ = writeln!(
            out,
            "        double[] ds = {{0.0, 1.0, -2.5e10, 1e-5, 3.0, 0.0 / 0.0}};"
        );
        let _ = writeln!(out, "        for (int n = 0; n < {methods}; n++) {{");
        let _ = writeln!(out, "            for (int i = 0; i < as.length; i++) {{");
        let _ = writeln!(out, "                call(n, as[i], bs[i], cs[i], ds[i]);");
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}");
        out
    }
}

fn env_or(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// Runs `Agree` on FastEmu with compiling `jit`: what it printed, and the
/// compiler's counts.
fn run_fastemu(classes: &Path, jit: JitConfig) -> (String, JitStats) {
    let mode = jit.mode;
    let lines: Arc<Mutex<Vec<LogLine>>> = Arc::default();
    let sink = Arc::clone(&lines);
    let config = VmConfig {
        log: Arc::new(move |line| sink.lock().unwrap().push(line)),
        jit,
        // Room for the code of a long run's every method.
        limits: VmLimits {
            max_code_bytes: 256 << 20,
            ..VmLimits::default()
        },
        ..VmConfig::default()
    };
    let vm = Vm::new(config, Arc::new(DirSource::new(classes)), Vec::new());
    vm.run_main("Agree", &[]).expect("starting the main thread");
    assert!(
        vm.wait_finished(Some(Duration::from_secs(300))),
        "Agree finished"
    );
    let lines = lines.lock().unwrap();
    let err: Vec<&str> = lines
        .iter()
        .filter(|l| l.level != LogLevel::Out)
        .map(|l| l.text.as_str())
        .collect();
    assert!(err.is_empty(), "FastEmu ({mode:?}) wrote: {err:?}");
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

#[test]
fn generated_methods_give_the_same_results_interpreted_and_compiled() {
    let (Some(javac), Some(java)) = (tool("javac"), tool("java")) else {
        assert!(
            std::env::var("FASTEMU_REQUIRE_JAVA").as_deref() != Ok("1"),
            "FASTEMU_REQUIRE_JAVA=1 but there is no JDK"
        );
        eprintln!("skipping: no JDK in JAVA_HOME or on the PATH");
        return;
    };
    let seed = env_or("FASTEMU_AGREE_SEED", 1);
    let methods = env_or("FASTEMU_AGREE_METHODS", 48) as usize;
    let mut generator = Gen {
        rng: Rng(0x9e37_79b9_7f4a_7c15 ^ seed.wrapping_mul(0x2545_f491_4f6c_dd1d) | 1),
        loops: Vec::new(),
        next_loop: 0,
    };
    let source = generator.program(methods);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("jit-agree-{seed}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("making the folder");
    let file = dir.join("Agree.java");
    std::fs::write(&file, &source).expect("writing the program");
    let output = Command::new(&javac)
        .args(["--release", "8", "-nowarn", "-d"])
        .arg(&dir)
        .arg(&file)
        .output()
        .expect("running javac");
    assert!(
        output.status.success(),
        "javac failed on seed {seed}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reference = Command::new(&java)
        .args(QUIET_JVM)
        .args(["-Xss8m", "-cp"])
        .arg(&dir)
        .arg("Agree")
        .output()
        .expect("running java");
    let want = String::from_utf8_lossy(&reference.stdout)
        .replace("\r\n", "\n")
        .trim_end()
        .to_owned();
    assert_eq!(want.lines().count(), methods * 6, "the JDK ran every call");

    let off = JitConfig {
        mode: JitMode::Off,
        ..JitConfig::default()
    };
    let (interpreted, _) = run_fastemu(&dir, off);
    assert!(
        interpreted == want,
        "seed {seed}, interpreted: {}",
        first_difference(&want, &interpreted)
    );
    // With the default allocator, and with the single-pass one that long
    // methods take.
    for fast_above in [usize::MAX, 0] {
        let eager = JitConfig {
            mode: JitMode::Eager,
            max_insns: usize::MAX,
            fast_above,
            ..JitConfig::default()
        };
        let (compiled, stats) = run_fastemu(&dir, eager);
        assert!(
            compiled == want,
            "seed {seed}, compiled, single-pass above {fast_above}: {}",
            first_difference(&want, &compiled)
        );
        // Every generated method, `call` and `main` compiled, where the
        // build has the compiler.
        if cfg!(feature = "jit") {
            assert!(stats.compiled >= methods as u64 + 2, "{stats:?}");
            assert_eq!(stats.failed, 0, "{stats:?}");
        }
    }
    // Every method compiled at its second call, with the small methods it
    // calls inlined.
    let hot = JitConfig {
        mode: JitMode::On,
        call_threshold: 2,
        loop_threshold: 1,
        max_insns: usize::MAX,
        background: false,
        ..JitConfig::default()
    };
    let (compiled, stats) = run_fastemu(&dir, hot);
    assert!(
        compiled == want,
        "seed {seed}, compiled at the second call: {}",
        first_difference(&want, &compiled)
    );
    if cfg!(feature = "jit") {
        assert!(stats.inlined > 0, "{stats:?}");
        assert_eq!(stats.failed, 0, "{stats:?}");
    }
    // And with the machine code made on the compile thread while the
    // program goes on: each method runs interpreted until its code is
    // installed, whenever that is.
    let background = JitConfig {
        background: true,
        ..hot
    };
    let (compiled, _) = run_fastemu(&dir, background);
    assert!(
        compiled == want,
        "seed {seed}, compiled at the second call in the background: {}",
        first_difference(&want, &compiled)
    );
}
