//! Borrow the bundled tables. Glyph metadata comes directly from the
//! face. Only a cache miss builds an outline, into a single bounded mask.
use super::{Error, MAX_BYTES};
use ab_glyph_rasterizer::{Point, Rasterizer, point};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

pub(super) struct Font(Face<'static>);
pub(super) struct Metrics {
    pub xmin: i32,
    pub ymin: i32,
    pub width: usize,
    pub height: usize,
    pub advance_width: f32,
}
impl Font {
    pub fn parse(b: &'static [u8]) -> Result<Self, Error> {
        Face::parse(b, 0).map(Self).map_err(|_| Error::Font)
    }
    pub fn lookup_glyph_index(&self, c: char) -> u16 {
        self.0.glyph_index(c).map_or(0, |v| v.0)
    }
    fn scale(&self, px: f32) -> f32 {
        px / f32::from(self.0.units_per_em())
    }
    pub fn line(&self, px: f32) -> (u32, u32) {
        let s = self.scale(px);
        let a = f32::from(self.0.ascender());
        let h = a - f32::from(self.0.descender()) + f32::from(self.0.line_gap());
        ((a * s).round() as u32, (h * s).ceil() as u32)
    }
    pub fn metrics(&self, c: char, px: f32) -> Metrics {
        self.metrics_indexed(self.lookup_glyph_index(c), px)
    }
    pub fn metrics_indexed(&self, i: u16, px: f32) -> Metrics {
        let id = GlyphId(i);
        let scale = self.scale(px);
        let advance_width = f32::from(self.0.glyph_hor_advance(id).unwrap_or(0)) * scale;
        let mut m = Metrics {
            xmin: 0,
            ymin: 0,
            width: 0,
            height: 0,
            advance_width,
        };
        if let Some(b) = self.0.glyph_bounding_box(id) {
            let coord = |n: i16| f32::from(n) * scale;
            m.xmin = coord(b.x_min).floor() as i32;
            m.ymin = coord(b.y_min).floor() as i32;
            m.width = (coord(b.x_max).ceil() as i32 - m.xmin).max(0) as usize;
            m.height = (coord(b.y_max).ceil() as i32 - m.ymin).max(0) as usize;
        }
        m
    }
    #[cfg(test)]
    pub fn horizontal_kern(&self, l: char, r: char, px: f32) -> Option<f32> {
        self.horizontal_kern_indexed(self.lookup_glyph_index(l), self.lookup_glyph_index(r), px)
    }
    pub fn horizontal_kern_indexed(&self, l: u16, r: u16, px: f32) -> Option<f32> {
        self.0
            .tables()
            .kern?
            .subtables
            .into_iter()
            .filter(|t| t.horizontal && !t.has_cross_stream && !t.variable)
            .find_map(|t| t.glyphs_kerning(GlyphId(l), GlyphId(r)))
            .map(|k| f32::from(k) * self.scale(px))
    }
    pub fn coverage(&self, index: u16, px: u8, w: usize, h: usize) -> Result<Vec<u8>, Error> {
        let n = w
            .checked_mul(h)
            .filter(|n| *n > 0 && *n <= MAX_BYTES)
            .ok_or(Error::Mask)?;
        let m = self.metrics_indexed(index, px.into());
        if (w, h) != (m.width, m.height) {
            return Err(Error::Mask);
        }
        let mut pen = Pen {
            raster: Rasterizer::new(w, h),
            scale: self.scale(px.into()),
            left: m.xmin as f32,
            top: (m.ymin + h as i32) as f32,
            start: point(0., 0.),
            at: point(0., 0.),
        };
        self.0
            .outline_glyph(GlyphId(index), &mut pen)
            .ok_or(Error::Mask)?;
        let mut mask = vec![0; n];
        pen.raster
            .for_each_pixel(|i, c| mask[i] = (c * 255.).round() as u8);
        Ok(mask)
    }
}
struct Pen {
    raster: Rasterizer,
    scale: f32,
    left: f32,
    top: f32,
    start: Point,
    at: Point,
}
impl Pen {
    fn pos(&self, x: f32, y: f32) -> Point {
        point(x * self.scale - self.left, self.top - y * self.scale)
    }
}
impl OutlineBuilder for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.pos(x, y);
        self.at = self.start;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.pos(x, y);
        self.raster.draw_line(self.at, p);
        self.at = p;
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let p = self.pos(x, y);
        self.raster.draw_quad(self.at, self.pos(x1, y1), p);
        self.at = p;
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let p = self.pos(x, y);
        self.raster
            .draw_cubic(self.at, self.pos(x1, y1), self.pos(x2, y2), p);
        self.at = p;
    }
    fn close(&mut self) {
        self.raster.draw_line(self.at, self.start);
        self.at = self.start;
    }
}
