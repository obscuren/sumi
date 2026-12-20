//! What surrounds `dispd`'s dialogs, the admin box and the consent sheet (phase 9.11 K1,
//! decision 3, invariants A7 and D7j): a red rim around the whole output while one is up,
//! and on F6 the desktop's last presented frame behind it.
//!
//! The backdrop is read by `dispd` itself from the seat's slot that it last presented
//! ([`crate::seat::Presentation::shown`]), never taken from a frame the compositor sends
//! while the dialog is up: compositor input and presentation stay blocked until it closes.
//! It is read again whenever `dispd` repaints the whole protected screen (the dialog appears,
//! the next box follows, the GPU blanked the private image).
use std::ops::Range;

use sumi_blit::Format;
use sumi_style::{DESK, SEAL};

use crate::seat::STRIP_BYTES;

/// How wide the rim is.
pub const RIM_PX: u32 = 4;

/// Draws the rim in the theme's seal red along the four edges of the `width` × `height`
/// output at the top left of `fb` (rows of `stride` pixels), only on the rows in `rows`.
/// Nothing inside the rim is touched.
pub fn rim(
    fb: &mut [u32],
    stride: usize,
    format: Format,
    width: u32,
    height: u32,
    rows: Range<u32>,
) {
    let width = width.min(stride as u32);
    let height = height.min((fb.len() / stride.max(1)) as u32);
    if width < 2 * RIM_PX || height < 2 * RIM_PX {
        return;
    }
    let seal = format.pixel(SEAL.0, SEAL.1, SEAL.2);
    let side = RIM_PX as usize;
    for y in rows.start..rows.end.min(height) {
        let row = &mut fb[y as usize * stride..y as usize * stride + width as usize];
        if y < RIM_PX || y >= height - RIM_PX {
            row.fill(seal);
        } else {
            row[..side].fill(seal);
            let w = row.len();
            row[w - side..].fill(seal);
        }
    }
}

/// Paints the desktop's last frame over the `width` × `height` output in `fb` (rows of
/// `stride` pixels): the `size` image whose rows of `size.0` pixels `read(offset, bytes)`
/// copies (the seat slot `dispd` last presented, in the framebuffer's pixel format), in
/// strips of at most [`STRIP_BYTES`] through `scratch`. What the image does not cover, or
/// all of it when there is no image or a read fails, is the desk colour. Whether the
/// frame was painted.
pub fn backdrop<E>(
    fb: &mut [u32],
    stride: usize,
    format: Format,
    (width, height): (u32, u32),
    size: Option<(u32, u32)>,
    scratch: &mut Vec<u32>,
    mut read: impl FnMut(u64, &mut [u8]) -> Result<(), E>,
) -> bool {
    let width = width.min(stride as u32) as usize;
    let height = (height as usize).min(fb.len() / stride.max(1));
    let desk = format.pixel(DESK.0, DESK.1, DESK.2);
    let fill = |fb: &mut [u32]| {
        for row in fb.chunks_mut(stride).take(height) {
            row[..width].fill(desk);
        }
    };
    let Some((sw, sh)) = size.filter(|&(w, h)| w > 0 && h > 0) else {
        fill(fb);
        return false;
    };
    let (sw, sh) = (sw as usize, sh as usize);
    let (cols, rows) = (sw.min(width), sh.min(height));
    let per = (STRIP_BYTES / (sw * 4)).max(1);
    let mut y = 0;
    while y < rows {
        let n = per.min(rows - y);
        scratch.resize(n * sw, 0);
        // SAFETY: exactly `n · sw` initialized words, exclusively borrowed until the read
        // returns; every bit pattern is a valid `u32`.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(scratch.as_mut_ptr().cast::<u8>(), n * sw * 4)
        };
        if read((y * sw * 4) as u64, bytes).is_err() {
            fill(fb);
            return false;
        }
        for (i, src) in scratch.chunks_exact(sw).enumerate() {
            let at = (y + i) * stride;
            fb[at..at + cols].copy_from_slice(&src[..cols]);
            fb[at + cols..at + width].fill(desk);
        }
        y += n;
    }
    for row in fb.chunks_mut(stride).take(height).skip(rows) {
        row[..width].fill(desk);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const XRGB: Format = Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    fn px(c: sumi_style::Rgb) -> u32 {
        XRGB.pixel(c.0, c.1, c.2)
    }

    /// The rim covers exactly the outer `RIM_PX` pixels of the output, on the rows asked
    /// for only, and nothing past the output's width in a wider stride.
    #[test]
    fn the_rim_is_the_outer_edge_only() {
        let (w, h, stride) = (64u32, 40u32, 70usize);
        let mut fb = vec![7u32; stride * h as usize];
        rim(&mut fb, stride, XRGB, w, h, 0..h);
        for y in 0..h {
            for x in 0..stride as u32 {
                let p = fb[y as usize * stride + x as usize];
                let edge =
                    x < w && (x < RIM_PX || x >= w - RIM_PX || y < RIM_PX || y >= h - RIM_PX);
                assert_eq!(p == px(SEAL), edge, "({x}, {y})");
                if !edge {
                    assert_eq!(p, 7, "({x}, {y})");
                }
            }
        }
        // Only the rows asked for: the status row's band, say.
        let mut fb = vec![7u32; stride * h as usize];
        rim(&mut fb, stride, XRGB, w, h, 30..h);
        assert!(fb[..30 * stride].iter().all(|&p| p == 7));
        assert_eq!(fb[30 * stride], px(SEAL));
        assert_eq!(fb[(h as usize - 1) * stride + 20], px(SEAL));
        assert_eq!(fb[30 * stride + 20], 7);
    }

    /// The backdrop is the slot's image, not black and not what the framebuffer held; past
    /// the image, and without one or after a failed read, it is the desk colour.
    #[test]
    fn the_backdrop_is_the_last_frame() {
        let (w, h, stride) = (48u32, 30u32, 50usize);
        let image: Vec<u32> = (0..(w * h)).map(|i| 0x0100_0000 | i).collect();
        let read = |off: u64, b: &mut [u8]| -> Result<(), ()> {
            for (i, chunk) in b.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                chunk.copy_from_slice(&image[off as usize / 4 + i].to_ne_bytes());
            }
            Ok(())
        };
        let mut fb = vec![0u32; stride * h as usize];
        let mut scratch = Vec::new();
        assert!(backdrop(
            &mut fb,
            stride,
            XRGB,
            (w, h),
            Some((w, h)),
            &mut scratch,
            read
        ));
        for y in 0..h as usize {
            assert_eq!(
                &fb[y * stride..y * stride + w as usize],
                &image[y * w as usize..(y + 1) * w as usize]
            );
            assert_eq!(fb[y * stride + w as usize], 0, "past the output: untouched");
        }
        // A smaller image: the rest is the desk.
        let mut fb = vec![0u32; stride * h as usize];
        let small = |off: u64, b: &mut [u8]| -> Result<(), ()> {
            b.fill(0x11);
            let _ = off;
            Ok(())
        };
        assert!(backdrop(
            &mut fb,
            stride,
            XRGB,
            (w, h),
            Some((20, 10)),
            &mut scratch,
            small
        ));
        assert_eq!(fb[0], 0x1111_1111);
        assert_eq!(fb[20], px(DESK));
        assert_eq!(fb[10 * stride], px(DESK));
        // No image, or a failed read: the desk, never black.
        for size in [None, Some((w, h))] {
            let mut fb = vec![0u32; stride * h as usize];
            let fail = |_: u64, _: &mut [u8]| -> Result<(), ()> { Err(()) };
            assert!(!backdrop(
                &mut fb,
                stride,
                XRGB,
                (w, h),
                size,
                &mut scratch,
                fail
            ));
            assert!(
                fb.chunks(stride)
                    .all(|r| r[..w as usize].iter().all(|&p| p == px(DESK)))
            );
        }
    }
}
