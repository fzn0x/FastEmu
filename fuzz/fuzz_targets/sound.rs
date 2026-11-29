//! A sound, as `Manager.createPlayer` and the vendor sound APIs read it:
//! the first byte picks the format, as a content type would, or lets the
//! data's signature pick it; the rest is the file. The player is started,
//! rendered for a moment, moved to another media time and rendered again.

#![no_main]

use std::sync::OnceLock;

use fastemu_audio::{Engine, EngineConfig, Format, GroupLimits};
use libfuzzer_sys::fuzz_target;

/// The frames rendered after each start and seek: 64 ms at 8 kHz.
const FRAMES: usize = 512;

fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| Engine::new(EngineConfig { sample_rate: 8000 }))
}

fuzz_target!(|data: &[u8]| {
    let Some((&pick, file)) = data.split_first() else {
        return;
    };
    let engine = engine();
    let group = engine.create_group();
    // One pick in seven of each format, and one that sniffs the data.
    let player = match Format::ALL.get(usize::from(pick % 7)) {
        Some(&format) => group.create_player_as(file, format),
        None => group.create_player(file, None),
    };
    if let Ok(player) = player {
        assert!(group.memory_bytes() <= GroupLimits::DEFAULT.max_bytes);
        let duration = player.duration().unwrap_or(0);
        let mut out = [0.0f32; 2 * FRAMES];
        if player.start().is_ok() {
            engine.render(&mut out);
            let _ = player.set_media_time(duration.max(0) / 256 * i64::from(pick));
            engine.render(&mut out);
        }
        assert!(out.iter().all(|s| s.is_finite()));
        player.close();
    }
    group.close();
});
