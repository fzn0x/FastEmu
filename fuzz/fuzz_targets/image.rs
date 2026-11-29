//! An image file, as `Image.createImage` reads it: the size its header
//! declares, which the heap is asked for first, then the decode.

#![no_main]

use fastemu_gfx::{MAX_PIXELS, Surface, probe_frame_bytes, probe_size};
use libfuzzer_sys::fuzz_target;

/// The largest side a decoder accepts, as SECURITY.md gives it.
const MAX_SIDE: u32 = 16384;

/// The largest heap of a phone profile. One request of the runtime may
/// take at most the heap, so the app decodes no image whose header
/// declares more, and no GIF whose first frame needs more.
const MAX_HEAP: u64 = 16 * 1024 * 1024;

fuzz_target!(|data: &[u8]| {
    let declared = probe_size(data);
    if declared.is_some_and(|(w, h)| u64::from(w) * u64::from(h) > MAX_HEAP / 4)
        || probe_frame_bytes(data).is_some_and(|bytes| bytes > MAX_HEAP)
    {
        return;
    }
    let Ok(image) = Surface::decode(data) else {
        return;
    };
    let (width, height) = (image.width(), image.height());
    assert!(width <= MAX_SIDE && height <= MAX_SIDE);
    assert!(u64::from(width) * u64::from(height) <= MAX_PIXELS);
    assert_eq!(image.pixels().len(), width as usize * height as usize);
    // The heap is charged for the size the header declares, before the
    // decode: the image must not come out larger than that.
    assert_eq!(declared, Some((width, height)));
});
