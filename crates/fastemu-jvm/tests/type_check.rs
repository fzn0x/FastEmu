//! The type check on code javac wrote: every method of the differential
//! programs in `tests/java/` and of the bench MIDlet's kernels passes,
//! besides the class initializers, which the check refuses by rule.
//!
//! The programs compile once with `javac --release 8`, so their classes are
//! of version 52 and carry `StackMapTable`. The JDK comes from `JAVA_HOME`
//! or the `PATH`. Without one the test prints why and passes, unless
//! `FASTEMU_REQUIRE_JAVA=1` is set (CI sets it).

use std::path::{Path, PathBuf};
use std::process::Command;

use fastemu_jvm::classfile::{ClassFile, StackMap};
use fastemu_jvm::typecheck::{Refusal, check_class};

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

/// The Java sources: the differential programs, the kernels and their
/// driver.
fn sources() -> Vec<PathBuf> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut sources: Vec<PathBuf> = std::fs::read_dir(manifest.join("tests/java"))
        .expect("reading tests/java")
        .map(|e| e.expect("an entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "java"))
        .collect();
    sources.sort();
    sources.push(manifest.join("../../tools/xtask/bench/midlet/fastemu/bench/Kernels.java"));
    sources.push(manifest.join("tests/kernels_java/fastemu/bench/Driver.java"));
    sources
}

/// Compiles the sources into a folder of their own; `Err` says why there
/// is no JDK.
fn compile() -> Result<PathBuf, String> {
    let javac = tool("javac").ok_or("no javac in JAVA_HOME or on the PATH")?;
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("type-check-classes");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let output = Command::new(&javac)
        .args([
            "--release",
            "8",
            "-g",
            "-encoding",
            "UTF-8",
            "-nowarn",
            "-d",
        ])
        .arg(&out)
        .args(sources())
        .output()
        .map_err(|e| format!("running javac: {e}"))?;
    assert!(
        output.status.success(),
        "javac failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(out)
}

/// Every class file under `dir`.
fn class_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("reading the classes") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            class_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "class") {
            out.push(path);
        }
    }
}

#[test]
fn every_method_of_the_test_programs_and_the_kernels_passes() {
    let dir = match compile() {
        Ok(dir) => dir,
        Err(why) => {
            assert!(
                std::env::var("FASTEMU_REQUIRE_JAVA").as_deref() != Ok("1"),
                "FASTEMU_REQUIRE_JAVA=1 but {why}"
            );
            eprintln!("skipping: {why}");
            return;
        }
    };
    let mut files = Vec::new();
    class_files(&dir, &mut files);
    files.sort();
    let (mut passed, mut initializers, mut with_maps) = (0, 0, 0);
    let mut refused = Vec::new();
    let mut kernels = 0;
    for file in &files {
        let class = ClassFile::parse(&std::fs::read(file).expect("reading a class"))
            .expect("javac's classes parse");
        assert_eq!(class.major_version, 52, "{}", class.name);
        with_maps += class
            .methods
            .iter()
            .filter_map(|m| m.code.as_ref())
            .filter(|code| matches!(code.stack_map, StackMap::Table(_)))
            .count();
        for m in check_class(&class) {
            let name = format!("{}.{}{}", class.name, m.name, m.descriptor);
            match m.verdict {
                Ok(()) => {
                    passed += 1;
                    kernels += usize::from(class.name.starts_with("fastemu/bench/"));
                }
                Err(Refusal::ClassInit) if &*m.name == "<clinit>" => initializers += 1,
                Err(why) => refused.push(format!("{name}: {why}")),
            }
        }
    }
    eprintln!(
        "{} classes: {passed} methods pass, {kernels} of them the kernels' and the driver's, \
         {with_maps} with a StackMapTable; {initializers} class initializers refused",
        files.len()
    );
    assert!(refused.is_empty(), "refused:\n{}", refused.join("\n"));
    // The programs have loops, branches and handlers: the maps are read.
    assert!(with_maps > 100, "{with_maps} methods with a map");
    assert!(kernels > 10, "{kernels} methods of the kernels");
}
