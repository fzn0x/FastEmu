//! Drawing a game's screen: uploading each new frame to GPUI's image atlas
//! once, at the game's own size, and freeing the frame before it.
//!
//! The GPU draws the frame at whatever size the tile gives it. FastEmu's
//! GPUI keeps an enlarged image sharp in every renderer (wgpu for Android
//! and Linux, DirectX for Windows, Metal for macOS): inside each phone
//! pixel the colour is the pixel's own, and only within half a device
//! pixel of an edge do two neighbours blend. At a whole factor every phone
//! pixel is the same square, as with the nearest filter; between whole
//! factors no column comes out wider than its neighbours. So a resize, a
//! layout change or the Fit and Sharp choice uploads nothing new.
//!
//! An upload makes no buffer of its own in any renderer. Where GPUI draws
//! with wgpu, the frame's pixels go into staging memory the renderer
//! reuses, and the frame's own commands copy them into the atlas.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use fastemu_core::{Frame, InstanceId};
use gpui::{Bounds, Corners, Pixels, RenderImage, Window};

use crate::pixels::{Bgra, screen_bgra};

/// Wraps BGRA bytes in the image type GPUI paints.
pub fn render_image(bgra: Bgra) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(bgra.width, bgra.height, bgra.bytes)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

/// Which picture an uploaded image shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImageKey {
    instance: InstanceId,
    serial: u64,
}

/// One tile's uploaded screen image and where it was last drawn.
///
/// The image lives in GPUI's atlas until it is dropped there. A new frame
/// replaces it, and the old one is dropped as soon as the new one is
/// painted, so a tile holds one image however long a game runs.
#[derive(Default)]
pub struct ScreenCache {
    image: Option<(ImageKey, Arc<RenderImage>)>,
    /// Where the screen was drawn in the last frame, for mapping pointer
    /// positions to phone pixels.
    drawn: Option<Bounds<Pixels>>,
    /// How many frames this tile uploaded, for tests to count.
    #[cfg(test)]
    uploads: u64,
}

/// Shared between a tile and the canvas that paints it.
pub type SharedScreen = Rc<RefCell<ScreenCache>>;

impl ScreenCache {
    /// Paints `frame` of `instance` into `bounds`, at any size.
    pub fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        instance: InstanceId,
        frame: &Frame,
        window: &mut Window,
    ) {
        self.drawn = Some(bounds);
        let key = ImageKey {
            instance,
            serial: frame.serial(),
        };
        let mut replaced = None;
        if self.image.as_ref().is_none_or(|(k, _)| *k != key) {
            let Some(image) = render_image(screen_bgra(frame, 1)) else {
                return;
            };
            #[cfg(test)]
            {
                self.uploads += 1;
            }
            replaced = self.image.replace((key, image)).map(|(_, old)| old);
        }
        if let Some((_, image)) = &self.image {
            window
                .paint_image(
                    bounds,
                    bounds,
                    Corners::default(),
                    Arc::clone(image),
                    0,
                    false,
                )
                .ok();
        }
        // The old frame goes only once the new one is in the atlas. Dropped
        // first, it could leave its atlas texture empty, which the atlas
        // frees, and the new frame would need a texture made anew.
        if let Some(old) = replaced {
            window.drop_image(old).ok();
        }
    }

    /// Frees the uploaded image, when the tile closes or restarts.
    pub fn release(&mut self, window: &mut Window) {
        if let Some((_, image)) = self.image.take() {
            window.drop_image(image).ok();
        }
        self.drawn = None;
    }

    pub fn drawn(&self) -> Option<Bounds<Pixels>> {
        self.drawn
    }

    /// The image currently in the atlas, if any.
    #[cfg(test)]
    pub fn image(&self) -> Option<&Arc<RenderImage>> {
        self.image.as_ref().map(|(_, image)| image)
    }

    #[cfg(test)]
    pub fn uploads(&self) -> u64 {
        self.uploads
    }
}
