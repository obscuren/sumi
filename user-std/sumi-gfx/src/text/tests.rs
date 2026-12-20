use super::*;
#[test]
fn three_borrowed_faces_use_bounded_metadata_and_no_prebuilt_outlines() {
    for face in [Face::Ui, Face::Title, Face::Mono] {
        let font = face.font().unwrap();
        assert!(std::mem::size_of_val(font) < 4096);
        for ch in ['A', 'Q', 'é', 'j', 'g', 'ß', 'œ', 'Â', 'à', '_', '…'] {
            let index = font.lookup_glyph_index(ch);
            for size in [8, 13, 22, 40, 80] {
                let m = font.metrics_indexed(index, size as f32);
                if m.width == 0 || m.height == 0 {
                    continue;
                }
                let mask = font.coverage(index, size, m.width, m.height).unwrap();
                assert_eq!(mask.len(), m.width * m.height);
                assert!(mask.iter().any(|b| *b != 0), "{face:?} {ch} {size}");
            }
        }
        assert!(
            font.coverage(font.lookup_glyph_index('W'), 13, usize::MAX, 8)
                .is_err()
        );
    }
}
use crate::{Canvas, Color, Format};
#[test]
fn proportional_and_fixed_advances_are_distinct() {
    let width = |face, s| layout(s, face, 13, 1).unwrap().width();
    assert_eq!(width(Face::Mono, "WW"), width(Face::Mono, "ii"));
    assert!(width(Face::Ui, "WW") > width(Face::Ui, "ii"));
    let one = layout("AVÉj", Face::Title, 13, 1).unwrap();
    let two = layout("AVÉj", Face::Title, 13, 2).unwrap();
    assert!(two.width().abs_diff(one.width() * 2) <= 1);
    assert!(one.baseline() > 0 && one.height() > one.baseline());
    assert!(one.ink().unwrap().h > 0);
    assert!(layout("j", Face::Ui, 17, 1).unwrap().ink().unwrap().x <= 0);
}
#[test]
fn same_face_advance_includes_kerning_and_fallback_uses_its_own_mask() {
    let ui = Face::Ui.font().unwrap();
    let size = 19.0;
    let av = ui.metrics('A', size).advance_width
        + ui.metrics('V', size).advance_width
        + ui.horizontal_kern('A', 'V', size).unwrap_or_default();
    assert_eq!(
        layout("AV", Face::Ui, 19, 1).unwrap().width(),
        av.ceil() as u32
    );
    let mono = Face::Mono.font().unwrap();
    let ch = (0x20..0xffff)
        .filter_map(char::from_u32)
        .find(|&c| {
            !c.is_control()
                && ui.lookup_glyph_index(c) == 0
                && mono.lookup_glyph_index(c) != 0
                && mono.metrics(c, size).width > 0
        })
        .unwrap();
    let line = layout(&ch.to_string(), Face::Ui, 19, 1).unwrap();
    assert_eq!(line.missing(), 0);
    assert_eq!(line.glyphs[0].key.face, Source::Primary(Face::Mono));
    let primary = layout_primary(&ch.to_string(), Face::Ui, 19, 1).unwrap();
    assert_eq!(primary.missing(), 1);
    assert!(primary.resources.is_none());
    assert_eq!(primary.glyphs[0].key.face, Source::Primary(Face::Ui));
}
#[test]
fn keyboard_accents_have_identical_masks_but_keep_their_source_offsets() {
    for (a, b) in [("e\u{301}", "é"), ("A\u{300}", "À")] {
        for face in [Face::Mono, Face::Ui, Face::Title] {
            let original = layout(a, face, 18, 1).unwrap();
            let composed = layout(b, face, 18, 1).unwrap();
            assert_eq!(original.glyphs.len(), 1);
            assert_eq!(original.glyphs[0].key, composed.glyphs[0].key);
            assert_eq!(original.ink(), composed.ink());
            assert_eq!(original.prefix(original.width()), a.len());
        }
    }
}
#[test]
fn truncation_only_at_complete_graphemes() {
    let s = "e\u{301}🌿日本";
    let l = layout(s, Face::Ui, 13, 1).unwrap();
    assert_eq!(l.missing(), 1);
    for w in 0..=l.width() {
        let n = l.prefix(w);
        assert!(matches!(n, 0 | 3 | 7 | 10 | 13));
        assert!(layout(&s[..n], Face::Ui, 13, 1).unwrap().width() <= w);
    }
    assert!(layout(&"a".repeat(8193), Face::Ui, 13, 1).is_err());
    assert!(layout("test\n", Face::Ui, 13, 1).is_err());
    assert!(layout("x", Face::Ui, 255, 1).is_err());
}
#[test]
fn coverage_reuses_masks_and_respects_layout_scale() {
    let l = layout("Sumi", Face::Title, 13, 1).unwrap();
    let mut cache = Text::default();
    let mut buf = vec![0; 128 * 50];
    let mut c = Canvas::new(&mut buf, 128, 50, 128, 1, Format::Alpha).unwrap();
    cache
        .draw(&mut c, (2, 2), &l, Color::rgb(sumi_style::INK))
        .unwrap();
    let n = cache.usage();
    assert!(n.0 > 0 && n.1 > 0);
    cache
        .draw(&mut c, (0, 0), &l, Color::rgb(sumi_style::SEAL))
        .unwrap();
    assert_eq!(cache.usage(), n);
    assert!(c.damage().is_some());
    assert!(buf.iter().any(|&p| p >> 24 > 0 && p >> 24 < 255));
    let mut c = Canvas::new(&mut buf, 128, 50, 128, 2, Format::Alpha).unwrap();
    assert!(
        cache
            .draw(&mut c, (0, 0), &l, Color::rgb(sumi_style::INK))
            .is_err()
    );
}
#[test]
fn pressure_is_bounded_even_when_font_size_changes() {
    let mut cache = Text::default();
    let mut buf = vec![0; 512 * 100];
    let mut c = Canvas::new(&mut buf, 512, 100, 512, 2, Format::Alpha).unwrap();
    for size in 8..=40 {
        let l = layout("abcdefghijklmnoABCDEFGHIJKLMNOP", Face::Ui, size, 2).unwrap();
        cache
            .draw(&mut c, (0, 0), &l, Color::rgb(sumi_style::INK))
            .unwrap();
        let (n, bytes) = cache.usage();
        assert!(n <= MAX_GLYPHS && bytes <= MAX_BYTES);
    }
}

#[test]
fn fallback_masks_work_at_both_scales_and_respect_primary_only() {
    let mut cache = Text::default();
    for scale in [1, 2] {
        for face in [Face::Ui, Face::Title, Face::Mono] {
            for s in ["中", "日", "あ", "カ", "한", "ع", "ب"] {
                let line = layout(s, face, 13, scale).unwrap();
                assert_eq!(line.missing(), 0, "{s}");
                assert_eq!(layout_primary(s, face, 13, scale).unwrap().missing(), 1);
                let glyph = &line.glyphs[0];
                assert!(
                    cache
                        .coverage(glyph, line.resources)
                        .unwrap()
                        .iter()
                        .any(|&v| v > 0)
                );
                if face == Face::Mono {
                    assert_eq!(line.width(), layout("M", face, 13, scale).unwrap().width());
                    assert!(glyph.w as u32 <= line.width());
                }
            }
        }
    }
}

#[test]
fn arabic_fallback_stays_in_its_mono_cell() {
    for size in 8..=40 {
        for c in 'ء'..='ي' {
            let line = layout(&c.to_string(), Face::Mono, size, 1).unwrap();
            for glyph in &line.glyphs {
                assert!(
                    glyph.x >= 0 && glyph.x as usize + glyph.w <= line.width() as usize,
                    "{c} {size}"
                );
            }
        }
    }
}
