//! Checked software drawing on ordinary slices. Coordinates are logical
//! unless a method specifies physical pixels. Rows use a pitch in pixels.
pub mod appearance;
#[cfg(test)]
mod tests;
pub mod text;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Opaque,
    Alpha,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Layout,
    Scale,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Color(u32);
impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(u32::from_be_bytes([a, r, g, b]))
    }
    pub const fn rgb(sumi_style::Rgb(r, g, b): sumi_style::Rgb) -> Self {
        Self::rgba(r, g, b, 255)
    }
    pub fn premultiplied(self) -> u32 {
        let [a, r, g, b] = self.0.to_be_bytes();
        let scale = |v: u8| ((v as u32 * a as u32 + 127) / 255) as u8;
        u32::from_be_bytes([a, scale(r), scale(g), scale(b)])
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}
impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
    fn physical(self, s: i64) -> Bounds {
        let (x, y) = (self.x as i64, self.y as i64);
        Bounds {
            x: x * s,
            y: y * s,
            r: (x + self.w as i64) * s,
            b: (y + self.h as i64) * s,
        }
    }
}
#[derive(Clone, Copy)]
struct Bounds {
    x: i64,
    y: i64,
    r: i64,
    b: i64,
}
impl Bounds {
    fn intersect(self, t: Self) -> Self {
        Self {
            x: self.x.max(t.x),
            y: self.y.max(t.y),
            r: self.r.min(t.r),
            b: self.b.min(t.b),
        }
    }
    fn empty(self) -> bool {
        self.r <= self.x || self.b <= self.y
    }
    fn union(self, t: Self) -> Self {
        Self {
            x: self.x.min(t.x),
            y: self.y.min(t.y),
            r: self.r.max(t.r),
            b: self.b.max(t.b),
        }
    }
}
fn validate(len: usize, w: u32, h: u32, stride: usize) -> Result<(), Error> {
    if w == 0
        || h == 0
        || stride < w as usize
        || (h as usize - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(w as usize))
            .is_none_or(|n| n > len)
    {
        return Err(Error::Layout);
    }
    Ok(())
}
#[derive(Clone, Copy)]
pub struct Image<'a> {
    pixels: &'a [u32],
    w: u32,
    h: u32,
    pitch: usize,
    format: Format,
}
impl<'a> Image<'a> {
    pub fn new(
        pixels: &'a [u32],
        w: u32,
        h: u32,
        pitch: usize,
        format: Format,
    ) -> Result<Self, Error> {
        validate(pixels.len(), w, h, pitch)?;
        Ok(Self {
            pixels,
            w,
            h,
            pitch,
            format,
        })
    }
}
pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    pitch: usize,
    s: i64,
    clip: Bounds,
    dirty: Option<Bounds>,
    format: Format,
}
fn over(src: u32, dst: u32) -> u32 {
    let a = src >> 24;
    if a == 255 {
        return src;
    }
    let c = |shift: u32| {
        ((src >> shift) & 255).min(a) + (((dst >> shift) & 255) * (255 - a) + 127) / 255
    };
    c(24) << 24 | c(16) << 16 | c(8) << 8 | c(0)
}
impl<'a> Canvas<'a> {
    pub fn new(
        pixels: &'a mut [u32],
        width: u32,
        height: u32,
        pitch: usize,
        scale: u8,
        format: Format,
    ) -> Result<Self, Error> {
        validate(pixels.len(), width, height, pitch)?;
        if !matches!(scale, 1 | 2) {
            return Err(Error::Scale);
        }
        Ok(Self {
            pixels,
            pitch,
            s: scale.into(),
            clip: Rect::new(0, 0, width, height).physical(1),
            dirty: None,
            format,
        })
    }
    pub fn scale(&self) -> u8 {
        self.s as u8
    }
    /// Physical damage for the current lease.
    pub fn damage(&self) -> Option<sumi_blit::Rect> {
        self.dirty.map(|d| sumi_blit::Rect {
            x: d.x as u32,
            y: d.y as u32,
            w: (d.r - d.x) as u32,
            h: (d.b - d.y) as u32,
        })
    }
    pub fn with_clip<T>(&mut self, rect: Rect, draw: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.clip;
        self.clip = saved.intersect(rect.physical(self.s));
        let v = draw(self);
        self.clip = saved;
        v
    }
    fn mark(&mut self, area: Bounds) -> Option<Bounds> {
        let r = self.clip.intersect(area);
        if r.empty() {
            return None;
        }
        self.dirty = Some(self.dirty.map_or(r, |d| d.union(r)));
        Some(r)
    }
    fn solid(&mut self, area: Bounds, p: u32) {
        let Some(r) = self.mark(area) else { return };
        for y in r.y..r.b {
            let i = y as usize * self.pitch;
            self.pixels[i + r.x as usize..i + r.r as usize].fill(p)
        }
    }
    fn paint(&mut self, area: Bounds, mut sample: impl FnMut(i64, i64) -> u32) {
        let Some(r) = self.mark(area) else { return };
        let opaque = if self.format == Format::Opaque {
            0xff000000
        } else {
            0
        };
        for y in r.y..r.b {
            let i = y as usize * self.pitch;
            for x in r.x..r.r {
                let d = &mut self.pixels[i + x as usize];
                *d = over(sample(x - area.x, y - area.y), *d | opaque)
            }
        }
    }
    pub fn clear(&mut self, color: Color) {
        let p = match self.format {
            Format::Alpha => color.premultiplied(),
            Format::Opaque => color.0 | 0xff000000,
        };
        self.solid(self.clip, p)
    }
    fn fill_bounds(&mut self, r: Bounds, color: Color) {
        match color.0 >> 24 {
            0 => (),
            255 => self.solid(r, color.0),
            _ => {
                let src = color.premultiplied();
                self.paint(r, |_, _| src)
            }
        }
    }
    pub fn fill(&mut self, rect: Rect, color: Color) {
        self.fill_bounds(rect.physical(self.s), color)
    }
    pub fn outline(&mut self, r: Rect, color: Color) {
        self.bevel(r, color, color)
    }
    pub fn bevel(&mut self, r: Rect, leading: Color, trailing: Color) {
        if r.w == 0 || r.h == 0 {
            return;
        }
        let a = r.physical(self.s);
        let s = self.s;
        self.fill_bounds(Bounds { b: a.y + s, ..a }, leading);
        if r.h == 1 {
            return;
        }
        self.fill_bounds(Bounds { y: a.b - s, ..a }, trailing);
        let mid = Bounds {
            y: a.y + s,
            b: a.b - s,
            ..a
        };
        self.fill_bounds(Bounds { r: a.x + s, ..mid }, leading);
        if r.w > 1 {
            self.fill_bounds(Bounds { x: a.r - s, ..mid }, trailing)
        }
    }
    /// Walk only visible major-axis positions. Widen the interpolation
    /// numerator so an extreme endpoint never overflows or changes phase.
    pub fn line(&mut self, from: (i32, i32), to: (i32, i32), color: Color) {
        if self.clip.empty() {
            return;
        }
        let ((x, y), (xx, yy)) = (
            (i64::from(from.0), i64::from(from.1)),
            (i64::from(to.0), i64::from(to.1)),
        );
        let steep = (yy - y).abs() > (xx - x).abs();
        let (mut a, mut b, mut c, mut d, lo, hi) = if steep {
            (y, x, yy, xx, self.clip.y, self.clip.b)
        } else {
            (x, y, xx, yy, self.clip.x, self.clip.r)
        };
        if a > c {
            std::mem::swap(&mut a, &mut c);
            std::mem::swap(&mut b, &mut d)
        }
        let s = self.s;
        let span = i128::from((c - a).max(1));
        for u in a.max(lo / s)..=c.min((hi - 1) / s) {
            let t = i128::from(u - a) * i128::from((d - b).abs());
            let v = b + (d - b).signum() * ((t + span / 2) / span) as i64;
            let (x, y) = if steep {
                (v * s, u * s)
            } else {
                (u * s, v * s)
            };
            self.fill_bounds(
                Bounds {
                    x,
                    y,
                    r: x + s,
                    b: y + s,
                },
                color,
            )
        }
    }
    pub fn image(&mut self, rect: Rect, img: Image<'_>) {
        let dst = rect.physical(self.s);
        let coord = |i: i64, n: u32, extent: i64| (i as u128 * n as u128 / extent as u128) as usize;
        self.paint(dst, |x, y| {
            let p = img.pixels
                [coord(y, img.h, dst.b - dst.y) * img.pitch + coord(x, img.w, dst.r - dst.x)];
            if img.format == Format::Opaque {
                p | 0xff000000
            } else {
                p
            }
        })
    }
    /// Coverage masks are already rasterized at output resolution. Both
    /// the origin and dimensions here are physical pixels.
    pub fn mask(
        &mut self,
        origin: (i32, i32),
        width: u32,
        height: u32,
        pitch: usize,
        coverage: &[u8],
        color: Color,
    ) -> Result<(), Error> {
        validate(coverage.len(), width, height, pitch)?;
        let area = Rect::new(origin.0, origin.1, width, height).physical(1);
        let [a, r, g, b] = color.0.to_be_bytes();
        self.paint(area, |x, y| {
            let m = coverage[y as usize * pitch + x as usize];
            Color::rgba(r, g, b, ((m as u32 * a as u32 + 127) / 255) as u8).premultiplied()
        });
        Ok(())
    }
}
