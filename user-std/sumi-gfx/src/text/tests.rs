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
/// A word with a hyphen can go on in the next line. What only looks like one cannot.
#[test]
fn a_line_ends_after_a_hyphen() {
    assert_eq!(lines("a well-known b", 8), ["a well-", "known b"]);
    assert_eq!(lines("state-of-the-art", 9), ["state-of-", "the-art"]);
    // The hyphen has to fit too. If nothing in the word does, all of it goes on.
    assert_eq!(lines("a well-known", 6), ["a ", "well-", "known"]);
    assert_eq!(lines("COVID-19 e\u{301}-e", 7), ["COVID-", "19 e\u{301}-e"]);
    assert_eq!(
        lines("so well\u{2010}known", 9),
        ["so well\u{2010}", "known"]
    );
    for (text, letters, broken) in [
        // A minus sign stays with its number, and the hyphens of an option with its name.
        ("from -5", 6, ["from ", "-5"]),
        ("is 1e-5", 6, ["is ", "1e-5"]),
        ("run --boots", 7, ["run ", "--boots"]),
        ("run -b", 5, ["run ", "-b"]),
        ("a (-5)", 4, ["a ", "(-5)"]),
        // There is nothing on the other side.
        ("pre- or", 4, ["pre- ", "or"]),
        ("so pre-", 6, ["so ", "pre-"]),
        ("so on--off", 7, ["so ", "on--off"]),
        // This one is there to keep both together.
        ("so a\u{2011}b", 5, ["so ", "a\u{2011}b"]),
        ("so a-\u{301}b", 5, ["so ", "a-\u{301}b"]),
    ] {
        assert_eq!(lines(text, letters), broken)
    }
    // An option has hyphens inside as well.
    assert_eq!(lines("run --follow-end", 13), ["run --follow-", "end"]);
}
/// An address can be copied more easily if it is on one line. If it is too long, it ends where a
/// reader sees that it goes on.
#[test]
fn an_address_breaks_only_if_it_is_wider_than_a_line() {
    let address = "http://sumi.example/docs/well-known?page=2&all=1";
    let text = format!("see {address} now");
    let whole = address.len() as u32;
    let line = format!("{address} ");
    assert_eq!(lines(&text, whole), ["see ", &line, "now"]);
    assert_eq!(
        lines(&text, 24),
        [
            "see http://sumi.example/",
            "docs/well-known?page=2&",
            "all=1 now"
        ]
    );
    assert_eq!(
        lines(&text, 14),
        [
            "see http://",
            "sumi.example/",
            "docs/well-",
            "known?page=2&",
            "all=1 now"
        ]
    );
    // Where nothing better is, it breaks between two letters, as any word.
    assert_eq!(lines("/a/abcdefgh", 5), ["/a/", "abcde", "fgh"]);
    for (text, letters, broken) in [
        // It has a hyphen, and stays whole all the same.
        ("in a/b-c", 7, vec!["in ", "a/b-c"]),
        ("in my-site.org", 11, vec!["in ", "my-site.org"]),
        ("in ../../etc/fs", 7, vec!["in ../", "../etc/", "fs"]),
        ("in ~/.config/a", 8, vec!["in ~/", ".config/", "a"]),
        // The path begins only after the letter.
        ("abcd a-b漢字/c", 7, vec!["abcd a-", "b漢字/c"]),
        // What ends a sentence is not part of it.
        ("is it well-known?", 11, vec!["is it well-", "known?"]),
        // A minus sign, and the point of a number.
        ("/x?y=-5", 6, vec!["/x?", "y=-5"]),
        ("x 3.14159265", 8, vec!["x ", "3.141592", "65"]),
    ] {
        assert_eq!(lines(text, letters), broken)
    }
}
/// These languages have no spaces, or do not need one there.
#[test]
fn chinese_japanese_and_korean_break_between_letters() {
    // Each letter is one wide here, as in `lines`.
    assert_eq!(lines("a 漢字漢字", 4), ["a 漢字", "漢字"]);
    assert_eq!(lines("한국어", 2), ["한국", "어"]);
    assert_eq!(lines("カタカナ", 3), ["カタカ", "ナ"]);
    // Nothing that closes comes first, and nothing that opens last.
    assert_eq!(lines("漢字漢。字", 3), ["漢字", "漢。字"]);
    assert_eq!(lines("漢字「漢」", 3), ["漢字", "「漢」"]);
    assert_eq!(lines("漢字漢」。字", 4), ["漢字", "漢」。字"]);
    assert_eq!(lines("漢字ゃー漢", 3), ["漢", "字ゃー", "漢"]);
    assert_eq!(lines("（（漢字", 2), ["（（", "漢字"]);
    // Letters of others stay together, and so do numbers.
    assert_eq!(lines("漢字Sumi", 5), ["漢", "字Sumi"]);
    assert_eq!(lines("漢字１２", 3), ["漢", "字１２"]);
    // A mark goes with its letter.
    assert_eq!(lines("かか\u{3099}か", 2), ["かか\u{3099}", "か"]);
    // An address right after one goes on with it.
    assert_eq!(lines("漢漢a/b", 4), ["漢", "漢a/b"]);
}
#[test]
fn no_line_starts_or_ends_with_what_does_not_go_there() {
    let (mut closing, mut opening) = (0, 0);
    for c in '\u{3001}'..='\u{ffef}' {
        if breaks::closes(c) {
            closing += 1;
            let text = format!("漢字{c}漢");
            assert_eq!(lines(&text, 2), ["漢", &format!("字{c}"), "漢"], "{c}")
        }
        if breaks::opens(c) {
            opening += 1;
            let text = format!("漢{c}漢字");
            assert_eq!(lines(&text, 2), ["漢", &format!("{c}漢"), "字"], "{c}")
        }
    }
    assert!(closing > 60 && opening > 12, "{closing} {opening}")
}
/// The letters stand in the wrong order for them anyway, as in all of Sumi. What was there is there
/// still.
#[test]
fn arabic_and_hebrew_break_at_spaces() {
    for text in ["سلام على من اتبع الهدى", "שלום עולם טוב מאוד"] {
        for letters in 0..12 {
            let lines = lines(text, letters);
            for pair in lines.windows(2) {
                let word = text
                    .split(' ')
                    .any(|word| word.chars().count() > letters as usize);
                assert!(word || pair[0].ends_with(' '), "{lines:?}")
            }
        }
    }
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
        "\u{fdfd}",
        "/",
        ".",
        "=",
        "5",
        "漢",
        "。",
        "「",
        "bc",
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
/// No letter is cut, and a word is only broken between any two letters if the line has no better place.
fn broken_well(line: &str, rest: &str) {
    if line.is_empty() || rest.is_empty() || rest.starts_with(['\n', '\r']) {
        return;
    }
    let both = line.to_owned() + rest;
    let letters: Vec<_> = both.grapheme_indices(true).collect();
    let places = letters.windows(2).map(|pair| {
        let [(_, last), (at, next)] = pair else {
            unreachable!()
        };
        let space = |letter: &str| letter.chars().all(is_space);
        let good = !space(next) && (space(last) || gap(&both[..*at], last, next) != Gap::Closed);
        (*at, good)
    });
    let places: Vec<_> = places.take_while(|(at, _)| *at <= line.len()).collect();
    let (end, good) = *places.last().unwrap();
    assert_eq!(end, line.len(), "{line:?} {rest:?}");
    assert!(
        good || places.iter().all(|place| !place.1),
        "{line:?} {rest:?}"
    );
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
                broken_well(&text[line.clone()], &text[line.end..]);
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
                assert_eq!(
                    pen.first_line(text, 0, &mut Reading::new(&[]), u32::MAX),
                    Ok(text.len())
                );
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
    // A path breaks at three places, and with the mark it is on one line again.
    let path = "WWW a/bbbbbb/cc\u{fdfd}\u{1ab0}".to_owned();
    for text in texts().into_iter().take(60).chain([narrower, path]) {
        for width in [0, 30, 55, 90, 100] {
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
/// Also if its first sign is behind the place where the line has to end.
#[test]
fn an_address_stays_whole_where_a_line_is_too_long() {
    let text = "x".repeat(MAX_LINE - 6) + " a-bcdefghijk/l";
    let lines = wrap(&text, Face::Ui, 13, 1, u32::MAX).unwrap();
    assert_eq!(&text[lines[1].clone()], "a-bcdefghijk/l");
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
            at += pen
                .first_line(&text[at..], 0, &mut Reading::new(&[]), 100)
                .unwrap()
        }
        assert!(pen.read < 2 * text.len(), "{} of {}", pen.read, text.len());
    }
}
/// The same for what can change most: a word of many parts, with a letter at its end that gets
/// narrower. All of it comes in pieces of any size.
#[test]
fn a_text_can_come_in_any_pieces() {
    let mut dice = 99u64;
    let mut one = |of: &[&'static str]| {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        of[(dice % of.len() as u64) as usize]
    };
    let mut most = 0;
    for i in 0..1_500 {
        let mut text = String::new();
        for _ in 0..i % 4 {
            text += one(&["a ", "bb ", "W ", "漢", "「", "a-", "\n"])
        }
        for _ in 0..1 + i % 11 {
            text += one(&[
                "a", "bb", "W", "/", "-", ".", "a/", "b-", "c.", "漢", "。", "5",
            ])
        }
        text += one(&["\u{fdfd}", "W", "🇳", "👩"]);
        text += one(&["\u{1ab0}", "\u{301}", "\u{200d}🔬", "/b", " c"]);
        if i % 5 == 0 {
            text = "WWW a/bbbbbb/cc\u{fdfd}\u{1ab0}".into()
        }
        let width = 5 + i % 127;
        let wrap = |text| wrap(text, Face::Ui, 13, 1, width).unwrap();
        let (mut lines, mut end) = (wrap(""), 0);
        while end < text.len() {
            let more = one(&["1", "2", "3", "9", "30"]).parse::<usize>().unwrap();
            end = text.ceil_char_boundary(end + more);
            let before = lines.clone();
            let open = lines.len().saturating_sub(OPEN_LINES);
            let start = lines[open].start;
            lines.truncate(open);
            let rest = wrap(&text[start..end]).into_iter();
            lines.extend(rest.map(|line| line.start + start..line.end + start));
            assert_eq!(lines, wrap(&text[..end]), "{text:?} up to {end} in {width}");
            let same = before.iter().zip(&lines).take_while(|(a, b)| a == b);
            most = most.max(before.len() - same.count())
        }
    }
    // Fewer would not be enough.
    assert_eq!(most, OPEN_LINES)
}
/// The free pixels between the first two words, and how many the font has there.
fn between(text: &str, face: Face, size: u8, scale: u8) -> (i32, f32) {
    let line = layout(text, face, size, scale).unwrap();
    let words: Vec<&str> = text.split([' ', '\u{a0}']).collect();
    let before = words[0].chars().count() - 1;
    let (last, next) = (&line.glyphs[before], &line.glyphs[before + 1]);
    let font = face.font().unwrap();
    let metrics = |c| font.metrics(c, f32::from(size * scale));
    let (a, b) = (
        words[0].chars().last().unwrap(),
        words[1].chars().next().unwrap(),
    );
    let beside = metrics(a).advance_width - (metrics(a).xmin + metrics(a).width as i32) as f32;
    let space = beside + metrics(' ').advance_width + metrics(b).xmin as f32;
    (next.x - last.x - last.w as i32, space)
}
#[test]
fn a_space_is_as_wide_as_the_font_has_it_wherever_it_is() {
    for (size, scale) in (10..=18).flat_map(|size| [(size, 1), (size, 2)]) {
        for face in [Face::Ui, Face::Title] {
            for space in [" ", "\u{a0}"] {
                for next in ["1043", "4", "total"] {
                    // The same two letters are around the space each time.
                    let seen = ["r", "Order", "Customer", "number", "or"].map(|word| {
                        let text = format!("{word}{space}{next}");
                        let (free, wanted) = between(&text, face, size, scale);
                        let off = free as f32 - wanted;
                        assert!(
                            (-0.01..1.0).contains(&off),
                            "{text:?} at {size}: {free}, {wanted}"
                        );
                        free
                    });
                    assert_eq!(seen, [seen[0]; 5], "before {next} at {size}");
                }
            }
        }
    }
}
#[test]
fn a_text_with_spaces_goes_as_far_as_its_letters_do() {
    for text in [
        "Order 1043",
        "900 business cards",
        "row 4 of 5000",
        "a      b",
        "        a",
    ] {
        let line = layout(text, Face::Ui, 13, 1).unwrap();
        let font = Face::Ui.font().unwrap();
        let all: f32 = text
            .chars()
            .map(|c| font.metrics(c, 13.0).advance_width)
            .sum();
        let more = line.width() as f32 - all;
        // Each word but the first starts at most a pixel later, and half a one for the letter before.
        let words = text.split_whitespace().count() as f32;
        assert!(
            (-0.5..1.0 + 1.5 * words).contains(&more),
            "{text:?}: {more}"
        );
        let ends: Vec<u32> = line.ends.iter().map(|end| end.1).collect();
        assert!(ends.is_sorted_by(|a, b| a < b), "{text:?}: {ends:?}");
    }
}
/// The lines of a text without a line break, in two faces.
fn wrap_mixed(mixed: &mut Mixed, text: &str, sets: &Sets, width: u32) -> Vec<Range<usize>> {
    let (mut lines, mut at) = (Vec::new(), 0);
    while at < text.len() {
        let end = at + mixed.first_line(&text[at..], at, sets, width).unwrap();
        assert!(end > at && text.is_char_boundary(end));
        lines.push(at..end);
        at = end
    }
    lines
}
/// Texts on one line, each with some parts that are code.
fn with_code() -> Vec<(String, Vec<(usize, Set)>)> {
    let mut dice = 7u64;
    let mut below = |n: usize| {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        (dice % n as u64) as usize
    };
    let parts = [
        "a",
        " ",
        "  ",
        "WA",
        "two-three ",
        "/usr/a.b",
        "é",
        "e\u{301}",
        "漢字",
        "س",
        "\u{fdfd}",
        "\u{1ab0}",
        "x_long_word_",
        "3.14",
    ];
    let mut text = || {
        let text: String = (0..below(24)).map(|_| parts[below(parts.len())]).collect();
        let mut sets: Vec<_> = (0..below(7))
            .map(|_| {
                let at = text.floor_char_boundary(below(text.len() + 1));
                (at, [Set::Text, Set::Code, Set::Block][below(3)])
            })
            .collect();
        sets.sort();
        sets.dedup_by_key(|set| set.0);
        (text, sets)
    };
    (0..300).map(|_| text()).collect()
}
#[test]
fn a_line_in_two_faces_is_as_wide_as_it_was_wrapped() {
    for (text, sets) in with_code() {
        for scale in [1, 2] {
            let mut mixed = Mixed::new(13, 14, scale).unwrap();
            for width in [0, 30, 90, 400] {
                for line in wrap_mixed(&mut mixed, &text, &sets, width) {
                    let part = &text[line.clone()];
                    // As the line has it, which begins somewhere in the text.
                    let mut of_line = vec![(0, Reading::new(&sets).at(line.start))];
                    let more = sets.iter().filter(|set| set.0 > line.start);
                    of_line.extend(more.map(|set| (set.0 - line.start, set.1)));
                    let drawn = mixed.layout(part, &of_line).unwrap();
                    assert!(
                        drawn.ends.is_sorted_by_key(|end| end.1),
                        "{text:?} {sets:?}"
                    );
                    assert_eq!((drawn.height(), drawn.scale), (mixed.height(), scale));
                    let words = part.trim_end_matches(' ');
                    let wide = drawn.prefix_width(words.len());
                    let one = words.graphemes(true).count() <= 1;
                    assert!(one || wide <= width, "{text:?} {sets:?} {part:?}");
                }
            }
        }
    }
}
/// As `more_text_changes_only_the_open_lines`.
#[test]
fn more_text_in_two_faces_changes_only_the_open_lines() {
    let mut mixed = Mixed::new(13, 14, 1).unwrap();
    for (text, sets) in with_code() {
        for width in [0, 30, 55, 90] {
            let all = wrap_mixed(&mut mixed, &text, &sets, width);
            for (cut, _) in text.char_indices() {
                let lines = wrap_mixed(&mut mixed, &text[..cut], &sets, width);
                let stay = lines.len().saturating_sub(OPEN_LINES);
                assert_eq!(lines[..stay], all[..stay], "{text:?} {sets:?} at {cut}")
            }
        }
    }
}
#[test]
fn without_code_a_text_in_two_faces_is_set_as_any_other() {
    let mut mixed = Mixed::new(13, 14, 1).unwrap();
    for text in texts().iter().flat_map(|text| text.lines()) {
        for width in [30, 90] {
            let lines = wrap_mixed(&mut mixed, text, &[], width);
            let mut usual = wrap(text, Face::Ui, 13, 1, width).unwrap();
            usual.retain(|line| !line.is_empty());
            assert_eq!(lines, usual)
        }
        let line = mixed.layout(text, &[]).unwrap();
        assert_eq!(line.ends, layout(text, Face::Ui, 13, 1).unwrap().ends)
    }
}
/// Next to each other the letters of both faces stand on one line, and no code touches a word.
#[test]
fn code_stands_on_the_line_of_the_words() {
    for scale in [1, 2] {
        let mut mixed = Mixed::new(13, 14, scale).unwrap();
        let line = mixed
            .layout("HHH", &[(1, Set::Code), (2, Set::Text)])
            .unwrap();
        let ends = |g: &Glyph| (g.y + g.h as i32, g.key.face);
        let [first, code, last] = [0, 1, 2].map(|at| ends(&line.glyphs[at]));
        assert_eq!((first.0, last), (code.0, first));
        assert_ne!(first.1, code.1);
        for (at, next) in [(0, 1), (1, 2)] {
            let g = &line.glyphs[at];
            assert!(g.x + (g.w as i32) < line.glyphs[next].x)
        }
        // The place of the line does not depend on what is in it.
        let words = mixed.layout("HHH", &[]).unwrap();
        assert_eq!(
            (words.baseline(), words.height()),
            (line.baseline(), line.height())
        );
        assert_eq!(ends(&words.glyphs[0]), first);
    }
}
/// Else the same words would look a little different behind each other code, and code behind each word.
#[test]
fn letters_of_another_face_look_the_same_wherever_they_begin() {
    for scale in [1, 2] {
        let mut mixed = Mixed::new(13, 14, scale).unwrap();
        let places = |line: &Line, from: usize| -> Vec<_> {
            let glyphs = &line.glyphs[from..];
            glyphs.iter().map(|g| (g.x - glyphs[0].x, g.y)).collect()
        };
        for (first, then) in [(Set::Text, Set::Code), (Set::Code, Set::Text)] {
            let text = "illustrations";
            let alone = mixed.layout(text, &[(0, then)]).unwrap();
            for word in ["i", "ii", "iii", "to", "for", "words", "Wave"] {
                // What is before that is in the other face, too.
                let before = "in".to_owned() + word;
                let sets = [(0, then), (2, first), (before.len(), then)];
                let line = mixed.layout(&(before.clone() + text), &sets).unwrap();
                assert_eq!(places(&line, before.len()), places(&alone, 0), "{word}")
            }
        }
    }
}
/// So wide that it just fits, a text is on one line, and in less it is not. That holds wherever the face
/// changes: no letter goes nearer to one that is before the code, and a space takes its room.
#[test]
fn a_line_is_full_at_its_own_width() {
    for scale in [1, 2] {
        let mut mixed = Mixed::new(13, 14, scale).unwrap();
        for (text, code) in [
            ("AVAVAViAVAVAV", 6..7),
            ("ToToToiToToTo", 6..7),
            ("AVAV___ AVAV", 4..7),
            ("words___ words", 5..8),
        ] {
            let sets = [(code.start, Set::Code), (code.end, Set::Text)];
            let line = mixed.layout(text, &sets).unwrap();
            assert!(line.ends.is_sorted_by_key(|end| end.1), "{text}");
            // What is behind the code is as wide as alone.
            let alone = |mixed: &mut Mixed, text| mixed.layout(text, &[]).unwrap().width();
            let behind = line.width() - line.prefix_width(code.end);
            assert_eq!(behind, alone(&mut mixed, &text[code.end..]), "{text}");
            let wide = line.width();
            assert_eq!(mixed.first_line(text, 0, &sets, wide), Ok(text.len()));
            assert!(mixed.first_line(text, 0, &sets, wide - 1).unwrap() < text.len())
        }
    }
}
/// An address that has room on a line of its own is not broken. How wide it is depends on its faces, and
/// behind it a block can begin on the next line.
#[test]
fn an_address_with_code_breaks_only_if_it_is_wider_than_a_line() {
    let mut mixed = Mixed::new(13, 14, 1).unwrap();
    let address = "usr/iii/illi/usr/illi";
    let text = format!("x {address}code_and_more");
    let end = 2 + address.len();
    for first in [Set::Text, Set::Code] {
        for then in [Set::Text, Set::Code] {
            let sets = [(2, first), (14, then), (end, Set::Block)];
            let its = [(0, first), (12, then)];
            let wide = mixed.layout(address, &its).unwrap().width();
            for width in wide - 20..wide + 9 {
                let line = mixed.first_line(&text, 0, &sets, width).unwrap();
                assert_eq!(
                    line == 2,
                    width >= wide,
                    "{first:?} {then:?} {width} {wide}"
                )
            }
        }
    }
}
/// As `prefix_width`, but nothing is as wide as nothing.
#[test]
fn the_widths_of_many_places_are_those_of_each() {
    for (text, sets) in with_code() {
        let line = Mixed::new(13, 14, 2).unwrap().layout(&text, &sets).unwrap();
        let places = (0..text.len() + 3).flat_map(|at| [at, at]);
        let each = |at| if at == 0 { 0 } else { line.prefix_width(at) };
        let widths: Vec<_> = line.widths(places.clone()).collect();
        assert_eq!(widths, places.map(each).collect::<Vec<_>>())
    }
}
#[test]
fn a_line_can_end_behind_a_block() {
    let mut mixed = Mixed::new(13, 14, 1).unwrap();
    let sets = [(0, Set::Block), (4, Set::Text)];
    let wide = |mixed: &mut Mixed, text| mixed.layout(text, &sets).unwrap().width();
    let (block, all) = (wide(&mut mixed, "code"), wide(&mut mixed, "codewords"));
    for width in block..all {
        assert_eq!(mixed.first_line("codewords", 0, &sets, width), Ok(4))
    }
    assert_eq!(mixed.first_line("codewords", 0, &sets, all), Ok(9))
}
/// Whichever of the two is larger.
#[test]
fn a_line_has_room_for_both_faces() {
    for (ui, mono) in [(13, 14), (10, 24), (24, 10)] {
        let mixed = Mixed::new(ui, mono, 1).unwrap();
        for (face, size) in [(Face::Ui, ui), (Face::Mono, mono)] {
            let own = layout("g", face, size, 1).unwrap();
            let below = |all: u32, baseline: u32| all - baseline;
            assert!(mixed.baseline >= own.baseline());
            assert!(
                below(mixed.height, mixed.baseline) >= below(own.height(), own.baseline()),
                "{ui} {mono}"
            )
        }
    }
}
