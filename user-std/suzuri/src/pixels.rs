//! A foreground borrow has its own backing store. Neither a screen
//! connection nor a window frame is ever passed to the borrower.
use sumi_proto::screen::{
    self, ASPECT_4_3, ASPECT_SQUARE, Borrow, Borrowed, FORMAT_8, FORMAT_32, Present,
};
use sumi_proto::window::{MAX_HEIGHT, MAX_WIDTH};
use sumi_proto::{BAD_MESSAGE, NO_SPACE, Status, UNSUPPORTED};
const MAX_BYTES: usize = 2 << 20;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    width: u32,
    height: u32,
    aspect: bool,
    indexed: bool,
}
impl Geometry {
    pub fn plan(q: Borrow, window: (u32, u32)) -> Result<(Self, Borrowed), Status> {
        if !matches!(q.aspect, ASPECT_4_3 | ASPECT_SQUARE)
            || !matches!(q.format, FORMAT_32 | FORMAT_8)
            || (q.width == 0) != (q.height == 0)
        {
            return Err(BAD_MESSAGE);
        }
        let (width, height) = if q.width == 0 {
            window
        } else {
            (q.width, q.height)
        };
        if width == 0 || height == 0 || width > MAX_WIDTH || height > MAX_HEIGHT {
            return Err(UNSUPPORTED);
        }
        let g = Self {
            width,
            height,
            aspect: q.aspect == ASPECT_4_3,
            indexed: q.format == FORMAT_8,
        };
        if g.bytes() > MAX_BYTES {
            return Err(NO_SPACE);
        }
        let (scale_x, scale_y) =
            sumi_blit::borrow_scale(width, height, window.0, window.1, g.aspect);
        if scale_x == 0 || scale_y == 0 {
            return Err(UNSUPPORTED);
        }
        Ok((
            g,
            Borrowed {
                width,
                height,
                stride: width,
                scale_x,
                scale_y,
            },
        ))
    }
    pub fn bytes(self) -> usize {
        self.width as usize * self.height as usize * if self.indexed { 1 } else { 4 }
    }
    /// Once the surface shrinks below native size, fit it with nearest
    /// neighbour sampling. Return to whole pixels when there is room.
    fn fit(self, w: u32, h: u32) -> screen::Rect {
        let (sx, sy) = sumi_blit::borrow_scale(self.width, self.height, w, h, self.aspect);
        let (dw, dh) = if sx != 0 && sy != 0 {
            (self.width * sx, self.height * sy)
        } else {
            let (x, y) = if self.aspect {
                (4, 3)
            } else {
                (self.width, self.height)
            };
            if w * y < h * x {
                (w, (w * y / x).max(1))
            } else {
                ((h * x / y).max(1), h)
            }
        };
        screen::Rect {
            x: (w - dw) / 2,
            y: (h - dh) / 2,
            w: dw,
            h: dh,
        }
    }
}
/// Whether a borrower has done nothing for too long and loses the screen. One
/// that waits for its picture to be shown can do nothing: it is the terminal that
/// owes, for example while it has no memory for a bigger window.
pub fn stuck(active: bool, waiting: bool, now: u64, deadline: u64) -> bool {
    active && !waiting && now >= deadline
}
pub struct Image {
    geometry: Geometry,
    bytes: Vec<u8>,
    palette: [u32; 256],
    active: [u32; 256],
}
impl Image {
    pub fn new(geometry: Geometry) -> Result<Self, Status> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(geometry.bytes())
            .map_err(|_| NO_SPACE)?;
        bytes.resize(geometry.bytes(), 0);
        let palette = std::array::from_fn(|i| i as u32 * 0x010101);
        Ok(Self {
            geometry,
            bytes,
            palette,
            active: palette,
        })
    }
    pub fn palette(&mut self, colors: screen::SetPalette) {
        for (slot, rgb) in self.palette.iter_mut().zip(colors.rgb.as_chunks::<3>().0) {
            *slot = u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]])
        }
    }
    /// Validate every rectangle before the first copy. No shared writable
    /// mapping is ever read as a Rust slice.
    pub fn update(
        &mut self,
        p: &Present,
        mut read: impl FnMut(usize, &mut [u8]) -> Result<(), Status>,
    ) -> Result<(), Status> {
        let g = self.geometry;
        let bpp = if g.indexed { 1 } else { 4 };
        let stride = g.width as usize * bpp;
        let mut total = 0usize;
        if p.buffer >= 2 || p.rects.len() > screen::MAX_RECTS {
            return Err(BAD_MESSAGE);
        }
        for r in &p.rects {
            if r.w == 0
                || r.h == 0
                || r.x >= g.width
                || r.y >= g.height
                || r.w > g.width - r.x
                || r.h > g.height - r.y
            {
                return Err(BAD_MESSAGE);
            }
            total += r.w as usize * r.h as usize * bpp;
            if total > self.bytes.len() * 2 {
                return Err(BAD_MESSAGE);
            }
        }
        if p.rects.is_empty() {
            read(0, &mut self.bytes)?
        } else {
            for r in &p.rects {
                for y in r.y..r.y + r.h {
                    let at = y as usize * stride + r.x as usize * bpp;
                    read(at, &mut self.bytes[at..at + r.w as usize * bpp])?;
                }
            }
        }
        self.active = self.palette;
        Ok(())
    }
    pub fn draw(&self, dst: &mut [u32], (w, h): (u32, u32)) -> Result<(), Status> {
        if w == 0
            || h == 0
            || w > MAX_WIDTH
            || h > MAX_HEIGHT
            || dst.len() != w as usize * h as usize
        {
            return Err(BAD_MESSAGE);
        }
        let g = self.geometry;
        let r = g.fit(w, h);
        dst.fill(0);
        for dy in 0..r.h {
            let at = ((r.y + dy) * w + r.x) as usize;
            let row = (dy * g.height / r.h) * g.width;
            for dx in 0..r.w {
                let i = (row + dx * g.width / r.w) as usize;
                dst[at + dx as usize] = if g.indexed {
                    self.active[self.bytes[i] as usize]
                } else {
                    let j = 4 * i;
                    u32::from_le_bytes([self.bytes[j], self.bytes[j + 1], self.bytes[j + 2], 0])
                };
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn req(width: u32, height: u32) -> Borrow {
        Borrow {
            width,
            height,
            format: FORMAT_32,
            aspect: ASPECT_SQUARE,
        }
    }
    #[test]
    fn bounds_before_allocation() {
        for (w, h) in [(0, 2), (4, 0), (u32::MAX, 4), (1920, 1200), (4096, 4096)] {
            assert!(Geometry::plan(req(w, h), (1920, 1200)).is_err())
        }
        let (g, b) = Geometry::plan(req(0, 0), (720, 440)).unwrap();
        assert_eq!(g.bytes(), 720 * 440 * 4);
        assert_eq!((b.scale_x, b.scale_y), (1, 1))
    }
    #[test]
    fn resize_preserves_pixels_and_centres() {
        let (g, b) = Geometry::plan(req(320, 200), (720, 440)).unwrap();
        assert_eq!((b.scale_x, b.scale_y), (2, 2));
        assert_eq!(
            g.fit(720, 440),
            screen::Rect {
                x: 40,
                y: 20,
                w: 640,
                h: 400
            }
        );
        assert_eq!(
            g.fit(160, 160),
            screen::Rect {
                x: 0,
                y: 30,
                w: 160,
                h: 100
            }
        );
        let mut image = Image::new(g).unwrap();
        image
            .update(
                &Present {
                    buffer: 1,
                    rects: vec![],
                },
                |_, b| {
                    b.fill(0x66);
                    Ok(())
                },
            )
            .unwrap();
        let mut dst = vec![7; 160 * 160];
        image.draw(&mut dst, (160, 160)).unwrap();
        assert_eq!(dst[0], 0);
        assert_eq!(dst[160 * 30], 0x666666);
        assert_eq!(dst[160 * 130], 0);
    }
    #[test]
    fn stale_or_malformed_damage_never_reads() {
        let mut i = Image::new(Geometry::plan(req(4, 3), (100, 100)).unwrap().0).unwrap();
        let r = screen::Rect {
            x: 0,
            y: 0,
            w: 4,
            h: 3,
        };
        for bad in [
            screen::Rect { x: u32::MAX, ..r },
            screen::Rect { h: 0, ..r },
            screen::Rect { y: 2, ..r },
        ] {
            assert!(
                i.update(
                    &Present {
                        buffer: 1,
                        rects: vec![r, bad]
                    },
                    |_, _| panic!()
                )
                .is_err()
            )
        }
    }
    #[test]
    fn palette_and_partial_update_preserve_other_rectangles() {
        let q = Borrow {
            format: FORMAT_8,
            ..req(2, 2)
        };
        let mut image = Image::new(Geometry::plan(q, (2, 2)).unwrap().0).unwrap();
        let mut rgb = [0; screen::PALETTE_BYTES];
        rgb[3..6].copy_from_slice(&[0x12, 0x34, 0x56]);
        image.palette(screen::SetPalette { rgb });
        image
            .update(
                &Present {
                    buffer: 0,
                    rects: vec![screen::Rect {
                        x: 1,
                        y: 0,
                        w: 1,
                        h: 1,
                    }],
                },
                |at, b| {
                    assert_eq!(at, 1);
                    b.fill(1);
                    Ok(())
                },
            )
            .unwrap();
        let mut dst = [1; 4];
        image.draw(&mut dst, (2, 2)).unwrap();
        assert_eq!(dst, [0, 0x123456, 0, 0]);
    }
    #[test]
    fn a_borrower_loses_the_screen_only_for_its_own_silence() {
        assert!(!stuck(true, false, 9, 10));
        assert!(stuck(true, false, 10, 10));
        // Behind another window it is told to rest.
        assert!(!stuck(false, false, 10, 10));
        // Its picture lies here and the terminal cannot show it.
        assert!(!stuck(true, true, u64::MAX, 10));
    }
}
