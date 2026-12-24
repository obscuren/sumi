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

/// The lines of a text in a width that is measured in the letter `m`.
fn lines(text: &str, letters: u32) -> Vec<&str> {
    let width = layout("m", Face::Mono, 13, 1).unwrap().width() * letters;
    let lines = wrap(text, Face::Mono, 13, 1, width).unwrap();
    lines.into_iter().map(|line| &text[line]).collect()
}
#[test]
fn lines_break_at_spaces() {
    assert_eq!(lines("to be or not", 5), ["to be ", "or ", "not"]);
    assert_eq!(lines("to be or not", 12), ["to be or not"]);
    // Spaces take no room at the end of a line, however many there are. At its start they stay.
    assert_eq!(lines("to be      or", 5), ["to be      ", "or"]);
    assert_eq!(lines("  to be", 4), ["  to ", "be"]);
    assert_eq!(lines("   ", 1), ["   "]);
    // This space is there to keep two words together.
    assert_eq!(lines("a 10\u{a0}km", 6), ["a ", "10\u{a0}km"]);
}
#[test]
fn a_line_break_ends_a_line() {
    assert_eq!(lines("", 5), [""]);
    assert_eq!(lines("\n", 5), [""]);
    assert_eq!(lines("a\n\nb c d\n", 3), ["a", "", "b c ", "d"]);
    assert_eq!(lines("a\r\n\r\nb", 3), ["a", "", "b"]);
    for odd in ["a\rb", "a\tb", "a\n\0"] {
        assert_eq!(wrap(odd, Face::Ui, 13, 1, 50), Err(Error::Control))
    }
}
/// It gets a line of its own first.
#[test]
fn a_long_word_breaks_inside() {
    assert_eq!(lines("a abcdefgh b", 5), ["a ", "abcde", "fgh b"]);
    assert_eq!(lines("abcdefgh", 1).len(), 8);
    // There is no line without a letter, also where not even one fits.
    assert_eq!(lines("ab c", 0), ["a", "b ", "c"]);
}
#[test]
fn a_letter_is_never_cut() {
    let science = "👩\u{200d}🔬";
    for letter in [
        "e\u{301}",
        "a\u{300}\u{323}",
        science,
        "🇳🇱",
        "\u{fffd}\u{301}",
    ] {
        let text = letter.repeat(20);
        for wide in 0..9 {
            let lines = lines(&text, wide);
            assert!(lines.len() > 1);
            for line in lines {
                assert_eq!(line.len() % letter.len(), 0, "{line}")
            }
        }
    }
}
#[test]
fn text_without_spaces_wraps() {
    let text = "墨は紙の上に広がる。".repeat(3);
    let width = 13 * 7;
    let lines = wrap(&text, Face::Ui, 13, 1, width).unwrap();
    assert_eq!(lines.len(), 30usize.div_ceil(7));
    assert!(
        lines
            .iter()
            .all(|line| text[line.clone()].chars().count() <= 7)
    );
}
/// Texts of anything, in every width.
fn texts() -> Vec<String> {
    let parts = [
        "a",
        "AV",
        " ",
        "  ",
        "wonder",
        "e\u{301}",
        "漢字",
        "\n",
        "\r\n",
        "👩\u{200d}🔬",
        "سلام",
        "\u{301}",
        "\u{a0}",
        "\u{3000}",
        "-",
        "🇳",
        "\u{200d}",
        "WW",
        "\u{1ab0}",
    ];
    let mut dice = 7u64;
    let mut below = |n: usize| {
        dice = dice
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (dice >> 33) as usize % n
    };
    let mut text = || {
        let count = below(40);
        (0..count).map(|_| parts[below(parts.len())]).collect()
    };
    (0..300).map(|_| text()).collect()
}
/// The painter lays out each line for itself. Then it is as wide as `wrap` took it for.
#[test]
fn each_line_fits_and_nothing_is_left_out() {
    let mut full = 0;
    for (i, text) in texts().into_iter().enumerate() {
        let (face, scale) = ([Face::Ui, Face::Mono][i % 2], 1 + (i / 2 % 2) as u8);
        for width in [0, 9, 40, 90, 200] {
            let lines = wrap(&text, face, 13, scale, width).unwrap();
            let mut end = 0;
            for (at, line) in lines.iter().enumerate() {
                let between = &text[end..line.start];
                assert!(["", "\n", "\r\n"].contains(&between), "{text:?}");
                assert!(!between.is_empty() || at == 0 || !line.is_empty());
                end = line.end;
                let seen = text[line.clone()].trim_end_matches(is_space);
                let wide = layout(seen, face, 13, scale).unwrap().width();
                let letters = seen.graphemes(true).count();
                assert!(wide <= width || letters == 1, "{seen:?} in {width}");
                full += u32::from(wide > width / 2);
            }
            assert!(["", "\n", "\r\n"].contains(&&text[end..]), "{text:?}");
        }
    }
    assert!(full > 1_000)
}
/// `wrap` remembers what it looked up. That must not make a text any wider.
#[test]
fn wrap_and_layout_take_a_text_for_equally_wide() {
    let all: String = (' '..='~')
        .flat_map(|a| ['A', a, 'v', a, 'é', 'ل', a, 'ا'])
        .collect();
    // More than it has places for, also those that are in no font.
    let many: String = ('\u{a0}'..='\u{fff}')
        .flat_map(|c| {
            ['o', c]
                .into_iter()
                .chain((c as u32).is_multiple_of(512).then_some('\n'))
        })
        .collect();
    let many = many.replace(|c: char| c.is_control() && c != '\n', "");
    for text in texts()
        .iter()
        .chain([&all, &many])
        .flat_map(|text| text.lines())
    {
        for face in [Face::Ui, Face::Title, Face::Mono] {
            let mut pen = Pen::new(face, 17, 1, Some(&FALLBACK)).unwrap();
            for _ in 0..2 {
                assert_eq!(pen.first_line(text, u32::MAX), Ok(text.len()));
                assert_eq!(pen.width(), layout(text, face, 17, 1).unwrap().width());
            }
        }
    }
}
/// So whoever wraps a text that grows can go on from there.
#[test]
fn more_text_changes_only_the_open_lines() {
    // The mark is in no font. So a very wide letter becomes a `�`, which has room beside the word
    // before it, and with it beside the one before that.
    let narrower = "x bcde\u{fdfd}\u{1ab0}".to_owned();
    for text in texts().into_iter().take(30).chain([narrower]) {
        for width in [0, 30, 55, 90] {
            let wrap = |text| wrap(text, Face::Ui, 13, 1, width).unwrap();
            let all = wrap(&text);
            for (cut, _) in text.char_indices() {
                // That is no line break yet.
                if text[..cut].ends_with('\r') {
                    continue;
                }
                let mut lines = wrap(&text[..cut]);
                let keep = lines.len().saturating_sub(OPEN_LINES);
                let last = lines.drain(keep..).next().unwrap().start;
                let rest = wrap(&text[last..]).into_iter();
                lines.extend(rest.map(|line| line.start + last..line.end + last));
                assert_eq!(lines, all, "{text:?} at {cut}")
            }
        }
    }
}
/// `layout` refuses more than that.
#[test]
fn a_line_is_never_too_long_to_be_laid_out() {
    let marks = "a".to_owned() + &"\u{301}".repeat(10_000);
    for text in [
        &"a".repeat(20_000),
        &" ".repeat(20_000),
        &"漢 ".repeat(9_000),
        &marks,
    ] {
        let lines = wrap(text, Face::Ui, 13, 1, u32::MAX).unwrap();
        assert_eq!(lines.len(), text.len().div_ceil(MAX_LINE));
        assert_eq!(lines.last().unwrap().end, text.len());
        for line in lines {
            assert!(layout(&text[line], Face::Ui, 13, 1).is_ok())
        }
    }
}
/// Also if a line could be wider, and is only too long.
#[test]
fn no_word_and_no_letter_is_cut_where_a_line_is_too_long() {
    for part in ["words ", "e\u{301}", "漢", "👩\u{200d}🔬"] {
        assert_ne!(MAX_LINE % part.len(), 0);
        let text = part.repeat(5_000);
        for line in wrap(&text, Face::Ui, 13, 1, u32::MAX).unwrap() {
            assert_eq!(line.start % part.len(), 0, "{part:?}");
            let least = (MAX_LINE - part.len()).min(text.len() - line.start);
            assert!(line.len() >= least, "{part:?}")
        }
    }
}
/// Otherwise each of its lines reads it to the end again.
#[test]
fn a_letter_longer_than_a_line_is_not_read_to_its_end() {
    let marks = "a".to_owned() + &"\u{301}".repeat(100_000);
    let people = "👩\u{200d}".repeat(30_000);
    for text in [&marks, &people] {
        assert_eq!(text.graphemes(true).count(), 1);
        let mut pen = Pen::new(Face::Ui, 13, 1, Some(&FALLBACK)).unwrap();
        let mut at = 0;
        while at < text.len() {
            at += pen.first_line(&text[at..], 100).unwrap()
        }
        assert!(pen.read < 2 * text.len(), "{} of {}", pen.read, text.len());
    }
}
