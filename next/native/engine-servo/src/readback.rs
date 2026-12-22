//! Getting a view's rendered frame from the GPU to the UI, cheaply.
//!
//! Servo renders a view into an off-screen GL framebuffer; the UI shows it as a
//! texture of its own (wgpu), so the pixels travel through memory. These keep
//! that from stalling the UI thread (which also handles input):
//!
//! - rendering and reading are separate steps. `lw_view_paint` only renders and
//!   flushes, so the GPU starts at once; the pixels are read on the first
//!   `lw_view_pixels` after it, when the UI is about to draw, by which time the GPU
//!   has usually finished and the read does not wait for it,
//! - presenting (swapping the surface's buffers) waits for the read, so frames that
//!   arrive between two reads simply overwrite the unread one,
//! - the frame is read into one buffer kept per view (no allocation per frame) and
//!   flipped in place (GL's rows run bottom-up).
//!
//! Servo's own `read_to_image` allocates a new image every frame and always waits.

use std::cell::{Cell, RefCell};

use glow::HasContext;
use lumi_engine_common::Pixels;
use servo::{RenderingContext, SoftwareRenderingContext};

#[derive(Default)]
pub struct Frame {
    pixels: RefCell<Vec<u8>>,
    width: Cell<u32>,
    height: Cell<u32>,
    /// Rendered (paint) but not read back yet.
    stale: Cell<bool>,
}

impl Frame {
    /// The view was just rendered: the next `pixels` reads it.
    pub fn painted(&self) {
        self.stale.set(true);
    }

    /// The last rendered frame (read back now if it is new). Valid until the next read.
    pub fn pixels(&self, context: &SoftwareRenderingContext) -> Pixels {
        if self.stale.replace(false) {
            self.read(context);
        }
        let pixels = self.pixels.borrow();
        if pixels.is_empty() {
            return Pixels::default();
        }
        let width = self.width.get();
        Pixels { address: pixels.as_ptr() as usize, width, height: self.height.get(), stride: width * 4 }
    }

    fn read(&self, context: &SoftwareRenderingContext) {
        let size = context.size();
        let (width, height) = (size.width, size.height);
        let stride = width as usize * 4;
        let mut pixels = self.pixels.borrow_mut();
        pixels.resize(stride * height as usize, 0);
        if context.make_current().is_err() {
            return;
        }
        // Binds the view's framebuffer (the surface Servo rendered into).
        context.prepare_for_rendering();
        let gl = context.glow_gl_api();
        // SAFETY: the context is current on this thread and the buffer holds exactly
        // width × height RGBA8 pixels with 4-byte row alignment.
        unsafe {
            // Servo does this too: some GL drivers misbehave with a vertex array bound.
            gl.bind_vertex_array(None);
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            gl.read_pixels(
                0,
                0,
                width as i32,
                height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(pixels.as_mut_slice())),
            );
        }
        flip_rows(&mut pixels, stride);
        // Only now: presenting swaps to the other buffer of the surface's swap chain.
        context.present();
        self.width.set(width);
        self.height.set(height);
    }
}

/// Starts the GPU on a frame just rendered without waiting for it.
pub fn flush(context: &SoftwareRenderingContext) {
    let gl = context.glow_gl_api();
    // SAFETY: a plain GL call on the context Servo just rendered with (current).
    unsafe { gl.flush() };
}

/// Turns bottom-up rows into top-down ones, in place.
fn flip_rows(pixels: &mut [u8], stride: usize) {
    if stride == 0 {
        return;
    }
    let rows = pixels.len() / stride;
    for row in 0..rows / 2 {
        let (top, bottom) = pixels.split_at_mut((rows - 1 - row) * stride);
        top[row * stride..(row + 1) * stride].swap_with_slice(&mut bottom[..stride]);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rows_are_flipped() {
        let mut p = vec![1, 1, 2, 2, 3, 3];
        super::flip_rows(&mut p, 2);
        assert_eq!(p, vec![3, 3, 2, 2, 1, 1]);
    }
}
