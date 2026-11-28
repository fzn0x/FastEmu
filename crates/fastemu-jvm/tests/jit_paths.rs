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
//! The programs compile with `javac --release 8`, so their methods carry
//! the stack maps compiled code needs. The JDK comes from `JAVA_HOME` or
//! the `PATH`. Without one the tests print why and pass, unless
//! `FASTEMU_REQUIRE_JAVA=1` is set (CI sets it).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use fastemu_core::{LogLevel, LogLine};
use fastemu_jvm::{DirSource, JitConfig, JitMode, JitStats, Vm, VmConfig};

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

/// Runs `class` in the three ways and checks each against the JDK.
/// Returns the counts of the two compiled runs, hot and eager.
fn agrees(class: &str) -> Option<(JitStats, JitStats)> {
    let classes = compiled(class)?;
    let want = on_jdk(classes, class);
    assert!(!want.is_empty(), "{class} printed nothing on the JDK");
    let off = JitConfig {
        mode: JitMode::Off,
        ..JitConfig::default()
    };
    let hot = JitConfig {
        mode: JitMode::On,
        call_threshold: 2,
        loop_threshold: 1,
    };
    let eager = JitConfig {
        mode: JitMode::Eager,
        ..JitConfig::default()
    };
    let mut stats = Vec::new();
    for jit in [off, hot, eager] {
        let (got, s) = on_fastemu(classes, class, jit);
        assert!(
            got == want,
            "{class}, {:?}: {}",
            jit.mode,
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
    }
}

#[test]
fn allocation_casts_throws_monitors_and_constants_give_the_interpreters_results() {
    if let Some((hot, eager)) = agrees("Objects") {
        compiled_some(&hot);
        compiled_some(&eager);
    }
}
