//! Image decoding (favicons, icons, backgrounds) into premultiplied RGBA8, ready for
//! `lg_texture_write` with format RGBA8.

use crate::slab::Slab;

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Default)]
pub struct Images {
    pub images: Slab<Image>,
}

impl Images {
    pub fn decode(&mut self, bytes: &[u8]) -> Result<u32, String> {
        let decoded = image::load_from_memory(bytes).map_err(|e| format!("cannot decode image: {e}"))?;
        let rgba = decoded.to_rgba8();
        let (width, height) = rgba.dimensions();
        let mut pixels = rgba.into_raw();
        premultiply(&mut pixels);
        Ok(self.images.insert(Image { width, height, pixels }))
    }

    pub fn load(&mut self, path: &str) -> Result<u32, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read image {path}: {e}"))?;
        self.decode(&bytes)
    }
}

fn premultiply(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u16;
        for c in &mut px[..3] {
            *c = ((*c as u16 * a + 127) / 255) as u8;
        }
    }
}
