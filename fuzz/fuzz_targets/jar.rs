//! A JAR, as the app opens it: its index, its manifest and MIDlets, the
//! search for MIDlet classes when it lists none, its icon, and its entries
//! read as the class loader and `getResourceAsStream` read them.

#![no_main]

use std::sync::Arc;

use fastemu_jvm::ClassSource;
use fastemu_jvm::classfile::ClassFile;
use fastemu_midp::suite::fuzzing::read_info;
use fastemu_midp::suite::zip::MAX_ENTRIES;
use fastemu_midp::suite::{
    JarSource, MAX_DESCRIPTION_CHARS, MAX_DISPLAY_CHARS, ZipArchive, attributes,
};
use libfuzzer_sys::fuzz_target;

/// The largest icon the suite reader keeps, as SECURITY.md gives it.
const MAX_ICON_BYTES: usize = 1024 * 1024;

/// What one read of an entry may inflate to here, which keeps a run fast.
const READ_BYTES: usize = 64 * 1024;

/// The entries read one by one.
const READ_ENTRIES: usize = 16;

fuzz_target!(|data: &[u8]| {
    let Ok(jar) = ZipArchive::new(data.to_vec()) else {
        return;
    };
    assert!(jar.entries().len() <= MAX_ENTRIES);
    let jar = Arc::new(jar);

    let (info, _notes) = read_info(&jar, &[]);
    let chars = |text: &str| text.chars().count();
    assert!(chars(&info.name) <= MAX_DISPLAY_CHARS);
    assert!(chars(&info.vendor) <= MAX_DISPLAY_CHARS);
    assert!(chars(&info.version) <= MAX_DISPLAY_CHARS);
    assert!(
        info.description
            .as_deref()
            .is_none_or(|d| chars(d) <= MAX_DESCRIPTION_CHARS)
    );
    assert!(info.icon.as_ref().is_none_or(|i| i.len() <= MAX_ICON_BYTES));
    assert!(info.properties.len() <= attributes::MAX_ATTRIBUTES);
    for midlet in &info.midlets {
        assert!(chars(&midlet.name) <= MAX_DISPLAY_CHARS);
        assert!(attributes::is_class_name(&midlet.class_name));
    }
    let _ = info.declared_screen();

    let source = JarSource::new(Arc::clone(&jar), None);
    for entry in jar.entries().iter().take(READ_ENTRIES) {
        if let Ok(bytes) = jar.read_limited(entry, READ_BYTES) {
            assert!(bytes.len() <= READ_BYTES);
        }
        let name = entry.display_name();
        match name.strip_suffix(".class") {
            Some(class) => {
                if let Some(bytes) = source.class_bytes(class) {
                    let _ = ClassFile::parse(&bytes);
                }
            }
            None => {
                let _ = source.resource_within(&name, READ_BYTES);
            }
        }
    }
});
