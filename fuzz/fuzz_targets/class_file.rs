//! A class file, as a JAR holds it: parsed, and each method with code
//! decoded and type checked, as the loader and the compiler do.

#![no_main]

use fastemu_jvm::classfile::{
    ClassFile, MAX_MAJOR, MIN_MAJOR, decode_modified_utf8, encode_modified_utf8,
};
use fastemu_jvm::typecheck::check_class;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(class) = ClassFile::parse(data) {
        assert!((MIN_MAJOR..=MAX_MAJOR).contains(&class.major_version));
        let checks = check_class(&class);
        let with_code = class.methods.iter().filter(|m| m.code.is_some()).count();
        assert_eq!(checks.len(), with_code);
    }
    // The constant pool's text: whatever the bytes, the UTF-16 they give
    // comes back the same through the encoder.
    let units = decode_modified_utf8(data).utf16();
    assert_eq!(
        decode_modified_utf8(&encode_modified_utf8(&units)).utf16(),
        units
    );
});
