//! Fonts: loading, metrics and rasterising single glyphs.
//!
//! Layout, shaping decisions and the glyph atlas live in xore (`gfx::text`); this
//! module only turns "font + character + size" into a coverage bitmap.

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};

use crate::slab::Slab;

#[derive(Default)]
pub struct Fonts {
    pub fonts: Slab<FontVec>,
    /// Result of the last `lg_glyph_raster` call, read through the `lg_glyph_*` getters.
    pub glyph: Glyph,
}

#[derive(Default)]
pub struct Glyph {
    pub width: u32,
    pub height: u32,
    /// Offset of the bitmap's top-left corner from the pen position on the baseline.
    pub left: f32,
    pub top: f32,
    pub advance: f32,
    /// `width * height` coverage bytes, row by row.
    pub coverage: Vec<u8>,
}

impl Fonts {
    pub fn load(&mut self, path: &str) -> Result<u32, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read font {path}: {e}"))?;
        let font = FontVec::try_from_vec(bytes).map_err(|e| format!("invalid font {path}: {e}"))?;
        Ok(self.fonts.insert(font))
    }

    pub fn has_glyph(&self, font: u32, codepoint: u32) -> bool {
        let (Some(font), Some(c)) = (self.fonts.get(font), char::from_u32(codepoint)) else { return false };
        font.glyph_id(c).0 != 0
    }

    pub fn ascent(&self, font: u32, size: f32) -> f32 {
        self.fonts.get(font).map_or(0.0, |f| f.as_scaled(PxScale::from(size)).ascent())
    }

    /// Negative: distance below the baseline.
    pub fn descent(&self, font: u32, size: f32) -> f32 {
        self.fonts.get(font).map_or(0.0, |f| f.as_scaled(PxScale::from(size)).descent())
    }

    pub fn line_gap(&self, font: u32, size: f32) -> f32 {
        self.fonts.get(font).map_or(0.0, |f| f.as_scaled(PxScale::from(size)).line_gap())
    }

    pub fn advance(&self, font: u32, codepoint: u32, size: f32) -> f32 {
        let (Some(font), Some(c)) = (self.fonts.get(font), char::from_u32(codepoint)) else { return 0.0 };
        font.as_scaled(PxScale::from(size)).h_advance(font.glyph_id(c))
    }

    pub fn kern(&self, font: u32, a: u32, b: u32, size: f32) -> f32 {
        let (Some(font), Some(a), Some(b)) = (self.fonts.get(font), char::from_u32(a), char::from_u32(b)) else {
            return 0.0;
        };
        font.as_scaled(PxScale::from(size)).kern(font.glyph_id(a), font.glyph_id(b))
    }

    /// Rasterises into `self.glyph`. Returns false for unknown fonts. Characters
    /// without an outline (space) succeed with an empty bitmap.
    pub fn raster(&mut self, font: u32, codepoint: u32, size: f32) -> bool {
        let (Some(font), Some(c)) = (self.fonts.get(font), char::from_u32(codepoint)) else { return false };
        let scale = PxScale::from(size);
        let id = font.glyph_id(c);
        let glyph = &mut self.glyph;
        glyph.advance = font.as_scaled(scale).h_advance(id);
        glyph.coverage.clear();

        match font.outline_glyph(id.with_scale_and_position(scale, ab_glyph::point(0.0, 0.0))) {
            None => {
                glyph.width = 0;
                glyph.height = 0;
                glyph.left = 0.0;
                glyph.top = 0.0;
            }
            Some(outline) => {
                let bounds = outline.px_bounds();
                glyph.width = bounds.width() as u32;
                glyph.height = bounds.height() as u32;
                glyph.left = bounds.min.x;
                glyph.top = bounds.min.y;
                glyph.coverage.resize((glyph.width * glyph.height) as usize, 0);
                let (width, height) = (glyph.width, glyph.height);
                let coverage = &mut glyph.coverage;
                outline.draw(|x, y, c| {
                    if x < width && y < height {
                        coverage[(y * width + x) as usize] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                });
            }
        }
        true
    }
}

/// Finds a font file for a family name ("sans-serif", "Inter", "monospace"…) using
/// fontconfig's `fc-match`, so the user's system font settings are respected.
pub fn find(family: &str, weight: u32, italic: bool) -> Option<String> {
    // fontconfig weights: 80 = regular, 200 = bold (CSS 400 / 700).
    let fc_weight = match weight {
        0..=150 => 0,
        151..=250 => 40,
        251..=350 => 50,
        351..=450 => 80,
        451..=550 => 100,
        551..=650 => 180,
        651..=750 => 200,
        751..=850 => 205,
        _ => 210,
    };
    let slant = if italic { 100 } else { 0 };
    let pattern = format!("{family}:weight={fc_weight}:slant={slant}");
    let output = std::process::Command::new("fc-match").args(["-f", "%{file}", &pattern]).output().ok()?;
    let path = String::from_utf8(output.stdout).ok()?;
    (!path.is_empty()).then_some(path)
}
