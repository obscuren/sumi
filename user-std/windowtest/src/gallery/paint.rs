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
    if w < 540 || h < 317 {
        return label(
            &mut c,
            6,
            6,
            w.saturating_sub(12),
            "Enlarge the window or press 1 for normal size",
            Face::Title,
            t.ui_size,
            ink,
        );
    }
    use sumi_style as style;
    let compact = scale == 2 || w < 1080 || h < 632;
    let pad = if compact { 12 } else { 24 };
    c.fill(Rect::new(pad, pad, 20, 20), accent);
    let title = locale.text(
        "title",
        &[
            ("en", "title", "Theme “Sumi” — the default"),
            ("nl", "title", "Thema “Sumi” — aangepast"),
        ],
    );
    label(
        &mut c,
        pad + 30,
        pad - 4,
        w - 130,
        title,
        Face::Title,
        if compact { 18 } else { 22 },
        ink,
    )?;
    label(
        &mut c,
        w as i32 - 88,
        pad,
        84,
        &format!("{scale}×  {}", locale.tag()),
        Face::Mono,
        12,
        ink,
    )?;
    let roles = [
        ("desk", t.desk),
        ("desk_text", style::DESK_TEXT),
        ("face", t.face),
        ("face_pressed", t.pressed),
        ("bevel_light", t.light),
        ("bevel_shadow", t.shadow),
        ("outline", t.outline),
        ("title_active", t.title),
        ("title_active_text", t.title_text),
        ("title_inactive", t.inactive),
        ("title_inactive_text", t.inactive_text),
        ("paper", t.paper),
        ("ink", t.ink),
        ("ink_dim", style::INK_DIM),
        ("selection", style::SELECTION),
        ("selection_text", style::SELECTION_TEXT),
        ("seal", t.seal),
        ("ok", style::STATUS_OK),
        ("warn", style::STATUS_WARN),
        ("error", style::STATUS_ERROR),
        ("term_bg", style::TERM_BG),
        ("term_fg", style::TERM_FG),
        ("term_cursor", style::TERM_CURSOR),
        ("term_selection", style::TERM_SELECTION),
    ];
    let (top, step, rows, swatch, size) = if compact {
        (44, 18, 12, 17, 10)
    } else {
        (72, 21, 24, 34, 13)
    };
    for (i, (name, color)) in roles.into_iter().enumerate() {
        let x = pad + (i as i32 / rows) * 189;
        let y = top + (i as i32 % rows) * step;
        let r = Rect::new(x, y, swatch, (step - 3) as u32);
        c.fill(r, rgb(color));
        c.outline(r, rgb(t.outline));
        label(
            &mut c,
            x + swatch as i32 + 5,
            y,
            if compact { 116 } else { 170 },
            name,
            Face::Mono,
            size,
            ink,
        )?;
        label(
            &mut c,
            x + if compact { 140 } else { 216 },
            y,
            68,
            &format!("#{:02X}{:02X}{:02X}", color.0, color.1, color.2),
            Face::Mono,
            size,
            rgb(style::INK_DIM),
        )?;
    }
    let (ax, aw) = if compact { (390, 150) } else { (332, 420) };
    let term = Rect::new(ax, top, aw, 206);
    c.fill(term, rgb(style::TERM_BG));
    c.bevel(term, rgb(t.shadow), rgb(t.light));
    c.fill(Rect::new(ax + 1, top + 1, aw - 2, 23), rgb(t.inactive));
    label(
        &mut c,
        ax + 8,
        top + 3,
        aw - 12,
        if compact {
            "ANSI 0–15"
        } else {
            "Terminal colours (ANSI 0–15) on term_bg"
        },
        Face::Title,
        13,
        ink,
    )?;
    for (i, name) in [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ]
    .iter()
    .enumerate()
    {
        let y = top + 30 + i as i32 * 21;
        for j in 0..2 {
            let n = i + j * 8;
            let col = rgb(style::ANSI[n]);
            let tx = ax + 8 + j as i32 * if compact { 77 } else { 110 };
            let sample = if compact {
                format!("{n:2}")
            } else {
                format!("{n:2} {}{name}", if j == 1 { "bright " } else { "" })
            };
            label(&mut c, tx, y, 160, &sample, Face::Mono, 14, col)?;
            c.fill(
                Rect::new(
                    if compact {
                        tx + 24
                    } else {
                        ax + 284 + j as i32 * 54
                    },
                    y,
                    if compact { 32 } else { 54 },
                    18,
                ),
                col,
            );
        }
    }
    if compact {
        label(
            &mut c,
            12,
            264,
            245,
            "JetBrains Mono   0123456789",
            Face::Mono,
            13,
            ink,
        )?;
        c.fill(Rect::new(260, 262, 278, 22), paper);
        label(
            &mut c,
            268,
            264,
            260,
            "IBM Plex Sans     日本語    ش",
            Face::Ui,
            13,
            ink,
        )?;
    } else {
        let ax = 786;
        let aw = 294;
        let ah = 108;
        let y = 72;
        let art = Rect::new(ax, y, aw as u32, ah);
        c.with_clip(art, |c| {
            c.fill(art, Color::rgba(237, 230, 212, 255));
            for dy in -22i32..=22 {
                let dx = ((484 - dy * dy) as f32).sqrt() as i32;
                c.line(
                    (ax + aw - 70 - dx, y + 31 + dy),
                    (ax + aw - 70 + dx, y + 31 + dy),
                    Color::rgba(188, 78, 56, 255),
                );
            }
            for i in 0..aw {
                for (offset, peak, colour) in [
                    (40, aw / 2, Color::rgba(155, 161, 152, 255)),
                    (56, aw / 5, Color::rgba(100, 112, 107, 255)),
                    (76, aw * 4 / 5, Color::rgba(58, 72, 72, 255)),
                ] {
                    let edge = offset + (i - peak).abs() / 5 + (i % 17) / 4 + (i % 29) / 5;
                    c.line((ax + i, y + edge), (ax + i, y + ah as i32), colour);
                }
            }
        });
        let x = 786;
        let width = 290;
        let cy = 566;
        for (i, cursor) in Cursor::ALL.iter().enumerate() {
            let dx = x + i as i32 * ((width - 24) / 9);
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
    }
    if !compact {
        for (y, caption, face, bg, fg, sample) in [
            (
                190,
                "font_mono · JetBrains Mono",
                Face::Mono,
                rgb(style::TERM_BG),
                rgb(style::TERM_FG),
                "let theme = Theme::sumi();",
            ),
            (
                270,
                "font_ui · IBM Plex Sans",
                Face::Ui,
                paper,
                ink,
                "The quick brown fox. Café   日本語   ش",
            ),
        ] {
            label(&mut c, 786, y, 294, caption, Face::Title, 14, ink)?;
            c.fill(Rect::new(786, y + 26, 294, 45), bg);
            label(&mut c, 796, y + 38, 274, sample, face, 14, fg)?;
        }
        label(
            &mut c,
            786,
            349,
            294,
            &format!(
                "{}  {}  {}",
                locale.number(123456),
                locale.date(2026, 12, 15).ok_or(())?,
                locale.time(16, 35).ok_or(())?
            ),
            Face::Mono,
            13,
            ink,
        )?;
        label(&mut c, 786, 375, 294, "Metrics (px)", Face::Title, 14, ink)?;
        for (i, row) in [
            format!(
                "bevel {} · outline {} · frame {}",
                style::BEVEL_PX,
                style::WINDOW_OUTLINE_PX,
                style::WINDOW_FRAME_PX
            ),
            format!(
                "title {} · bar {} · bar button {}",
                style::TITLE_BAR_HEIGHT_PX,
                style::BAR_HEIGHT_PX,
                style::BAR_BUTTON_HEIGHT_PX
            ),
            format!(
                "menu item {} · spacing unit {}",
                style::MENU_ITEM_HEIGHT_PX,
                style::SPACING_PX
            ),
        ]
        .into_iter()
        .enumerate()
        {
            label(
                &mut c,
                786,
                395 + i as i32 * 18,
                294,
                &row,
                Face::Mono,
                13,
                ink,
            )?;
        }
        c.mask((786, 448), 110, 110, 110, sumi_font::ENSO, ink)
            .map_err(|_| ())?;
        c.fill(Rect::new(877, 540, 8, 8), accent);
        c.mask((916, 487), 128, 32, 128, sumi_font::WORD, ink)
            .map_err(|_| ())?;
        c.fill(Rect::new(332, 298, 420, 24), rgb(t.title));
        c.fill(Rect::new(340, 305, 9, 9), accent);
        label(
            &mut c,
            356,
            301,
            360,
            "Widgets",
            Face::Title,
            13,
            rgb(t.title_text),
        )?;
    }
    label(
        &mut c,
        pad,
        h as i32 - 31,
        w - 2 * pad as u32,
        "1   Normal      2   Double size      C   Language and accent      W   Controls      F4   Close",
        Face::Ui,
        if compact { 12 } else { 14 },
        ink,
    )?;
    if !compact {
        let pitch = w as usize;
        let mut sample = Canvas::new(
            &mut pixels[322 * pitch + 332..],
            420,
            280,
            pitch,
            1,
            Format::Opaque,
        )
        .map_err(|_| ())?;
        super::widgets::Controls::new().paint(&mut sample, (420, 280), snap, text)?;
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
        let mut pixels = vec![0; 1104 * 640];
        draw(&mut pixels, 1104, 640, 1, &a.snapshot(), &mut cache).unwrap();
        let art = pixels[110 * 1104 + 820];
        assert_eq!(art, 0xffede6d4);
        for (i, style) in sumi_style::ANSI.iter().enumerate() {
            let at = (102 + i % 8 * 21) * 1104 + 616 + (i / 8) * 54;
            assert_eq!(
                pixels[at],
                u32::from_be_bytes([255, style.0, style.1, style.2])
            );
        }
        assert_eq!(pixels[26 * 1104 + 26], 0xffb8432e);
        a.update(1, 2, "locale=nl-NL\nseal=773322\nfont=14")
            .unwrap();
        draw(&mut pixels, 1104, 640, 1, &a.snapshot(), &mut cache).unwrap();
        assert_eq!(pixels[110 * 1104 + 820], art);
        assert_eq!(pixels[26 * 1104 + 26], 0xff773322);
        draw(&mut pixels, 1104, 640, 2, &a.snapshot(), &mut cache).unwrap();
        assert_eq!(pixels[26 * 1104 + 26], 0xff773322);
        for (i, style) in sumi_style::ANSI.iter().enumerate() {
            let at = (74 + i % 8 * 21) * 2208 + 844 + (i / 8) * 154;
            assert_eq!(
                pixels[at],
                u32::from_be_bytes([255, style.0, style.1, style.2])
            );
        }
    }
}
