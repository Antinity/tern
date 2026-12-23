//! The moving pictures of a call, one still at a time.

use std::sync::Arc;

use gpui::{App, RenderImage, Window};

use crate::call::Frame;

/// The newest picture of one side, ready to be painted.
#[derive(Default)]
pub struct Picture {
    serial: u64,
    pub image: Option<Arc<RenderImage>>,
    /// Width over height.
    pub shape: f32,
}

impl Picture {
    /// Takes over a newer picture and frees the one before, which the graphics card would otherwise keep.
    /// True when there is something new to paint.
    pub fn take(&mut self, frame: Option<Frame>, window: &mut Window, cx: &mut App) -> bool {
        if frame.as_ref().is_some_and(|f| self.image.is_some() && f.serial == self.serial) {
            return false;
        }
        let old = self.image.take();
        if let Some(f) = &frame
            && f.width > 0
            && f.height > 0
        {
            self.serial = f.serial;
            self.shape = f.width as f32 / f.height as f32;
            self.image = crate::video::render_image(f.width, f.height, f.bgra.to_vec());
        }
        let changed = old.is_some() || self.image.is_some();
        if let Some(old) = old {
            cx.drop_image(old, Some(window));
        }
        changed
    }
}
