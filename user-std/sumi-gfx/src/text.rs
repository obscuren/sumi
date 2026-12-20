//! One-line UI layout. Distances in a completed line are physical pixels.
//! Keep UTF-8 offsets and never truncate inside a grapheme. The current
//! fonts cover simple runs. This is not a complex-script shaping engine.
use super::{Canvas, Color, Rect};
mod cjk;
mod font;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Source {
    Primary(Face),
    Arabic,
    Cjk { width: u8 },
}

// Only layout() references the fallback tables. Carry their address through
// draw() so primary-only processes can omit both tables at link time.
struct Fallback {
    arabic: &'static [u8],
    cjk: &'static cjk::Rows,
}

type Resources = Option<&'static Fallback>;

impl Source {
    fn font(self, resources: Resources) -> Result<&'static Font, Error> {
        static ARABIC: OnceLock<Result<Font, Error>> = OnceLock::new();
        match self {
            Self::Primary(face) => face.font(),
            Self::Arabic => {
                let bytes = resources.ok_or(Error::Font)?.arabic;
                ARABIC
                    .get_or_init(|| Font::parse(bytes))
                    .as_ref()
                    .map_err(|e| *e)
            }
            Self::Cjk { .. } => Err(Error::Font),
        }
    }
}
use font::Font;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::OnceLock,
};
use unicode_segmentation::UnicodeSegmentation;
#[cfg(test)]
mod tests;

pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_GLYPHS: usize = 512;
pub const MAX_LINE: usize = 8192;

#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum Face {
    Ui,
    Title,
    Mono,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Font,
    Size,
    TooLong,
    Control,
    Scale,
    Mask,
}
impl Face {
    fn font(self) -> Result<&'static Font, Error> {
        static FONTS: [OnceLock<Result<Font, Error>>; 3] = [const { OnceLock::new() }; 3];
        FONTS[self as usize]
            .get_or_init(|| {
                let bytes: &'static [u8] = match self {
                    Self::Ui => include_bytes!("../../../assets/fonts/IBMPlexSans-Regular.ttf"),
                    Self::Title => include_bytes!("../../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
                    Self::Mono => include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf"),
                };
                Font::parse(bytes)
            })
            .as_ref()
            .map_err(|e| *e)
    }
    fn resolve(
        self,
        c: char,
        resources: Resources,
        width: u8,
    ) -> Result<Option<(Source, u16)>, Error> {
        let fallback = match self {
            Self::Mono | Self::Title => Self::Ui,
            Self::Ui => Self::Mono,
        };
        for face in [self, fallback] {
            if face != self && resources.is_none() {
                break;
            }
            let i = face.font()?.lookup_glyph_index(c);
            if i != 0 {
                return Ok(Some((Source::Primary(face), i)));
            }
        }
        if resources.is_some() {
            if let Some(i) = cjk::index(c) {
                return Ok(Some((Source::Cjk { width }, i)));
            }
            if matches!(c as u32, 0x600..=0x6ff | 0x750..=0x77f | 0x870..=0x8ff | 0xfb50..=0xfdff | 0xfe70..=0xfeff)
            {
                let i = Source::Arabic.font(resources)?.lookup_glyph_index(c);
                if i != 0 {
                    return Ok(Some((Source::Arabic, i)));
                }
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Key {
    face: Source,
    px: u8,
    index: u16,
}
struct Glyph {
    key: Key,
    x: i32,
    y: i32,
    w: usize,
    h: usize,
}
pub struct Line {
    resources: Resources,
    scale: u8,
    baseline: u32,
    height: u32,
    ink: Option<Rect>,
    missing: usize,
    glyphs: Vec<Glyph>,
    ends: Vec<(usize, u32)>,
}
impl Line {
    pub fn width(&self) -> u32 {
        self.ends.last().map_or(0, |p| p.1)
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn baseline(&self) -> u32 {
        self.baseline
    }
    pub fn ink(&self) -> Option<Rect> {
        self.ink
    }
    pub fn missing(&self) -> usize {
        self.missing
    }
    /// UTF-8 byte length of the longest complete prefix that fits.
    pub fn prefix(&self, width: u32) -> usize {
        self.ends
            .iter()
            .rev()
            .find(|e| e.1 <= width)
            .map_or(0, |e| e.0)
    }
}
pub fn layout(text: &str, face: Face, size: u8, scale: u8) -> Result<Line, Error> {
    static FALLBACK: Fallback = Fallback {
        arabic: include_bytes!("../../../assets/fonts/IBMPlexSansArabic-Regular.ttf"),
        cjk: include_bytes!("../../../assets/fonts/cjk.bin"),
    };
    layout_run(text, face, size, scale, Some(&FALLBACK))
}
/// Use only the selected face in memory-constrained services. A client
/// title cannot force the compositor to parse another font.
pub fn layout_primary(text: &str, face: Face, size: u8, scale: u8) -> Result<Line, Error> {
    layout_run(text, face, size, scale, None)
}
// Match the two Latin dead keys supplied by the initial keyboard layout.
// Preserve the original cluster's byte offset and length for caret movement.
fn accent(cluster: &str) -> Option<char> {
    let mut chars = cluster.chars();
    let base = chars.next()?;
    let forms = match chars.next()? {
        '\u{300}' => "àèìòùÀÈÌÒÙ",
        '\u{301}' => "áéíóúÁÉÍÓÚ",
        _ => return None,
    };
    if chars.next().is_some() {
        return None;
    }
    forms.chars().nth("aeiouAEIOU".find(base)?)
}
fn layout_run(
    text: &str,
    face: Face,
    size: u8,
    scale: u8,
    resources: Resources,
) -> Result<Line, Error> {
    if text.len() > MAX_LINE {
        return Err(Error::TooLong);
    }
    if !(8..=40).contains(&size) {
        return Err(Error::Size);
    }
    if !(1..=2).contains(&scale) {
        return Err(Error::Scale);
    }
    if text.chars().any(char::is_control) {
        return Err(Error::Control);
    }
    let px = size * scale;
    let size = f32::from(px);
    let primary = face.font()?;
    let (baseline, height) = primary.line(size);
    let mut line = Line {
        resources,
        scale,
        baseline,
        height,
        ink: None,
        missing: 0,
        glyphs: Vec::new(),
        ends: Vec::new(),
    };
    let mut pen = 0.0f32;
    let mut previous = None;
    let mut bounds: Option<super::Bounds> = None;
    let cell = primary.metrics('M', size).advance_width.round().max(1.0);
    let width = if face == Face::Mono { cell as u8 } else { px };
    for (offset, cluster) in text.grapheme_indices(true) {
        let mut run = Vec::new();
        let mut bytes = [0; 4];
        let display = accent(cluster)
            .map(|c| &*c.encode_utf8(&mut bytes))
            .unwrap_or(cluster);
        for c in display.chars() {
            if let Some(pair) = face.resolve(c, resources, width)? {
                run.push(pair)
            } else {
                // Draw a single visible replacement per unsupported cluster.
                run.clear();
                run.push(
                    face.resolve('\u{fffd}', resources, width)?
                        .unwrap_or((Source::Primary(face), 0)),
                );
                line.missing += 1;
                break;
            }
        }
        let start = pen;
        for (f, index) in run {
            let (m, px) = if let Source::Cjk { width } = f {
                previous = None;
                (
                    font::Metrics {
                        xmin: 0,
                        ymin: -i32::from(px / 8),
                        width: usize::from(width),
                        height: usize::from(px),
                        advance_width: f32::from(width),
                    },
                    px,
                )
            } else {
                let font = f.font(resources)?;
                if face != Face::Mono
                    && let Some((prev, i)) = previous
                    && prev == f
                {
                    pen += font.horizontal_kern_indexed(i, index, size).unwrap_or(0.0);
                }
                previous = Some((f, index));
                let mut m = font.metrics_indexed(index, size);
                let mut px = px;
                if f == Source::Arabic && face == Face::Mono {
                    // Outward rounding of bearings may add an extra pixel.
                    while m.width > cell as usize && px > 1 {
                        px = (f32::from(px) * cell / m.width as f32).floor().max(1.0) as u8;
                        m = font.metrics_indexed(index, f32::from(px));
                    }
                    m.xmin = (cell as i32 - m.width as i32) / 2;
                }
                (m, px)
            };
            if m.width != 0 && m.height != 0 {
                let x = pen.round() as i32 + m.xmin;
                let y = baseline as i32 - m.ymin - m.height as i32;
                let a = Rect::new(x, y, m.width as u32, m.height as u32).physical(1);
                bounds = Some(bounds.map_or(a, |old| old.union(a)));
                line.glyphs.push(Glyph {
                    key: Key { face: f, px, index },
                    x,
                    y,
                    w: m.width,
                    h: m.height,
                });
            }
            if face != Face::Mono {
                pen += m.advance_width
            }
        }
        if face == Face::Mono {
            pen = start + cell
        }
        line.ends.push((offset + cluster.len(), pen.ceil() as u32))
    }
    line.ink = bounds.map(|b| {
        Rect::new(
            b.x as i32,
            b.y as i32,
            (b.r - b.x) as u32,
            (b.b - b.y) as u32,
        )
    });
    Ok(line)
}
/// FIFO mask cache. A line holds neither cached data nor raster pointers.
#[derive(Default)]
pub struct Text {
    masks: BTreeMap<Key, Vec<u8>>,
    order: VecDeque<Key>,
    bytes: usize,
}
impl Text {
    pub fn usage(&self) -> (usize, usize) {
        (self.masks.len(), self.bytes)
    }
    fn coverage(&mut self, g: &Glyph, resources: Resources) -> Result<&[u8], Error> {
        let k = g.key;
        if !self.masks.contains_key(&k) {
            let n =
                g.w.checked_mul(g.h)
                    .filter(|n| *n <= MAX_BYTES)
                    .ok_or(Error::Mask)?;
            while self.bytes + n > MAX_BYTES || self.masks.len() >= MAX_GLYPHS {
                let old = self.order.pop_front().ok_or(Error::Mask)?;
                self.bytes -= self.masks.remove(&old).ok_or(Error::Mask)?.len();
            }
            let mask = match k.face {
                Source::Cjk { .. } => {
                    cjk::coverage(resources.ok_or(Error::Font)?.cjk, k.index, g.w, g.h)
                }
                _ => k.face.font(resources)?.coverage(k.index, k.px, g.w, g.h)?,
            };
            if mask.len() != n {
                return Err(Error::Mask);
            }
            self.bytes += n;
            self.order.push_back(k);
            self.masks.insert(k, mask);
        }
        Ok(&self.masks[&k])
    }
    /// The origin is the logical top left of the line box, before bearings.
    pub fn draw(
        &mut self,
        c: &mut Canvas<'_>,
        at: (i32, i32),
        line: &Line,
        tint: Color,
    ) -> Result<(), Error> {
        if line.scale != c.scale() {
            return Err(Error::Scale);
        }
        for g in &line.glyphs {
            let x = i64::from(at.0) * c.s + i64::from(g.x);
            let y = i64::from(at.1) * c.s + i64::from(g.y);
            if x >= c.clip.r
                || y >= c.clip.b
                || x + g.w as i64 <= c.clip.x
                || y + g.h as i64 <= c.clip.y
            {
                continue;
            }
            let origin = (
                i32::try_from(x).map_err(|_| Error::Mask)?,
                i32::try_from(y).map_err(|_| Error::Mask)?,
            );
            c.mask(
                origin,
                g.w as u32,
                g.h as u32,
                g.w,
                self.coverage(g, line.resources)?,
                tint,
            )
            .map_err(|_| Error::Mask)?;
        }
        Ok(())
    }
}
