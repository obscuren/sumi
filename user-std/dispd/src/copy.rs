//! `dispd`'s copies, over plain pixel slices (host-tested): a screen's damaged rectangles to
//! the framebuffer (spec §6.4: only what changed is copied), the test check that the
//! framebuffer shows a screen's object (`test_log_frames`, ruling H6), and the copy-cost
//! measurement every start logs (ruling H23; plan 7a Task 1's targets: a whole frame within
//! 30 ms, a ×6 borrowed frame within 20 ms).

use sumi_blit::{Rect as Area, borrow_scale, copy_rect, crc32, scale_blit};
use sumi_proto::screen::Rect;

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
