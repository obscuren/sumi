//! The desktop conformance surface. No access to display or server internals.
use sumi_gfx::{
    Canvas, Color, Format, Rect,
    appearance::{Cursor, Snapshot},
    text::{self, Face, Text},
};
pub fn draw(
    pixels: &mut [u32],
    w: u32,
    h: u32,
    scale: u8,
    snap: &Snapshot,
    text: &mut Text,
) -> Result<(), ()> {
    let t = snap.theme;
    let locale = &snap.locale;
    let mut c = Canvas::new(pixels, w, h, w as usize, scale, Format::Opaque).map_err(|_| ())?;
    let (w, h) = (w / scale as u32, h / scale as u32);
    let rgb = Color::rgb;
    let (ink, face, paper, accent) = (rgb(t.ink), rgb(t.face), rgb(t.paper), rgb(t.seal));
    c.clear(face);
    let mut label = |c: &mut Canvas<'_>, x, y, width, s: &str, f, size, color| -> Result<(), ()> {
        let l = text::layout(s, f, size, scale).map_err(|_| ())?;
        let limit = width * scale as u32;
        let mut value = String::new();
        if l.width() > limit {
            let end = text::layout("…", f, size, scale).map_err(|_| ())?.width();
            value.push_str(&s[..l.prefix(limit.saturating_sub(end))]);
            value.push('…');
        }
        let line = if value.is_empty() {
            l
        } else {
            text::layout(&value, f, size, scale).map_err(|_| ())?
        };
        c.with_clip(Rect::new(x, y, width, 64), |c| {
            text.draw(c, (x, y), &line, color)
        })
        .map_err(|_| ())
    };
    if w < 325 || h < 218 {
        return label(
            &mut c,
            6,
            6,
            w.saturating_sub(12),
            "Drawing gallery",
            Face::Title,
            t.ui_size,
            ink,
        );
    }
    let table = [
        ("en", "title", "Drawing gallery"),
        ("nl", "title", "Tekenvoorbeelden"),
        ("en", "sample", "Type and colour"),
        ("nl", "sample", "Lettertypes en kleuren"),
        (
            "en",
            "size",
            "A long label adapts to the available space without splitting characters",
        ),
        (
            "nl",
            "size",
            "Een veel langer vertaald label past zich aan de beschikbare ruimte aan",
        ),
    ];
    let compact = w < 570 || h < 360;
    let pad = if compact { 12 } else { 24 };
    let iw = w - 2 * pad;
    let p = pad as i32;
    let right = (w - pad) as i32;
    let top = if compact { 50 } else { 76 };
    let bottom = h as i32 - if compact { 44 } else { 68 };
    let frame = Rect::new(p, top, iw, (bottom - top) as u32);
    c.fill(frame, paper);
    c.bevel(frame, rgb(t.shadow), rgb(t.light));
    c.fill(Rect::new(p, p, 24, 24), accent);
    for (a, b) in [(5, 10), (10, 18), (15, 13)] {
        c.fill(Rect::new(p + 5, p + a, b, 2), paper);
    }
    label(
        &mut c,
        p + 34,
        p - 2,
        iw - 108,
        locale.text("title", &table),
        Face::Title,
        if compact { 17 } else { 21 },
        ink,
    )?;
    label(
        &mut c,
        right - 56,
        p + 3,
        56,
        &format!(
            "{scale}×  {}",
            locale.tag().split('-').next().unwrap_or("en")
        ),
        Face::Mono,
        12,
        ink,
    )?;
    let inset = if compact { 12 } else { 24 };
    let x = p + inset;
    let width = if compact { iw - 24 } else { iw / 2 - 36 };
    let y = top + inset;
    label(
        &mut c,
        x,
        y,
        width,
        locale.text("sample", &table),
        Face::Title,
        t.ui_size,
        accent,
    )?;
    label(
        &mut c,
        x,
        y + if compact { 22 } else { 38 },
        width,
        "Sumi Aa 0123",
        Face::Ui,
        if compact { 24 } else { 36 },
        ink,
    )?;
    label(
        &mut c,
        x,
        y + if compact { 56 } else { 96 },
        width,
        locale.text("size", &table),
        Face::Ui,
        t.ui_size,
        ink,
    )?;
    if !compact {
        label(
            &mut c,
            x,
            y + 132,
            width,
            "Café   Élan   fi   e\u{301}   日本語",
            Face::Ui,
            18,
            ink,
        )?;
        label(
            &mut c,
            x,
            y + 168,
            width,
            &format!(
                "{}   {}   {}",
                locale.number(123456),
                locale.date(2026, 12, 15).ok_or(())?,
                locale.time(16, 35).ok_or(())?
            ),
            Face::Mono,
            t.mono_size,
            ink,
        )?;
        let ax = (w / 2) as i32 + 12;
        let aw = right - ax - 22;
        let ah = 182;
        let art = Rect::new(ax, y, aw as u32, ah);
        c.with_clip(art, |c| {
            c.fill(art, Color::rgba(237, 230, 212, 255));
            for dy in -22i32..=22 {
                let dx = ((484 - dy * dy) as f32).sqrt() as i32;
                c.line(
                    (ax + aw - 70 - dx, y + 52 + dy),
                    (ax + aw - 70 + dx, y + 52 + dy),
                    Color::rgba(188, 78, 56, 255),
                );
            }
            for i in 0..aw {
                for (offset, peak, colour) in [
                    (78, aw / 2, Color::rgba(155, 161, 152, 255)),
                    (96, aw / 5, Color::rgba(100, 112, 107, 255)),
                    (123, aw * 4 / 5, Color::rgba(58, 72, 72, 255)),
                ] {
                    let edge = offset + (i - peak).abs() / 3 + (i % 17) / 4 + (i % 29) / 5;
                    c.line((ax + i, y + edge), (ax + i, y + 182), colour);
                }
            }
        });
        label(
            &mut c,
            ax,
            y + 191,
            aw as u32,
            "Custom pixels",
            Face::Ui,
            t.ui_size,
            ink,
        )?;
    }
    let cy = bottom - if compact { 43 } else { 84 };
    let step = width.min(300) / 10;
    for (i, col) in [
        t.ink, t.title, t.outline, t.shadow, t.desk, t.inactive, t.pressed, t.face, t.light, t.seal,
    ]
    .iter()
    .enumerate()
    {
        c.fill(
            Rect::new(
                x + (i as u32 * step) as i32,
                cy,
                step,
                if compact { 14 } else { 24 },
            ),
            rgb(*col),
        );
    }
    let cy = if compact { h as i32 - 35 } else { bottom - 48 };
    for (i, cursor) in Cursor::ALL.iter().enumerate() {
        let dx = x + i as i32 * ((width - 24) / 9) as i32;
        for j in 0..24 {
            for k in 0..24 {
                if let Some(dark) = cursor.sample(k, j) {
                    c.fill(
                        Rect::new(dx + k as i32, cy + j as i32, 1, 1),
                        if dark { ink } else { paper },
                    );
                }
            }
        }
    }
    if !compact {
        label(
            &mut c,
            p,
            h as i32 - 44,
            iw,
            "1   Normal      2   Double size      C   Language and accent      W   Controls      F4   Close",
            Face::Ui,
            t.ui_size,
            ink,
        )?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draw_at_both_scales_and_repaint_without_recolouring_art() {
        let mut a = sumi_gfx::appearance::Appearance::new(1);
        let mut cache = Text::default();
        let mut pixels = vec![0; 736 * 488];
        draw(&mut pixels, 736, 488, 1, &a.snapshot(), &mut cache).unwrap();
        let art = pixels[110 * 736 + 420];
        assert_eq!(art, 0xffede6d4);
        assert_eq!(pixels[26 * 736 + 26], 0xffb8432e);
        a.update(1, 2, "locale=nl-NL\nseal=773322\nfont=14")
            .unwrap();
        draw(&mut pixels, 736, 488, 1, &a.snapshot(), &mut cache).unwrap();
        assert_eq!(pixels[110 * 736 + 420], art);
        assert_eq!(pixels[26 * 736 + 26], 0xff773322);
        draw(&mut pixels, 736, 488, 2, &a.snapshot(), &mut cache).unwrap();
        assert_eq!(pixels[26 * 736 + 26], 0xff773322);
    }
}
