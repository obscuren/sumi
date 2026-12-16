use super::*;
const RED: Color = Color::rgba(255, 0, 0, 255);
const BLUE: Color = Color::rgba(0, 0, 255, 255);
#[test]
fn rejects_invalid_layout_before_writing() {
    let mut p = [11; 10];
    for (w, h, pitch, s) in [
        (0, 2, 2, 1),
        (3, 2, 2, 1),
        (2, 6, 2, 1),
        (1, 1, 1, 0),
        (2, 2, 2, 3),
        (1, u32::MAX, usize::MAX, 1),
    ] {
        assert!(Canvas::new(&mut p, w, h, pitch, s, Format::Opaque).is_err());
    }
    assert_eq!(p, [11; 10]);
}
#[test]
fn nested_clips_preserve_guards_and_restore_parent() {
    let mut p = [1; 48];
    let mut c = Canvas::new(&mut p, 6, 6, 8, 2, Format::Opaque).unwrap();
    c.with_clip(Rect::new(0, 1, 3, 1), |c| {
        c.with_clip(Rect::new(1, -2, 1, 9), |c| {
            c.fill(Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX), RED)
        });
        c.fill(Rect::new(0, 0, 1, 3), BLUE);
    });
    c.fill(Rect::new(2, 0, 1, 1), RED);
    assert_eq!(
        c.damage(),
        Some(sumi_blit::Rect {
            x: 0,
            y: 0,
            w: 6,
            h: 4
        })
    );
    for (i, pixel) in p.iter().enumerate() {
        let (x, y) = (i % 8, i / 8);
        let expected = match (x / 2, y / 2) {
            (1, 1) | (2, 0) => 0xffff0000,
            (0, 1) => 0xff0000ff,
            _ => 1,
        };
        assert_eq!(*pixel, expected);
    }
}
#[test]
fn alpha_matches_reference_on_both_formats() {
    for mode in [Format::Opaque, Format::Alpha] {
        for a in 0..=255u8 {
            let mut pixels = [0; 1];
            let mut c = Canvas::new(&mut pixels, 1, 1, 1, 1, mode).unwrap();
            c.clear(Color::rgba(0, 0, 255, 128));
            c.fill(Rect::new(0, 0, 1, 1), Color::rgba(255, 0, 0, a));
            let back = if mode == Format::Opaque { 255 } else { 128 };
            let a = u32::from(a);
            let b = (back * (255 - a) + 127) / 255;
            assert_eq!(pixels[0], ((a + b) << 24) | (a << 16) | b);
        }
    }
}
#[test]
fn image_and_mask_clip_without_restarting_at_zero() {
    let mut p = [0; 4];
    let mut c = Canvas::new(&mut p, 2, 2, 2, 1, Format::Alpha).unwrap();
    let src = [0xffff0000, 0xff0000ff, 77, 0xff00ff00, 0x80ff0000];
    let img = Image::new(&src, 2, 2, 3, Format::Alpha).unwrap();
    c.image(Rect::new(-2, 0, 4, 2), img);
    assert!(c.mask((-1, 0), 3, 1, 3, &[0, 255], RED).is_err());
    c.mask((-1, 0), 3, 1, 3, &[0, 255, 0], RED).unwrap();
    assert_eq!(p, [0xffff0000, 0xff0000ff, 0x80800000, 0x80800000]);
}
#[test]
fn clipped_drawing_is_a_crop_of_the_full_result() {
    for scale in [1, 2] {
        let mut seed = 4177u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed % 48) as i32 - 17
        };
        for _ in 0..250 {
            let clip = Rect::new(next(), next(), next().unsigned_abs(), next().unsigned_abs());
            let (a, b) = ((next(), next()), (next(), next()));
            let paint = |c: &mut Canvas<'_>| {
                let m = Color::rgba(100, 50, 125, 155);
                c.line(a, b, m);
                c.outline(Rect::new(a.0, a.1, 13, 9), m);
                let im = Image::new(&[1, 2, 3, 4], 2, 2, 2, Format::Opaque).unwrap();
                c.image(Rect::new(b.0, b.1, 7, 5), im);
            };
            let mut reference = [0; 19 * 17];
            let mut clipped = reference;
            paint(&mut Canvas::new(&mut reference, 19, 17, 19, scale, Format::Alpha).unwrap());
            Canvas::new(&mut clipped, 19, 17, 19, scale, Format::Alpha)
                .unwrap()
                .with_clip(clip, paint);
            for (i, &sample) in clipped.iter().enumerate() {
                let x = (i % 19) as i32 / i32::from(scale) - clip.x;
                let y = (i / 19) as i32 / i32::from(scale) - clip.y;
                let inside = x >= 0 && y >= 0 && x < clip.w as i32 && y < clip.h as i32;
                assert_eq!(sample, if inside { reference[i] } else { 0 });
            }
        }
    }
}

#[test]
fn extreme_lines_fit_the_visible_work_budget() {
    let mut p = [0; 25];
    let mut c = Canvas::new(&mut p, 5, 5, 5, 1, Format::Opaque).unwrap();
    c.line((i32::MIN, i32::MIN), (i32::MAX, i32::MAX), RED);
    c.line((2, i32::MAX), (2, i32::MIN), BLUE);
    c.line((0, 4), (0, 4), BLUE);
    for (i, v) in p.iter().enumerate() {
        let (x, y) = (i % 5, i / 5);
        assert_eq!(
            *v,
            if x == 2 || i == 20 {
                0xff0000ff
            } else if x == y {
                0xffff0000
            } else {
                0
            }
        );
    }
}
#[test]
fn bevel_inverts_the_two_edges_and_outline_is_hollow() {
    let mut p = [0; 25];
    let mut c = Canvas::new(&mut p, 5, 5, 5, 1, Format::Alpha).unwrap();
    c.bevel(Rect::new(0, 0, 5, 5), RED, BLUE);
    c.outline(Rect::new(1, 1, 3, 3), BLUE);
    assert_eq!(
        (p[1], p[9], p[7], p[12]),
        (0xffff0000, 0xff0000ff, 0xff0000ff, 0)
    );
}
