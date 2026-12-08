//! `dispd`'s copies, over plain pixel slices (host-tested): a screen's damaged rectangles to
//! the framebuffer (spec §6.4: only what changed is copied), the test check that the
//! framebuffer shows a screen's object (`test_log_frames`, ruling H6), and the copy-cost
//! measurement every start logs (ruling H23; plan 7a Task 1's targets: a whole frame within
//! 30 ms, a ×6 borrowed frame within 20 ms), and a borrowed buffer's presented rectangles,
//! scaled into place ([`present_rect`], with the palette of an 8-bit picture).

use sumi_blit::{
    Format, Rect as Area, borrow_scale, copy_rect, crc32, scale_blit, scale_blit_indexed,
};
use sumi_proto::screen::{PALETTE_BYTES, Rect};

use crate::state::Geometry;

/// Rows of 32-bit pixels: `pixels`, a row every `stride` of them.
pub struct Image<'a> {
    pub pixels: &'a [u32],
    pub stride: usize,
}

/// Copies `rects` (each inside the screen, as [`crate::state::State`] keeps them) of `screen`
/// to the same place in `fb` (rows of `fb_stride` pixels).
pub fn copy_rects(fb: &mut [u32], fb_stride: usize, screen: &Image<'_>, rects: &[Rect]) {
    for r in rects {
        let area = Area {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        };
        copy_rect(fb, fb_stride, screen.pixels, screen.stride, area, r.x, r.y);
    }
}

/// Whether the `w` × `h` area at the top left of `fb` (rows of `fb_stride`) holds the same
/// pixels as `screen`'s, by their CRC-32 (the check the test log reports).
pub fn matches(fb: &[u32], fb_stride: usize, screen: &Image<'_>, w: u32, h: u32) -> bool {
    let whole = Area { x: 0, y: 0, w, h };
    crc32(fb, fb_stride, whole) == crc32(screen.pixels, screen.stride, whole)
}

/// Rows of a borrowed buffer as `dispd` read them (a copy, never the program's mapping, which
/// it may write meanwhile): from the first row of a rectangle, `stride` pixels a row.
#[derive(Clone, Copy)]
pub enum Rows<'a> {
    /// 32-bit pixels, in the framebuffer's format.
    Direct(&'a [u32]),
    /// 8-bit palette indices, and the palette.
    Indexed(&'a [u8], &'a [u32; 256]),
}

impl Rows<'_> {
    fn len(&self) -> usize {
        match self {
            Rows::Direct(p) => p.len(),
            Rows::Indexed(p, _) => p.len(),
        }
    }
}

/// Draws the rectangle `r` of a borrowed picture placed as `g` on the framebuffer `fb` (rows of
/// `fb_stride` pixels, `fb_height` of them), from `rows` (its rows from `r.y` on, `stride` a
/// row): each pixel becomes a `scale_x` × `scale_y` block. False, drawing nothing, if `rows`
/// is too short or the block would leave the framebuffer.
pub fn present_rect(
    fb: &mut [u32],
    fb_stride: usize,
    fb_height: usize,
    rows: Rows<'_>,
    stride: usize,
    r: Rect,
    g: &Geometry,
) -> bool {
    let (w, h) = (r.w as usize, r.h as usize);
    if w == 0 || h == 0 {
        return true;
    }
    let need = (h - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(r.x as usize))
        .and_then(|n| n.checked_add(w));
    if need.is_none_or(|n| n > rows.len()) {
        return false;
    }
    let (sx, sy) = (u64::from(g.scale_x), u64::from(g.scale_y));
    let left = u64::from(g.x) + u64::from(r.x) * sx;
    let top = u64::from(g.y) + u64::from(r.y) * sy;
    let right = left + r.w as u64 * sx;
    let bottom = top + r.h as u64 * sy;
    if right > fb_stride as u64
        || bottom > fb_height as u64
        || (fb_stride as u64).saturating_mul(fb_height as u64) > fb.len() as u64
    {
        return false;
    }
    // Every block now lies in `fb`, so the blits below cannot panic.
    for j in 0..h {
        let at = j * stride + r.x as usize;
        let y = (top + j as u64 * sy) as u32;
        match rows {
            Rows::Direct(p) => scale_blit(
                fb,
                fb_stride,
                &p[at..at + w],
                r.w,
                1,
                g.scale_x,
                g.scale_y,
                left as u32,
                y,
            ),
            Rows::Indexed(p, palette) => scale_blit_indexed(
                fb,
                fb_stride,
                &p[at..at + w],
                palette,
                r.w,
                1,
                g.scale_x,
                g.scale_y,
                left as u32,
                y,
            ),
        }
    }
    true
}

/// The palette of `SET_PALETTE`'s `rgb` (256 red, green, blue triples) in `format`.
pub fn palette(format: Format, rgb: &[u8; PALETTE_BYTES]) -> [u32; 256] {
    let mut out = [0u32; 256];
    for (p, &[r, g, b]) in out.iter_mut().zip(rgb.as_chunks::<3>().0) {
        *p = format.pixel(r, g, b);
    }
    out
}

/// The palette an 8-bit borrow starts with: a grey ramp (index `i` is `(i, i, i)`).
pub fn default_palette(format: Format) -> [u32; 256] {
    let mut out = [0u32; 256];
    for (i, p) in out.iter_mut().enumerate() {
        *p = format.pixel(i as u8, i as u8, i as u8);
    }
    out
}

/// What [`measure`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    /// The median of five whole-screen copies.
    pub frame_ns: u64,
    /// The scale of a 320×200 picture borrowing the whole framebuffer (square pixels): 6 at
    /// 1920×1200, 4 at 1280×800.
    pub scale: u32,
    /// The median of five draws of that picture at that scale.
    pub scaled_ns: u64,
}

/// Nanoseconds as milliseconds with one decimal, rounded.
fn ms(ns: u64) -> String {
    let tenths = ns.saturating_add(50_000) / 100_000;
    format!("{}.{}", tenths / 10, tenths % 10)
}

impl Cost {
    /// The log line: `copy: frame 3.1 ms, x6 2.9 ms`.
    pub fn line(&self) -> String {
        format!(
            "copy: frame {} ms, x{} {} ms",
            ms(self.frame_ns),
            self.scale,
            ms(self.scaled_ns)
        )
    }
}

/// The picture a borrowing program might show: 320×200, no pixel black.
const PICTURE: (u32, u32) = (320, 200);

/// The median of five timings of `run`, by `now`.
fn median_of_five(now: &mut dyn FnMut() -> u64, mut run: impl FnMut()) -> u64 {
    let mut times = [0u64; 5];
    for t in &mut times {
        let start = now();
        run();
        *t = now().saturating_sub(start);
    }
    times.sort_unstable();
    times[2]
}

/// Measures the copies on the `fb_w` × `fb_h` framebuffer `fb` (rows of `fb_stride`): five
/// copies of the `fb_w` × `area_h` screen area from `source` (rows of `fb_w`), and five draws
/// of a 320×200 picture scaled to fill the framebuffer as a borrowed screen would, centred.
/// `now` is the monotonic clock in nanoseconds. It draws over the whole framebuffer.
pub fn measure(
    fb: &mut [u32],
    fb_stride: usize,
    fb_w: u32,
    fb_h: u32,
    area_h: u32,
    source: &[u32],
    now: &mut dyn FnMut() -> u64,
) -> Cost {
    let area = Area {
        x: 0,
        y: 0,
        w: fb_w,
        h: area_h,
    };
    let frame_ns = median_of_five(now, || {
        copy_rect(fb, fb_stride, source, fb_w as usize, area, 0, 0)
    });
    let (pw, ph) = PICTURE;
    let picture: Vec<u32> = (0..pw * ph)
        .map(|i| 0x0080_8080 | ((i % pw) ^ (i / pw)))
        .collect();
    let (sx, sy) = borrow_scale(pw, ph, fb_w, fb_h, false);
    let scaled_ns = if sx == 0 {
        0
    } else {
        let (x, y) = ((fb_w - pw * sx) / 2, (fb_h - ph * sy) / 2);
        median_of_five(now, || {
            scale_blit(fb, fb_stride, &picture, pw, ph, sx, sy, x, y)
        })
    };
    Cost {
        frame_ns,
        scale: sx,
        scaled_ns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(width: u32, height: u32, scale: (u32, u32), at: (u32, u32)) -> Geometry {
        Geometry {
            width,
            height,
            scale_x: scale.0,
            scale_y: scale.1,
            x: at.0,
            y: at.1,
        }
    }

    /// A rectangle of a borrowed 4×3 buffer, read as its rows, lands scaled ×2 by ×3 at the
    /// picture's place, and nothing else is drawn.
    #[test]
    fn present_rect_scales_into_place() {
        let g = geometry(4, 3, (2, 3), (1, 2));
        let (fw, fh) = (12usize, 12usize);
        let buffer: Vec<u32> = (100..112).collect();
        let r = Rect {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        };
        // Rows 1 and 2 of the buffer, as `dispd` reads them.
        let rows = &buffer[4..12];
        let mut fb = vec![0u32; fw * fh];
        assert!(present_rect(&mut fb, fw, fh, Rows::Direct(rows), 4, r, &g));
        for y in 0..fh {
            for x in 0..fw {
                // Picture pixel (px, py) covers fb x in 1 + 2px.., y in 2 + 3py...
                let inside = (3..7).contains(&x) && (5..11).contains(&y);
                let want = if inside {
                    let (px, py) = ((x - 1) / 2, (y - 2) / 3);
                    buffer[py * 4 + px]
                } else {
                    0
                };
                assert_eq!(fb[y * fw + x], want, "({x}, {y})");
            }
        }

        // 8-bit: through the palette.
        let indices: Vec<u8> = (0..12).collect();
        let mut pal = [0u32; 256];
        for (i, p) in pal.iter_mut().enumerate() {
            *p = 0x1000 + i as u32;
        }
        let mut fb = vec![0u32; fw * fh];
        assert!(present_rect(
            &mut fb,
            fw,
            fh,
            Rows::Indexed(&indices[4..12], &pal),
            4,
            r,
            &g
        ));
        assert_eq!(fb[5 * fw + 3], 0x1000 + 5);
        assert_eq!(fb[10 * fw + 6], 0x1000 + 10);
    }

    /// Rows too short for the rectangle, or a picture outside the framebuffer, draw nothing
    /// (never a panic).
    #[test]
    fn present_rect_refuses_what_does_not_fit() {
        let g = geometry(4, 3, (2, 3), (1, 2));
        let r = Rect {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        };
        let buffer: Vec<u32> = (100..112).collect();
        let mut fb = vec![0u32; 144];
        assert!(!present_rect(
            &mut fb,
            12,
            12,
            Rows::Direct(&buffer[4..10]),
            4,
            r,
            &g
        ));
        assert!(!present_rect(
            &mut fb,
            12,
            10,
            Rows::Direct(&buffer[4..12]),
            4,
            r,
            &g
        ));
        assert!(!present_rect(
            &mut fb,
            6,
            12,
            Rows::Direct(&buffer[4..12]),
            4,
            r,
            &g
        ));
        assert!(fb.iter().all(|&p| p == 0));
    }

    #[test]
    fn palettes() {
        let format = Format {
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        };
        let grey = default_palette(format);
        assert_eq!(grey[0], 0);
        assert_eq!(grey[255], 0x00FF_FFFF);
        assert_eq!(grey[0x12], 0x0012_1212);
        let mut rgb = [0u8; PALETTE_BYTES];
        rgb[3..6].copy_from_slice(&[1, 2, 3]);
        let p = palette(format, &rgb);
        assert_eq!(p[1], 0x0001_0203);
        assert_eq!(p[0], 0);
    }

    #[test]
    fn copy_rects_copies_only_them() {
        let (w, h) = (16usize, 8usize);
        let screen: Vec<u32> = (0..(w * h) as u32).collect();
        let mut fb = vec![0u32; 20 * h];
        let rects = [
            Rect {
                x: 1,
                y: 1,
                w: 2,
                h: 2,
            },
            Rect {
                x: 15,
                y: 7,
                w: 1,
                h: 1,
            },
        ];
        copy_rects(
            &mut fb,
            20,
            &Image {
                pixels: &screen,
                stride: w,
            },
            &rects,
        );
        for y in 0..h {
            for x in 0..20 {
                let inside = rects.iter().any(|r| {
                    (r.x as usize..(r.x + r.w) as usize).contains(&x)
                        && (r.y as usize..(r.y + r.h) as usize).contains(&y)
                });
                let want = if inside { screen[y * w + x] } else { 0 };
                assert_eq!(fb[y * 20 + x], want, "({x}, {y})");
            }
        }
    }

    #[test]
    fn matches_sees_one_pixel() {
        let screen: Vec<u32> = (0..64).collect();
        let image = Image {
            pixels: &screen,
            stride: 8,
        };
        // The framebuffer is wider (stride 10) and has more below the area: neither counts.
        let mut fb = vec![9u32; 10 * 9];
        for y in 0..8 {
            fb[y * 10..y * 10 + 8].copy_from_slice(&screen[y * 8..y * 8 + 8]);
        }
        assert!(matches(&fb, 10, &image, 8, 8));
        fb[5 * 10 + 3] ^= 1;
        assert!(!matches(&fb, 10, &image, 8, 8));
    }

    #[test]
    fn measure_takes_medians() {
        for (w, h, scale) in [(1920u32, 1200u32, 6u32), (1280, 800, 4)] {
            let area_h = h - 30;
            let mut fb = vec![0u32; (w * h) as usize];
            let source = vec![0x00AB_CDEFu32; (w * area_h) as usize];
            // A clock that moves 1, 9, 2, 8, 3 ms… per reading pair: the medians are known.
            let steps = [1u64, 9, 2, 8, 3, 7, 6, 4, 5, 10];
            let mut i = 0;
            let mut t = 0u64;
            let mut odd = false;
            let mut now = || {
                if odd {
                    t += steps[i % steps.len()] * 1_000_000;
                    i += 1;
                }
                odd = !odd;
                t
            };
            let cost = measure(&mut fb, w as usize, w, h, area_h, &source, &mut now);
            // Frames: 1, 9, 2, 8, 3 → 3 ms; scaled: 7, 6, 4, 5, 10 → 6 ms.
            assert_eq!(
                cost,
                Cost {
                    frame_ns: 3_000_000,
                    scale,
                    scaled_ns: 6_000_000
                }
            );
            // The picture fills the framebuffer at either size, and has no black pixel.
            assert!(fb.iter().all(|&p| p != 0), "drawn over");
        }
        let cost = Cost {
            frame_ns: 3_140_000,
            scale: 6,
            scaled_ns: 2_960_000,
        };
        assert_eq!(cost.line(), "copy: frame 3.1 ms, x6 3.0 ms");
    }
}
