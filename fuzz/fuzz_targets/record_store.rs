//! A record store file, as a game's store opens from the disk, and the
//! name of a store file as the folder of a suite's stores lists it.
//!
//! The first byte gives the length of the store's name in UTF-16 units,
//! which follow it; the rest is the file. Whatever the file holds, what
//! it reads as saves and reads back the same, with no problem found.

#![no_main]

use fastemu_midp::rms::format::StoreData;
use fastemu_midp::rms::name::StoreName;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&len, rest)) = data.split_first() else {
        return;
    };
    let len = usize::from(len % 40);
    let (units, file) = rest.split_at(rest.len().min(len * 2));
    let units: Vec<u16> = units
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    let name = StoreName::new(&units).unwrap_or_else(|| StoreName::from_text("s").unwrap());

    // A name and its file stem match one to one.
    let stem = name.file_stem();
    assert!(stem.is_ascii() && stem.len() <= 160, "{stem:?}");
    assert_eq!(StoreName::from_file_stem(&stem).as_ref(), Some(&name));
    if let Ok(text) = std::str::from_utf8(file)
        && let Some(found) = StoreName::from_file_stem(text)
    {
        assert_eq!(found.file_stem(), text);
    }

    let loaded = StoreData::decode(file, &name, 0);
    let saved = loaded.data.encode();
    assert_eq!(saved.len() as u64, loaded.data.size());
    let again = StoreData::decode(&saved, &name, 1);
    assert!(again.problems.is_empty(), "{:?}", again.problems);
    assert_eq!(again.data, loaded.data);
});
