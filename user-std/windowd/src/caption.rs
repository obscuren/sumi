//! Rasterize once on title or size change, never while scanning a row.
//! A single coverage plane supports both focused and inactive colours.
use sumi_gfx::{
    Canvas, Color, Format,
    text::{self, Face, Text},
};
const HEIGHT: u32 = 24;
const MAX_WIDTH: u32 = 1920;
pub(crate) struct Caption {
    width: u32,
    mask: Vec<u8>,
}
impl Caption {
    pub fn new(s: &str, size: u8) -> Self {
        Self::raster(s, size, Face::Title).unwrap_or_else(|| Self::fallback(s))
    }
    pub(crate) fn label(s: &str) -> Self {
        Self::raster(s, 13, Face::Ui).unwrap_or_else(|| Self::fallback(s))
    }
    pub(crate) fn width(&self) -> u32 {
        self.width
    }
    fn raster(s: &str, size: u8, face: Face) -> Option<Self> {
        let l = text::layout_primary(s, face, size, 1).ok()?;
        let width = l.width().saturating_add(2).min(MAX_WIDTH);
        let mut pixels = vec![0; (width * HEIGHT) as usize];
        let mut c =
            Canvas::new(&mut pixels, width, HEIGHT, width as usize, 1, Format::Alpha).ok()?;
        let origin = (1, (HEIGHT as i32 - l.height() as i32) / 2);
        Text::default()
            .draw(&mut c, origin, &l, Color::rgba(255, 255, 255, 255))
            .ok()?;
        Some(Self {
            width,
            mask: pixels.into_iter().map(|p| (p >> 24) as u8).collect(),
        })
    }
    fn fallback(s: &str) -> Self {
        use sumi_font::{CELL_H, CELL_W, glyph};
        let width = (s.len().saturating_mul(CELL_W)).min(MAX_WIDTH as usize);
        let mut mask = vec![0; width * HEIGHT as usize];
        let top = (HEIGHT as usize).saturating_sub(CELL_H) / 2;
        for (i, c) in s.chars().take(width / CELL_W).enumerate() {
            let g = glyph(c);
            for y in 0..CELL_H.min(HEIGHT as usize) {
                let x = (top + y) * width + i * CELL_W;
                mask[x..x + CELL_W].copy_from_slice(&g[y * CELL_W..(y + 1) * CELL_W]);
            }
        }
        Self {
            width: width as u32,
            mask,
        }
    }
    pub fn coverage(&self, x: u32, v: u32) -> Option<u32> {
        if x >= self.width || !(4..4 + HEIGHT).contains(&v) {
            return None;
        }
        Some(self.mask[((v - 4) * self.width + x) as usize] as u32)
    }
}
