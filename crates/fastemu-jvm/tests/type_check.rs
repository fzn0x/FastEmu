//! The type check on code javac wrote: every method of the differential
//! programs in `tests/java/` and of the bench MIDlet's kernels passes,
//! besides the class initializers, which the check refuses by rule. The
//! same methods pass with their maps rewritten in the CLDC format. And
//! the same classes, mutated at random, are refused or pass, but never
//! make the check panic.
//!
//! The programs compile once with `javac --release 8`, so their classes are
//! of version 52 and carry `StackMapTable`. The JDK comes from `JAVA_HOME`
//! or the `PATH`. Without one the tests print why and pass, unless
//! `FASTEMU_REQUIRE_JAVA=1` is set (CI sets it).
//!
//! The mutations are seeded, so a failure names a round that fails again.
//! An ignored test runs many more of them:
//!
//! ```text
//! FASTEMU_MUTATIONS=1000000 cargo test -p fastemu-jvm --release --test type_check -- --ignored --nocapture
//! ```

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use fastemu_jvm::classfile::{ClassFile, CodeAttr, ExceptionHandler, MethodInfo, StackMap, access};
use fastemu_jvm::typecheck::{MethodCheck, Refusal, check_class};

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

/// The bytes of every class the sources compile to, once; `Err` says why
/// there is no JDK.
fn compiled() -> &'static Result<Vec<Vec<u8>>, String> {
    static CLASSES: OnceLock<Result<Vec<Vec<u8>>, String>> = OnceLock::new();
    CLASSES.get_or_init(|| {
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
        let mut files = Vec::new();
        class_files(&out, &mut files);
        files.sort();
        Ok(files
            .iter()
            .map(|f| std::fs::read(f).expect("reading a class"))
            .collect())
    })
}

/// The compiled classes, or `None` after saying why there are none.
fn classes(test: &str) -> Option<&'static [Vec<u8>]> {
    match compiled() {
        Ok(classes) => Some(classes),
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

fn parse(bytes: &[u8]) -> ClassFile {
    ClassFile::parse(bytes).expect("javac's classes parse")
}

/// The methods `checks` refuses, but for class initializers, which the
/// check refuses by rule.
fn refused(class: &ClassFile, checks: Vec<MethodCheck>) -> Vec<String> {
    checks
        .into_iter()
        .filter_map(|m| match m.verdict {
            Ok(()) => None,
            Err(Refusal::ClassInit) if &*m.name == "<clinit>" => None,
            Err(why) => Some(format!("{}.{}{}: {why}", class.name, m.name, m.descriptor)),
        })
        .collect()
}

#[test]
fn every_method_of_the_test_programs_and_the_kernels_passes() {
    let Some(classes) = classes("every_method_passes") else {
        return;
    };
    let (mut passed, mut initializers, mut with_maps, mut kernels) = (0, 0, 0, 0);
    let mut not_passed = Vec::new();
    for bytes in classes {
        let class = parse(bytes);
        assert_eq!(class.major_version, 52, "{}", class.name);
        with_maps += class
            .methods
            .iter()
            .filter_map(|m| m.code.as_ref())
            .filter(|code| matches!(code.stack_map, StackMap::Table(_)))
            .count();
        let checks = check_class(&class);
        for m in &checks {
            match m.verdict {
                Ok(()) => {
                    passed += 1;
                    kernels += usize::from(class.name.starts_with("fastemu/bench/"));
                }
                Err(_) => initializers += usize::from(&*m.name == "<clinit>"),
            }
        }
        not_passed.extend(refused(&class, checks));
    }
    eprintln!(
        "{} classes: {passed} methods pass, {kernels} of them the kernels' and the \
         driver's, {with_maps} with a StackMapTable; {initializers} class initializers refused",
        classes.len()
    );
    assert!(not_passed.is_empty(), "refused:\n{}", not_passed.join("\n"));
    // The programs have loops, branches and handlers: the maps are read.
    assert!(with_maps > 100, "{with_maps} methods with a map");
    assert!(kernels > 10, "{kernels} methods of the kernels");
}

/// One kind of a map, as its bytes: the tag, and the index or offset of an
/// `Object` or an `Uninitialized`.
type Entry = Vec<u8>;

fn entry(map: &[u8], at: &mut usize) -> Entry {
    let len = if matches!(map[*at], 7 | 8) { 3 } else { 1 };
    let e = map[*at..*at + len].to_vec();
    *at += len;
    e
}

fn u16_at(map: &[u8], at: &mut usize) -> u16 {
    let v = u16::from_be_bytes([map[*at], map[*at + 1]]);
    *at += 2;
    v
}

/// The locals a method starts with, one entry for each, a `long` as one:
/// `this` and every reference as `Null`, which the check takes as any
/// other reference.
fn initial_entries(method: &MethodInfo) -> Vec<Entry> {
    let mut entries = Vec::new();
    if method.access & access::STATIC == 0 {
        entries.push(vec![5]);
    }
    let desc = method.descriptor.as_bytes();
    let mut at = 1;
    while desc[at] != b')' {
        let start = at;
        while desc[at] == b'[' {
            at += 1;
        }
        if desc[at] == b'L' {
            at += desc[at..].iter().position(|&b| b == b';').expect("a ;");
        }
        at += 1;
        entries.push(match desc[start] {
            b'J' => vec![4],
            b'D' => vec![3],
            b'F' => vec![2],
            b'L' | b'[' => vec![5],
            _ => vec![1],
        });
    }
    entries
}

/// The `StackMapTable` `table` of `method` written as a CLDC `StackMap`:
/// every frame whole, at its offset.
fn to_cldc(table: &[u8], method: &MethodInfo) -> Vec<u8> {
    let mut at = 0;
    let count = u16_at(table, &mut at);
    let mut out = count.to_be_bytes().to_vec();
    let mut locals = initial_entries(method);
    let mut last: Option<u32> = None;
    for _ in 0..count {
        let frame_type = table[at];
        at += 1;
        let delta = match frame_type {
            0..=63 => u32::from(frame_type),
            64..=127 => u32::from(frame_type - 64),
            _ => u32::from(u16_at(table, &mut at)),
        };
        let offset = last.map_or(delta, |last| last + delta + 1);
        last = Some(offset);
        let mut stack = Vec::new();
        match frame_type {
            0..=63 | 251 => {}
            64..=127 | 247 => stack.push(entry(table, &mut at)),
            248..=250 => locals.truncate(locals.len() - usize::from(251 - frame_type)),
            252..=254 => {
                for _ in 251..frame_type {
                    locals.push(entry(table, &mut at));
                }
            }
            255 => {
                let n = u16_at(table, &mut at);
                locals = (0..n).map(|_| entry(table, &mut at)).collect();
                let n = u16_at(table, &mut at);
                stack = (0..n).map(|_| entry(table, &mut at)).collect();
            }
            _ => panic!("javac writes no frame of type {frame_type}"),
        }
        out.extend((offset as u16).to_be_bytes());
        out.extend((locals.len() as u16).to_be_bytes());
        out.extend(locals.iter().flatten());
        out.extend((stack.len() as u16).to_be_bytes());
        out.extend(stack.iter().flatten());
    }
    assert_eq!(at, table.len(), "the whole table is read");
    out
}

/// `class` with each `StackMapTable` written as a CLDC `StackMap`, and how
/// many it rewrote.
fn with_cldc_maps(mut class: ClassFile) -> (ClassFile, usize) {
    let mut rewritten = 0;
    for method in &mut class.methods {
        let info = method.clone();
        if let Some(code) = &mut method.code
            && let StackMap::Table(table) = &code.stack_map
        {
            code.stack_map = StackMap::Cldc(to_cldc(table, &info).into());
            rewritten += 1;
        }
    }
    (class, rewritten)
}

#[test]
fn every_method_passes_with_its_map_in_the_cldc_format_too() {
    let Some(classes) = classes("cldc_format") else {
        return;
    };
    let mut rewritten = 0;
    let mut not_passed = Vec::new();
    for bytes in classes {
        let (class, n) = with_cldc_maps(parse(bytes));
        rewritten += n;
        let checks = check_class(&class);
        not_passed.extend(refused(&class, checks));
    }
    eprintln!("{rewritten} maps written as CLDC maps");
    assert!(not_passed.is_empty(), "refused:\n{}", not_passed.join("\n"));
    assert!(rewritten > 100, "{rewritten} maps");
}

/// A small generator of the mutations, xorshift64*, seeded.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number below `n`, which must not be 0.
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

/// Opcodes whose next byte names a local: the loads, the stores, `iinc`
/// and `ret`.
fn names_a_local(op: u8) -> bool {
    matches!(op, 0x15..=0x19 | 0x36..=0x3a | 0x84 | 0xa9)
}

/// Changes the code or the map of `method` in one of the ways a damaged or
/// crafted class could, and says how.
fn mutate(method: &mut MethodInfo, rng: &mut Rng) -> &'static str {
    let Some(code) = &mut method.code else {
        return "nothing";
    };
    let len = code.code.len();
    let map = code.stack_map.bytes().to_vec();
    let set_map = |code: &mut CodeAttr, bytes: Vec<u8>| {
        code.stack_map = match code.stack_map {
            StackMap::Cldc(_) => StackMap::Cldc(bytes.into()),
            _ => StackMap::Table(bytes.into()),
        };
    };
    match rng.below(12) {
        0 => {
            let at = rng.below(len);
            code.code[at] ^= 1 << rng.below(8);
            "a bit of the code"
        }
        1 | 2 if !map.is_empty() => {
            let mut map = map;
            let at = rng.below(map.len());
            map[at] ^= 1 << rng.below(8);
            set_map(code, map);
            "a bit of the map"
        }
        3 if !map.is_empty() => {
            // Most bytes of a map are tags, frame types and counts.
            let mut map = map;
            let at = rng.below(map.len());
            map[at] = rng.below(10) as u8;
            set_map(code, map);
            "a tag of the map"
        }
        4 => {
            let at: Vec<usize> = (0..len.saturating_sub(1))
                .filter(|&i| names_a_local(code.code[i]))
                .collect();
            if at.is_empty() {
                return "no local";
            }
            let i = at[rng.below(at.len())];
            code.code[i + 1] = rng.below(usize::from(code.max_locals) + 3) as u8;
            "a local index"
        }
        5 => {
            // A short load or store of another local or kind.
            let at: Vec<usize> = (0..len)
                .filter(|&i| matches!(code.code[i], 0x1a..=0x2d | 0x3b..=0x4e))
                .collect();
            if at.is_empty() {
                return "no short load";
            }
            let i = at[rng.below(at.len())];
            let base = if code.code[i] <= 0x2d { 0x1a } else { 0x3b };
            code.code[i] = base + rng.below(20) as u8;
            "a short load or store"
        }
        6 => {
            // A branch inserted or written over the code, to anywhere.
            let at = rng.below(len);
            let op = [0xa7, 0x99, 0x9a, 0xc6, 0xa2][rng.below(5)];
            let offset = (rng.below(2 * len + 1) as i64 - len as i64) as i16;
            let [hi, lo] = offset.to_be_bytes();
            if rng.below(2) == 0 {
                code.code.splice(at..at, [op, hi, lo]);
            } else {
                let end = (at + 3).min(len);
                code.code.splice(at..end, [op, hi, lo]);
            }
            "a branch"
        }
        7 => {
            let value = rng.below(12) as u16;
            if rng.below(2) == 0 {
                code.max_locals = value;
            } else {
                code.max_stack = value;
            }
            "max_locals or max_stack"
        }
        8 if !map.is_empty() => {
            let mut map = map;
            match rng.below(3) {
                0 => map.truncate(rng.below(map.len())),
                1 => map.push(rng.byte()),
                _ => {
                    let (a, b) = (rng.below(map.len()), rng.below(map.len()));
                    map.swap(a, b);
                }
            }
            set_map(code, map);
            "the length or order of the map"
        }
        9 => {
            code.stack_map = match std::mem::take(&mut code.stack_map) {
                StackMap::Cldc(bytes) => StackMap::Table(bytes),
                StackMap::Table(bytes) => StackMap::Cldc(bytes),
                _ => StackMap::Several,
            };
            "the format of the map"
        }
        10 => {
            let pc = |rng: &mut Rng| rng.below(len + 2) as u16;
            let handler = ExceptionHandler {
                start_pc: pc(rng),
                end_pc: pc(rng),
                handler_pc: pc(rng),
                catch_type: 0,
            };
            match code.handlers.len() {
                0 => code.handlers.push(handler),
                n => code.handlers[rng.below(n)] = handler,
            }
            "a handler"
        }
        _ => {
            code.code.insert(rng.below(len + 1), rng.byte());
            "a byte inserted in the code"
        }
    }
}

/// Runs `rounds` mutations from `seed`: one to three changes of a method
/// of a class, or bit flips anywhere in a class file, each class with its
/// own map and with its map in the CLDC format. Every one must be refused
/// or pass, and none may panic.
fn mutations(seed: u64, rounds: usize) {
    let Some(classes) = classes("mutations") else {
        return;
    };
    // Each method alone in a class, so a round checks only the method it
    // changed, in both formats.
    let mut seeds: Vec<ClassFile> = Vec::new();
    for bytes in classes {
        let class = parse(bytes);
        let cldc = with_cldc_maps(class.clone()).0;
        for class in [class, cldc] {
            for method in class.methods.iter().filter(|m| m.code.is_some()) {
                seeds.push(ClassFile {
                    methods: vec![method.clone()],
                    ..class.clone()
                });
            }
        }
    }
    let mut rng = Rng(seed);
    let (mut refused, mut passed, mut unparsed) = (0, 0, 0);
    for round in 0..rounds {
        let check = if rng.below(4) == 0 {
            // Bit flips anywhere in a class file.
            let mut bytes = classes[rng.below(classes.len())].clone();
            for _ in 0..=rng.below(4) {
                let at = rng.below(bytes.len());
                bytes[at] ^= 1 << rng.below(8);
            }
            let Ok(class) = ClassFile::parse(&bytes) else {
                unparsed += 1;
                continue;
            };
            ("bits of a class file", class)
        } else {
            let mut class = seeds[rng.below(seeds.len())].clone();
            let mut how = "";
            for _ in 0..=rng.below(3) {
                how = mutate(&mut class.methods[0], &mut rng);
            }
            (how, class)
        };
        let (how, class) = check;
        let result = catch_unwind(AssertUnwindSafe(|| check_class(&class)));
        let Ok(checks) = result else {
            panic!(
                "round {round} of seed {seed}: the check panicked on {} after {how}",
                class.name
            );
        };
        for m in checks {
            if m.verdict.is_ok() {
                passed += 1;
            } else {
                refused += 1;
            }
        }
    }
    eprintln!(
        "{rounds} rounds from seed {seed}: {refused} methods refused, {passed} pass, \
         {unparsed} class files that do not parse"
    );
}

#[test]
fn mutated_class_files_are_refused_or_pass_and_never_panic() {
    mutations(0x5EED_0113, 3000);
}

#[test]
#[ignore = "runs many mutations; set FASTEMU_MUTATIONS and run in release"]
fn many_mutated_class_files_never_panic() {
    let rounds = std::env::var("FASTEMU_MUTATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200_000);
    let seed = std::env::var("FASTEMU_MUTATION_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5EED_0078);
    mutations(seed, rounds);
}
