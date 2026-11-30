//! A JAD or a manifest: its attributes, its MIDlets, and the places in the
//! JAD's folder its `MIDlet-Jar-URL` may send the app to look for the JAR.

#![no_main]

use std::collections::HashSet;
use std::path::{Component, Path};

use fastemu_midp::suite::attributes;
use fastemu_midp::suite::fuzzing::jar_candidates;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let attrs = attributes::parse(data);
    assert!(attrs.len() <= attributes::MAX_ATTRIBUTES);
    let mut keys = HashSet::new();
    for (key, _) in &attrs {
        assert!(!key.is_empty());
        assert!(keys.insert(key.as_str()), "{key:?} repeats");
    }

    let suite_name = attributes::lookup(&attrs, "MIDlet-Name").unwrap_or_default();
    let (midlets, _notes) = attributes::midlets(&attrs, suite_name);
    for midlet in &midlets {
        assert!(attributes::is_class_name(&midlet.class_name));
    }

    // The JAR's place never leaves the JAD's folder, whatever the URL says.
    let dir = Path::new("games");
    let text = String::from_utf8_lossy(data);
    let urls = attributes::lookup(&attrs, "MIDlet-Jar-URL")
        .into_iter()
        .chain([text.as_ref()]);
    for url in urls {
        for candidate in jar_candidates(dir, url) {
            let rest = candidate
                .strip_prefix(dir)
                .unwrap_or_else(|_| panic!("{} is not in {}", candidate.display(), dir.display()));
            let parts: Vec<_> = rest.components().collect();
            assert!(!parts.is_empty(), "{url:?} names the folder itself");
            for part in parts {
                let Component::Normal(name) = part else {
                    panic!("{url:?} gives {}", candidate.display());
                };
                assert!(name.len() <= 255, "{url:?} gives a long name");
            }
        }
    }
});
