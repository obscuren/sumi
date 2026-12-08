use std::vec;
use std::vec::Vec;

use super::*;

/// A pixel no copy writes: marks the destination outside the area a copy may touch.
const UNTOUCHED: u32 = 0xDEAD_BEEF;

/// `w * h` pixels, each distinct and nonzero (and never [`UNTOUCHED`]).
fn distinct(w: usize, h: usize) -> Vec<u32> {
    (0..w * h).map(|i| 0x0100_0000 + i as u32).collect()
}

#[test]
fn copy_rect_copies_only_the_rect() {
    // A source of another stride than the destination's, so a stride mix-up shows.
    let (src_stride, src_h) = (50, 40);
    let src = distinct(src_stride, src_h);
    let mut dst = vec![0u32; 64 * 64];
    let rect = Rect {
        x: 3,
        y: 5,
        w: 10,
        h: 7,
    };
    copy_rect(&mut dst, 64, &src, src_stride, rect, 20, 30);
    let mut changed = 0;
    for y in 0..64 {
        for x in 0..64 {
            let got = dst[y * 64 + x];
            if (20..30).contains(&x) && (30..37).contains(&y) {
                let want = src[(5 + y - 30) * src_stride + 3 + x - 20];
                assert_eq!(got, want, "({x}, {y})");
                changed += 1;
            } else {
                assert_eq!(got, 0, "({x}, {y}) is outside the rect");
            }
        }
    }
    assert_eq!(changed, 70);
}

#[test]
fn copy_rect_clips_nothing_out_of_range() {
    let r = |x, y, w, h| Rect { x, y, w, h };
    // Inside, and touching the left and top edges: unchanged.
    assert_eq!(r(3, 5, 10, 7).clip(64, 64), Some(r(3, 5, 10, 7)));
    assert_eq!(r(0, 0, 10, 7).clip(64, 64), Some(r(0, 0, 10, 7)));
    assert_eq!(r(0, 0, 64, 64).clip(64, 64), Some(r(0, 0, 64, 64)));
    // Across the right edge, the bottom edge, and both.
    assert_eq!(r(60, 5, 10, 7).clip(64, 64), Some(r(60, 5, 4, 7)));
    assert_eq!(r(3, 60, 10, 7).clip(64, 64), Some(r(3, 60, 10, 4)));
    assert_eq!(r(60, 60, 10, 7).clip(64, 64), Some(r(60, 60, 4, 4)));
    assert_eq!(
        r(5, 5, u32::MAX, u32::MAX).clip(64, 64),
        Some(r(5, 5, 59, 59))
    );
    // Wholly past the right or the bottom edge, empty, or past `u32`: nothing.
    assert_eq!(r(64, 5, 10, 7).clip(64, 64), None);
    assert_eq!(r(3, 64, 10, 7).clip(64, 64), None);
    assert_eq!(r(u32::MAX, 0, 10, 1).clip(64, 64), None);
    assert_eq!(r(3, 5, 0, 7).clip(64, 64), None);
    assert_eq!(r(3, 5, 10, 0).clip(64, 64), None);
    assert_eq!(r(0, 0, 1, 1).clip(0, 0), None);

    // A rect past the destination is the caller's error: clipped away, nothing is copied.
    let src = distinct(64, 64);
    let mut dst = vec![UNTOUCHED; 64 * 64];
    if let Some(rect) = r(64, 5, 10, 7).clip(64, 64) {
        copy_rect(&mut dst, 64, &src, 64, rect, rect.x, rect.y);
    }
    assert!(dst.iter().all(|&p| p == UNTOUCHED));
}

#[test]
#[should_panic(expected = "copy_rect")]
fn copy_rect_past_the_destination_panics() {
    let src = distinct(64, 64);
    let mut dst = vec![UNTOUCHED; 64 * 64];
    let rect = Rect {
        x: 0,
        y: 0,
        w: 10,
        h: 7,
    };
    copy_rect(&mut dst, 64, &src, 64, rect, 60, 0);
}

#[test]
fn copy_rect_past_the_destination_writes_nothing() {
    let src = distinct(64, 64);
    let mut dst = vec![UNTOUCHED; 64 * 64];
    let rect = Rect {
        x: 0,
        y: 0,
        w: 10,
        h: 7,
    };
    // The last row would end past the destination: refused before the first row is copied.
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        copy_rect(&mut dst, 64, &src, 64, rect, 0, 60)
    }));
    assert!(caught.is_err());
    assert!(dst.iter().all(|&p| p == UNTOUCHED));
}

#[test]
fn scale_x6_is_square_and_centred() {
    let (w, h) = (1920usize, 1200usize);
    let colours = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0x00ff_ffff];
    let mut dst = vec![UNTOUCHED; w * h];
    // Centred as `dispd` centres a picture (spec §9.4): a 12×12 picture at (954, 594).
    let (dx, dy) = ((w - 2 * 6) / 2, (h - 2 * 6) / 2);
    assert_eq!((dx, dy), (954, 594));
    scale_blit(&mut dst, w, &colours, 2, 2, 6, 6, dx as u32, dy as u32);
    for y in 0..h {
        for x in 0..w {
            let got = dst[y * w + x];
            if (dx..dx + 12).contains(&x) && (dy..dy + 12).contains(&y) {
                let (bx, by) = ((x - dx) / 6, (y - dy) / 6);
                assert_eq!(got, colours[by * 2 + bx], "({x}, {y})");
            } else {
                assert_eq!(got, UNTOUCHED, "({x}, {y}) is outside the picture");
            }
        }
    }
}

#[test]
fn scale_5x6_tall_pixels() {
    // Spec §9.4 B: 320×200 at 5× wide and 6× tall fills 1600×1200, with bars either side.
    let (w, h) = (1920usize, 1200usize);
    let src = distinct(320, 200);
    let mut dst = vec![UNTOUCHED; w * h];
    let dx = (w - 1600) / 2;
    scale_blit(&mut dst, w, &src, 320, 200, 5, 6, dx as u32, 0);
    for y in 0..h {
        for x in 0..w {
            let got = dst[y * w + x];
            if (dx..dx + 1600).contains(&x) {
                assert_eq!(got, src[(y / 6) * 320 + (x - dx) / 5], "({x}, {y})");
            } else {
                assert_eq!(got, UNTOUCHED, "({x}, {y}) is in a bar");
            }
        }
    }
}

#[test]
fn indexed_uses_the_palette() {
    let palette: [u32; 256] = core::array::from_fn(|i| 0x0010_0000 * (i as u32 % 16) + i as u32);
    let (sw, sh) = (7usize, 5usize);
    let src: Vec<u8> = (0..sw * sh).map(|i| (i * 37 % 256) as u8).collect();
    let (w, h) = (40usize, 20usize);
    let mut dst = vec![UNTOUCHED; w * h];
    scale_blit_indexed(
        &mut dst, w, &src, &palette, sw as u32, sh as u32, 3, 2, 4, 1,
    );
    for y in 0..h {
        for x in 0..w {
            let got = dst[y * w + x];
            if (4..4 + 21).contains(&x) && (1..1 + 10).contains(&y) {
                let index = src[((y - 1) / 2) * sw + (x - 4) / 3];
                assert_eq!(got, palette[index as usize], "({x}, {y})");
            } else {
                assert_eq!(got, UNTOUCHED, "({x}, {y}) is outside the picture");
            }
        }
    }
}

#[test]
fn scale_past_the_destination_panics_and_writes_nothing() {
    let src = distinct(4, 4);
    let mut dst = vec![UNTOUCHED; 20 * 20];
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        scale_blit(&mut dst, 20, &src, 4, 4, 3, 3, 0, 9)
    }));
    assert!(caught.is_err());
    assert!(dst.iter().all(|&p| p == UNTOUCHED));
}

/// CRC-32 (IEEE, reflected, polynomial 0xEDB88320) one bit at a time: the reference.
fn crc32_bytewise(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[test]
fn crc32_known_value() {
    // The reference gives the standard check value.
    assert_eq!(crc32_bytewise(b"123456789"), 0xCBF4_3926);
    // `"123456789"` as one row of 4-byte pixels (the last padded with zero bytes), in rows of
    // 5 pixels whose two others are zero pixels outside the rect.
    let mut bytes = b"123456789".to_vec();
    bytes.resize(12, 0);
    let mut pixels: Vec<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c))
        .collect();
    pixels.resize(5, 0);
    let row = Rect {
        x: 0,
        y: 0,
        w: 3,
        h: 1,
    };
    assert_eq!(crc32(&pixels, 5, row), crc32_bytewise(&bytes));

    // Several rows of a wider image: the rect's rows in order, nothing between them.
    let image = distinct(9, 6);
    let rect = Rect {
        x: 2,
        y: 1,
        w: 4,
        h: 3,
    };
    let mut area = Vec::new();
    for y in 1..4 {
        for x in 2..6 {
            area.extend_from_slice(&image[y * 9 + x].to_le_bytes());
        }
    }
    assert_eq!(crc32(&image, 9, rect), crc32_bytewise(&area));
}

#[test]
fn format_places_channels() {
    let bgrx = Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    assert_eq!(bgrx.pixel(0x12, 0x34, 0x56), 0x0012_3456);
    let rgbx = Format {
        red_shift: 0,
        green_shift: 8,
        blue_shift: 16,
    };
    assert_eq!(rgbx.pixel(0x12, 0x34, 0x56), 0x0056_3412);
}

/// The scale a borrowed picture gets (plan 7c Task 4, spec §9.4): square pixels take the
/// largest whole scale that fits both ways; 4:3 (pixel aspect `4h : 3w`) takes, from the
/// tallest scale that fits down, the first whose rounded width scale fits; a picture that fits
/// at no scale is refused with (0, 0).
#[test]
fn borrow_scale_fits_the_screen() {
    // The status row is shown (1170 rows) or hidden while borrowed (1200).
    assert_eq!(borrow_scale(320, 200, 1920, 1170, false), (5, 5));
    assert_eq!(borrow_scale(320, 200, 1920, 1200, false), (6, 6));
    // 4:3: 200 rows ×6 = 1200; 320 columns × round(6 · 800 / 960) = ×5 = 1600.
    assert_eq!(borrow_scale(320, 200, 1920, 1200, true), (5, 6));
    assert_eq!(borrow_scale(1920, 1200, 1920, 1200, false), (1, 1));
    assert_eq!(borrow_scale(1920, 1200, 1920, 1200, true), (1, 1));
    // Too wide at any scale: refused, square or not.
    assert_eq!(borrow_scale(4000, 10, 1920, 1200, false), (0, 0));
    assert_eq!(borrow_scale(4000, 10, 1920, 1200, true), (0, 0));
    // Fits only at 1: (1, 1).
    assert_eq!(borrow_scale(1900, 10, 1920, 1200, false), (1, 1));
    // 1280×800 (the firmware's mode): ×4.
    assert_eq!(borrow_scale(320, 200, 1280, 800, false), (4, 4));
    // An empty picture or screen: refused.
    assert_eq!(borrow_scale(0, 200, 1920, 1200, false), (0, 0));
    assert_eq!(borrow_scale(320, 0, 1920, 1200, true), (0, 0));
    assert_eq!(borrow_scale(320, 200, 0, 0, false), (0, 0));
    // 4:3 for a picture already 4:3 (640×480): square scales.
    assert_eq!(borrow_scale(640, 480, 1920, 1200, true), (2, 2));
    // 600×100 on 1920×1200 can be 12 tall, and round(12 · 400 / 1800) = 3 wide (1800) fits.
    // A tall 4:3 scale whose width would not fit steps down: 1000×100 at 12 tall would be
    // round(12 · 400 / 3000) = 2 wide (2000), too wide, so 11 tall gives
    // round(11 · 400 / 3000) = 1 wide.
    assert_eq!(borrow_scale(600, 100, 1920, 1200, true), (3, 12));
    assert_eq!(borrow_scale(1000, 100, 1920, 1200, true), (1, 11));
    // Huge sizes do not overflow.
    assert_eq!(
        borrow_scale(u32::MAX, u32::MAX, u32::MAX, u32::MAX, true),
        (1, 1)
    );
    assert_eq!(
        borrow_scale(1, 1, u32::MAX, u32::MAX, false),
        (u32::MAX, u32::MAX)
    );
    // A screen one pixel wide and very tall: the rule's answer at once, not 2^32 steps down.
    assert_eq!(borrow_scale(1, 1, 1, u32::MAX, true), (1, 1));
    // 3×4 on a screen 3 wide: even 1 tall needs round(16 / 9) = 2 wide, so none fits.
    assert_eq!(borrow_scale(3, 4, 3, u32::MAX, true), (0, 0));
    // Every answer agrees with the rule counted down from the top, on a grid of small sizes.
    for w in 1..40 {
        for h in 1..40 {
            for (sw, sh) in [(64, 48), (100, 37), (37, 100), (1, 1), (320, 200)] {
                let counted = (1..=sh / h)
                    .rev()
                    .map(|sy| (((8 * sy * h + 3 * w) / (6 * w)).max(1), sy))
                    .find(|&(sx, _)| sx * w <= sw)
                    .unwrap_or((0, 0));
                assert_eq!(
                    borrow_scale(w, h, sw, sh, true),
                    counted,
                    "{w}x{h} on {sw}x{sh}"
                );
            }
        }
    }
}
