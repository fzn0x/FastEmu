//! The type check on real games: every class of every JAR in
//! `FASTEMU_GAMES_DIR`, the folder the soak test of `many_instances` reads.
//! It prints, for each game, how many methods pass and why the others are
//! refused. A class that does not parse is passed over, as the game would
//! fail to load it.
//!
//! Every refusal must be one that code a verifier accepts can earn: a
//! class initializer, a method too large, a subroutine, an instruction
//! FastEmu does not run, or code that does not decode. A method with no
//! map, which a class that was never preverified has, can also lack the
//! frames it needs. Any other refusal fails the test, since it shows a bug
//! in the check or a class no phone would load.
//!
//! It is ignored by default, since it needs games the repository cannot
//! hold:
//!
//! ```text
//! FASTEMU_GAMES_DIR=/path/to/jars cargo test -p fastemu-midp --test type_check_games -- --ignored --nocapture
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use fastemu_jvm::classfile::{ClassFile, StackMap};
use fastemu_jvm::typecheck::{Refusal, check_class};
use fastemu_midp::suite::zip::ZipArchive;

/// The JARs in `dir`.
fn jars(dir: &Path) -> Vec<PathBuf> {
    let mut jars: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("reading FASTEMU_GAMES_DIR")
        .map(|e| e.expect("an entry").path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar")))
        .collect();
    jars.sort();
    jars
}

/// The rule a refusal names, without its offsets.
fn rule(why: &Refusal) -> String {
    let text = format!("{why:?}");
    text.split([' ', '(', '{']).next().unwrap_or("").to_owned()
}

/// Whether code a verifier accepts can earn the refusal, for a method
/// whose map is `map`.
fn real_code_earns(why: &Refusal, map: &StackMap) -> bool {
    let no_map = matches!(map, StackMap::None);
    match why {
        Refusal::ClassInit
        | Refusal::CodeTooLong { .. }
        | Refusal::Subroutine { .. }
        | Refusal::Unsupported { .. }
        | Refusal::BadCode(_) => true,
        Refusal::NoFrameAtTarget { .. }
        | Refusal::NoFrameAfterTransfer { .. }
        | Refusal::NoFrameAtHandler { .. } => no_map,
        _ => false,
    }
}

#[test]
#[ignore = "checks real games from FASTEMU_GAMES_DIR; see the module documentation"]
fn every_method_of_real_games_passes_or_has_a_reason() {
    let dir = std::env::var_os("FASTEMU_GAMES_DIR")
        .map(PathBuf::from)
        .expect("FASTEMU_GAMES_DIR names a folder of JARs");
    let files = jars(&dir);
    assert!(!files.is_empty(), "no JARs in {}", dir.display());
    let mut totals: BTreeMap<String, usize> = BTreeMap::new();
    let mut unexpected = Vec::new();
    let (mut all, mut all_passed) = (0, 0);
    for jar in &files {
        let data = std::fs::read(jar).expect("reading a JAR");
        let Ok(archive) = ZipArchive::new(data) else {
            println!("{}: not a JAR", jar.display());
            continue;
        };
        let (mut methods, mut passed, mut cldc, mut table) = (0, 0, 0, 0);
        let mut versions = BTreeMap::new();
        let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
        for entry in archive.entries() {
            if !entry.name.to_ascii_lowercase().ends_with(b".class") {
                continue;
            }
            let Ok(bytes) = archive.read(entry) else {
                continue;
            };
            let Ok(class) = ClassFile::parse(&bytes) else {
                continue;
            };
            *versions.entry(class.major_version).or_insert(0) += 1;
            for code in class.methods.iter().filter_map(|m| m.code.as_ref()) {
                match code.stack_map {
                    StackMap::Cldc(_) => cldc += 1,
                    StackMap::Table(_) => table += 1,
                    StackMap::None | StackMap::Several => {}
                }
            }
            // `check_class` gives a verdict for each method with code, in
            // order.
            let maps = class
                .methods
                .iter()
                .filter_map(|m| m.code.as_ref())
                .map(|code| &code.stack_map);
            for (m, map) in check_class(&class).into_iter().zip(maps) {
                methods += 1;
                match m.verdict {
                    Ok(()) => passed += 1,
                    Err(why) => {
                        *reasons.entry(rule(&why)).or_insert(0) += 1;
                        *totals.entry(rule(&why)).or_insert(0) += 1;
                        if !real_code_earns(&why, map) {
                            unexpected.push(format!(
                                "{}: {}.{}{}: {why}",
                                jar.display(),
                                class.name,
                                m.name,
                                m.descriptor
                            ));
                        }
                    }
                }
            }
        }
        all += methods;
        all_passed += passed;
        println!(
            "{}: versions {versions:?}, {methods} methods, {passed} pass, \
             {cldc} with StackMap, {table} with StackMapTable, refused {reasons:?}",
            jar.display()
        );
    }
    println!(
        "{} JARs: {all} methods, {all_passed} pass, refused {totals:?}",
        files.len()
    );
    assert!(
        unexpected.is_empty(),
        "refusals that real code should not earn:\n{}",
        unexpected.join("\n")
    );
}
