use super::{
    scrolling::{arabic, english},
    *,
};
use crate::flow::LIMIT;
use sumi_gfx::text::{Face, OPEN_LINES, layout};

const TEXT: Id = 3;
/// A scroll area with a paragraph, and a button after it.
fn window(text: &str) -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Scroll).grow(1)).unwrap();
    t.add(2, Node::new(TEXT, Kind::Paragraph).text(text.into()))
        .unwrap();
    t.add(2, Node::new(4, Kind::Button).label("Next")).unwrap();
    t
}
/// The next window, in which the app gives another text.
fn next(old: &mut Tree, text: &str) -> Tree {
    let mut t = window(text);
    t.retain_controls(old);
    t.adopt(old);
    t
}
/// The lines in the next picture.
fn shown(t: &mut Tree, (w, h): (u32, u32), scale: u8, s: &Snapshot) -> Vec<String> {
    t.layout(w, h, scale, s).unwrap();
    super::paint(t, s, scale, true);
    let mut drawn = t.drawn();
    drawn.retain(|text| text != "Next");
    drawn
}
fn width(line: &str, s: &Snapshot, scale: u8) -> u32 {
    let line = layout(line, Face::Ui, s.theme.ui_size, scale).unwrap();
    line.width().div_ceil(scale.into())
}
const SENTENCE: &str = "The assistant answers in a text that is longer than the window is wide, so \
                        it has to go on in the next line.";

#[test]
fn a_narrower_window_makes_it_higher() {
    let mut large = (*english()).clone();
    (large.theme.ui_size, large.theme.spacing, large.revision) = (19, 9, 7);
    for s in [&*english(), &*arabic(), &large] {
        for scale in [1, 2] {
            let mut t = window(SENTENCE);
            let mut before = 0;
            for w in [300, 200, 100] {
                let lines = shown(&mut t, (w, 400), scale, s);
                assert!(lines.len() > before, "{lines:?}");
                before = lines.len();
                assert_eq!(lines.join(" "), SENTENCE);
                assert!(lines.iter().all(|line| width(line, s, scale) <= w));
                // Each has the height of any line, and what is below begins after the last one.
                let one = layout("M", Face::Ui, s.theme.ui_size, scale).unwrap();
                let high = one.height().div_ceil(scale.into()) * lines.len() as u32;
                assert_eq!(t.nodes[&TEXT].rect, Rect::new(0, 0, w, high));
                let below = high as i32 + i32::from(s.theme.spacing);
                assert_eq!(t.nodes[&4].rect.y, below);
            }
        }
    }
}
/// Whatever is in the window, a kept tree looks like a new one: that is in
/// `what_is_kept_never_shows_something_old`. Here it is only how little is done.
#[test]
fn more_text_wraps_only_the_last_line() {
    let s = english();
    for between in ["\n", " "] {
        let mut text = [SENTENCE; 300].join(between);
        let mut t = window(&text);
        shown(&mut t, (300, 160), 1, &s);
        assert!(t.take_work().measured > 600);
        for more in [
            " And",
            " more",
            ".",
            "\n",
            "",
            "\nA last line",
            &"x".repeat(100),
        ] {
            text += more;
            t = next(&mut t, &text);
            shown(&mut t, (300, 160), 1, &s);
            // The lines at the end that could change, and the new ones.
            assert!(
                t.take_work().measured as usize <= OPEN_LINES + 3,
                "{more:?}"
            );
            let mut fresh = window(&text);
            shown(&mut fresh, (300, 160), 1, &s);
            assert_eq!(places(&t), places(&fresh));
            // The end of the text, too.
            for t in [&mut t, &mut fresh] {
                t.scroll(2, 1 << 20).unwrap();
            }
            let end = shown(&mut t, (300, 160), 1, &s);
            assert_eq!(end, shown(&mut fresh, (300, 160), 1, &s), "{more:?}");
            assert_eq!(t.take_work().measured, 0);
            t.scroll(2, i32::MIN).unwrap()
        }
        // Another text is wrapped anew, also if it is only shorter.
        for other in [&text[..text.len() - 1], &text[1..], "a"] {
            t = next(&mut t, other);
            let lines = shown(&mut t, (300, 160), 1, &s);
            assert_eq!(lines, shown(&mut window(other), (300, 160), 1, &s));
        }
    }
}
#[test]
fn only_visible_lines_are_drawn() {
    let s = english();
    let text = SENTENCE.repeat(LIMIT / SENTENCE.len());
    let mut t = window(&text);
    let start = shown(&mut t, (300, 160), 1, &s);
    let line = t.nodes[&TEXT].line_height;
    assert_eq!(start.len(), 160 / line as usize);
    assert!(text.starts_with(&start.join(" ")));
    t.take_work();
    // Of the first and the last line only a part is in view, and that is not drawn.
    t.scroll(2, 1_000 * line as i32 + 1).unwrap();
    let middle = shown(&mut t, (300, line * 5), 1, &s);
    assert_eq!(middle.len(), 4);
    assert!(text.contains(&middle.join(" ")));
    t.scroll(2, 1 << 30).unwrap();
    let end = shown(&mut t, (300, 160), 1, &s);
    assert!(text.ends_with(&end.join(" ")));
    // Scrolling wraps nothing again.
    assert_eq!(t.take_work().measured, 0);
}
/// Text of a model or a file can have anything in it.
#[test]
fn control_characters_do_not_close_the_window() {
    // Many of one letter: of each that is drawn a line is full, or as long as a line can be.
    for (letter, drawn) in [
        ("\n", ""),
        (" ", ""),
        ("\0", "\u{fffd}"),
        ("\u{202e}", "\u{fffd}"),
        ("x", "x"),
        ("漢", "漢"),
        ("\u{301}", "\u{301}"),
    ] {
        let text = letter.repeat(LIMIT / letter.len());
        for (size, scale) in [SIZES[0], SIZES[3]] {
            let mut t = window(&text);
            for down in [0, 1 << 30] {
                t.scroll(2, down).unwrap();
                let lines = shown(&mut t, size, scale, &english());
                let room = t.nodes[&TEXT].rect.w;
                // The last one may be the end of the text.
                for line in lines.iter().rev().skip(1) {
                    assert_eq!(line.replace(drawn, ""), "", "{letter:?}");
                    let more = line.clone() + drawn;
                    let long = || more.len() > sumi_gfx::text::MAX_LINE;
                    let full = || width(&more, &english(), scale) > room;
                    assert!(drawn.is_empty() || long() || full(), "{letter:?}");
                }
            }
        }
    }
    for (text, drawn) in [
        ("", ""),
        ("\n", ""),
        (
            "a\tb\0c\u{202e}d\u{2028}e\rf\u{7f}",
            "a\u{fffd}b\u{fffd}c\u{fffd}d\u{fffd}e\u{fffd}f\u{fffd}",
        ),
        ("a\r\nb", "a|b"),
        ("a\n\rb\r", "a|\u{fffd}b\u{fffd}"),
        // The mark goes with the sign that stands for the character before it.
        ("\u{202e}\u{301}", "\u{fffd}\u{301}"),
        ("👩\u{200d}🔬 سلام 漢字", "👩\u{200d}🔬 سلام 漢字"),
    ] {
        for (size, scale) in SIZES {
            let lines = shown(&mut window(text), size, scale, &english());
            assert!(size.0 != 301 || lines.join("|") == drawn, "{lines:?}")
        }
    }
}
/// With their scale. In the smallest not even one letter has room.
const SIZES: [((u32, u32), u8); 4] = [((301, 160), 1), ((301, 160), 2), ((1, 1), 1), ((14, 60), 1)];
#[test]
fn a_text_over_the_limit_ends_in_a_line_of_dots() {
    let s = english();
    let last = |text: &str| {
        let mut t = window(text);
        t.scroll(2, 1 << 30).unwrap();
        let mut lines = shown(&mut t, (300, 160), 1, &s);
        lines.drain(..lines.len() - 2);
        lines
    };
    let full = "a\n".repeat(LIMIT / 2);
    assert_eq!(last(&full), ["a", "a"]);
    assert_eq!(last(&(full.clone() + "b")), ["a", "…"]);
    // No letter is cut in two.
    for letter in ["é", "e\u{301}", "👩\u{200d}🔬"] {
        for before in 1..letter.len() {
            let text = "a\n".repeat(LIMIT / 2 - 10) + &"b".repeat(20 - before) + letter;
            assert_eq!(last(&text), ["b".repeat(20 - before), "…".into()]);
        }
    }
    // It goes on growing.
    let mut t = window(&full);
    shown(&mut t, (300, 160), 1, &s);
    for _ in 0..2 {
        t.take_work();
        t = next(&mut t, &(full.clone() + "b\nc"));
        t.scroll(2, 1 << 30).unwrap();
        let lines = shown(&mut t, (300, 160), 1, &s);
        assert_eq!(lines[lines.len() - 2..], ["a", "…"]);
        assert!(t.take_work().measured as usize <= OPEN_LINES);
    }
}
/// The bar takes some of the width, so more lines are needed. It never stands without a need, and no
/// line gets under it.
#[test]
fn the_bar_leaves_room_for_the_lines() {
    let mut bars = [0; 2];
    for s in [english(), arabic()] {
        let mut t = window(&[SENTENCE; 3].join("\n"));
        for w in (90..300).step_by(7) {
            for h in [90, 120, 150, 180, 240] {
                t.layout(w, h, 1, &s).unwrap();
                let (area, text) = (&t.nodes[&2], &t.nodes[&TEXT]);
                let bar = area.has_bar();
                bars[usize::from(bar)] += 1;
                assert_eq!(bar, area.overflow > 0);
                assert_eq!(clip(area.bar, text.rect), EMPTY);
                assert_eq!(text.rect.w + area.bar.w, w);
                let next = t.nodes[&4].rect;
                let end = next.y as u32 + next.h;
                assert_eq!(end.max(h), h + area.overflow);
            }
        }
    }
    assert!(bars.iter().all(|count| *count > 20), "{bars:?}")
}
/// It takes the width that the others leave, in whatever it stands, and is as high as it needs to be.
#[test]
fn it_wraps_in_every_container() {
    let s = english();
    for kind in [
        Kind::Row,
        Kind::Column,
        Kind::Grid(2),
        Kind::Split(300),
        Kind::Dialog,
        Kind::Scroll,
    ] {
        for (padding, second) in [(0, false), (7, false), (0, true)] {
            let mut t = Tree::new(1, Kind::Scroll).unwrap();
            t.add(1, Node::new(2, Kind::Column).padding(padding))
                .unwrap();
            t.add(2, Node::new(3, kind).padding(padding).min(0, 30))
                .unwrap();
            let text = |id| {
                let text = Node::new(id, Kind::Paragraph).text(SENTENCE.into());
                text.padding(padding)
            };
            t.add(3, text(4)).unwrap();
            let other = Node::new(5, Kind::Button).label("Print");
            t.add(3, if second { text(5) } else { other }).unwrap();
            t.add(1, Node::new(6, Kind::Button).label("Next")).unwrap();
            t.layout(301, 160, 1, &s).unwrap();
            let own = &t.nodes[&3];
            for id in [4, 5] {
                let n = &t.nodes[&id];
                // An area shows what fits, and scrolls to the rest.
                if kind != Kind::Scroll {
                    let inside = clip(own.rect, n.rect);
                    assert_eq!(inside, n.rect, "{kind:?} {padding}");
                }
                if n.kind == Kind::Paragraph {
                    let lines =
                        sumi_gfx::text::wrap(SENTENCE, Face::Ui, s.theme.ui_size, 1, n.rect.w);
                    let high = lines.unwrap().len() as u32 * n.line_height;
                    let alone = matches!(kind, Kind::Column | Kind::Dialog | Kind::Scroll);
                    assert!(n.rect.h == high || !alone && n.rect.h > high, "{kind:?}");
                    assert!(n.rect.w > 60, "{kind:?} {}", n.rect.w);
                }
            }
            assert_eq!(clip(t.nodes[&4].rect, t.nodes[&5].rect), EMPTY);
            assert!(t.nodes[&6].rect.y >= own.rect.y + own.rect.h as i32);
        }
    }
}
/// As with any other text, the app hears of it.
#[test]
fn a_size_that_no_text_can_have_is_an_error() {
    let mut s = (*english()).clone();
    for size in [7, 41] {
        s.theme.ui_size = size;
        assert_eq!(window("a").layout(300, 160, 1, &s), Err(Error::Text));
    }
}
/// Nobody says that it grows, as for a list.
#[test]
fn it_takes_the_width_that_the_others_leave() {
    for s in [english(), arabic()] {
        let mut t = Tree::new(1, Kind::Row).unwrap();
        let text = Node::new(3, Kind::Paragraph).text(SENTENCE.into());
        t.add(1, text).unwrap();
        t.add(1, Node::new(4, Kind::Button).label("Print")).unwrap();
        t.layout(300, 160, 1, &s).unwrap();
        let (text, button) = (t.nodes[&3].rect, t.nodes[&4].rect);
        assert!(button.w < 80);
        assert_eq!(text.w, 300 - button.w - u32::from(s.theme.spacing));
    }
}
/// Whether there is room without a bar is asked for the width beside one. Both are remembered.
#[test]
fn a_text_that_needs_no_bar_is_wrapped_once_for_each_width() {
    let s = english();
    let mut t = window(SENTENCE);
    let lines = shown(&mut t, (300, 160), 1, &s);
    assert!(!t.nodes[&2].has_bar());
    assert!(t.take_work().measured > 0);
    for label in ["Next", "Print"] {
        t.set_label(4, label).unwrap();
        t.invalidate(2);
        t.layout(300, 160, 1, &s).unwrap();
        assert!(t.take_work().measured <= 1);
    }
    t.set_label(4, "Next").unwrap();
    assert_eq!(shown(&mut t, (300, 160), 1, &s), lines);
}
/// As a question above its answer. The question is cut off, and the answer still wraps.
#[test]
fn a_wide_text_above_it_does_not_make_it_wider() {
    for s in [english(), arabic()] {
        for kind in [Kind::Scroll, Kind::Column, Kind::Dialog, Kind::Grid(1)] {
            for (deep, padding) in [(false, 0), (true, 0), (true, 7)] {
                let mut t = Tree::new(1, Kind::Column).unwrap();
                t.add(1, Node::new(2, kind).grow(1)).unwrap();
                let place = if deep { 5 } else { 2 };
                if deep {
                    let inner = Node::new(5, Kind::Column).padding(padding);
                    t.add(2, inner).unwrap()
                }
                let question = "x".repeat(1_000);
                t.add(place, Node::new(6, Kind::Label).label(&question))
                    .unwrap();
                t.add(
                    place,
                    Node::new(TEXT, Kind::Paragraph).text(SENTENCE.into()),
                )
                .unwrap();
                let mut drawn = shown(&mut t, (300, 160), 1, &s);
                assert_eq!(drawn.remove(0), question);
                assert_eq!(drawn.join(" "), SENTENCE);
                let text = &t.nodes[&TEXT];
                assert_eq!(text.rect.w, 300 - 2 * u32::from(padding), "{kind:?}");
                assert_eq!(text.rect.h, drawn.len() as u32 * text.line_height);
                assert_eq!(text.clip, text.rect);
            }
        }
    }
}
/// What holds it wishes for the width that is left, as the paragraph itself does.
#[test]
fn a_column_with_a_paragraph_takes_the_width_that_is_left() {
    let s = english();
    for (kind, deep) in [
        (Kind::Column, false),
        (Kind::Column, true),
        (Kind::Grid(2), true),
    ] {
        let mut t = Tree::new(1, Kind::Row).unwrap();
        t.add(1, Node::new(4, Kind::Button).label("Print")).unwrap();
        t.add(1, Node::new(5, kind)).unwrap();
        let place = if deep { 6 } else { 5 };
        if deep {
            t.add(5, Node::new(6, Kind::Column)).unwrap()
        }
        let text = Node::new(TEXT, Kind::Paragraph).text(SENTENCE.into());
        t.add(place, text).unwrap();
        t.layout(500, 160, 1, &s).unwrap();
        let (text, button) = (t.nodes[&TEXT].rect, t.nodes[&4].rect);
        assert!(button.w < 80);
        assert_eq!(text.w, 500 - button.w - u32::from(s.theme.spacing));
    }
}
/// A letter that gets narrower goes up to the line before, and maybe with the word before it.
#[test]
fn a_letter_that_gets_narrower_changes_the_lines_above_it() {
    let s = english();
    let mut fewer = 0;
    for w in 20..120 {
        let wide = "x bcde\u{fdfd}".to_owned();
        let mut t = window(&wide);
        let before = shown(&mut t, (w, 160), 1, &s);
        let text = wide + "\u{1ab0}";
        let after = shown(&mut next(&mut t, &text), (w, 160), 1, &s);
        assert_eq!(after, shown(&mut window(&text), (w, 160), 1, &s), "{w}");
        fewer += u32::from(after.len() + 1 < before.len() || after[0] != before[0]);
    }
    assert!(fewer > 0)
}
/// Two are enough for a scroll area, with and without its bar.
#[test]
fn the_lines_of_two_widths_are_kept() {
    let s = english();
    let mut t = window(SENTENCE);
    for w in [300, 250, 200, 150, 100, 300] {
        t.layout(w, 160, 1, &s).unwrap();
        assert_eq!(t.texts.borrow().wrapped(), [2]);
    }
}
#[test]
fn it_is_at_least_as_high_as_the_app_says() {
    let s = english();
    for (text, column) in [(80, 0), (0, 80), (0, 0)] {
        let mut t = Tree::new(1, Kind::Scroll).unwrap();
        t.add(1, Node::new(2, Kind::Column).min(0, column)).unwrap();
        let part = Node::new(TEXT, Kind::Paragraph).text("a".into());
        t.add(2, part.min(0, text)).unwrap();
        t.add(1, Node::new(4, Kind::Button).label("Next")).unwrap();
        t.layout(300, 160, 1, &s).unwrap();
        let high = t.nodes[&2].rect.h;
        let line = t.nodes[&TEXT].line_height;
        assert_eq!(high, line.max(text).max(column));
        let below = high as i32 + i32::from(s.theme.spacing);
        assert_eq!(t.nodes[&4].rect.y, below);
    }
}
/// Otherwise nearly nothing would be left of a text that is one huge letter.
#[test]
fn a_letter_that_is_longer_than_a_line_is_cut_at_the_limit() {
    let huge = "a\n".to_owned() + &"\u{301}".repeat(LIMIT);
    let mut t = window(&huge);
    t.layout(300, 160, 1, &english()).unwrap();
    let flow = t.flow(TEXT, t.nodes[&TEXT].rect.w);
    assert_eq!(
        flow.len(),
        1 + (LIMIT - 2).div_ceil(sumi_gfx::text::MAX_LINE) + 1
    );
}
/// A bar takes width, so more is below the edge. It must not come and go by itself, and it is there
/// exactly if something is out of view. None of these texts is lower in less width, as one with an
/// address can be.
#[test]
fn a_bar_is_there_exactly_if_something_does_not_fit() {
    let dice = &mut Dice(0xbad5eed);
    let (mut next, mut bars) = (1, [0; 2]);
    for step in 0..TREES {
        let s = if step % 2 == 0 { english() } else { arabic() };
        let parts = (0..3).map(|_| Part::random(dice, &mut next, 3)).collect();
        let mut window = part(1, dice.one(&[Kind::Column, Kind::Scroll]), "", parts);
        for _ in 0..8 {
            window.change(dice, &mut next)
        }
        let mut t = window.build();
        let (w, h) = (40 + dice.below(400) as u32, 30 + dice.below(300) as u32);
        t.layout(w, h, 1, &s).unwrap();
        for n in t
            .nodes
            .values()
            .filter(|n| n.kind == Kind::Scroll && n.rect.h > 0)
        {
            let bar = n.bar != EMPTY;
            assert_eq!(bar, n.overflow > 0, "tree {step}, {w} x {h}");
            let text = n.children.iter().any(|child| t.nodes[child].wraps);
            bars[usize::from(bar)] += u32::from(text)
        }
        // Lines stand at the side that is always in view.
        for n in t.nodes.values().filter(|n| n.wraps && n.clip.w > 0) {
            let end = |r: Rect| r.x + r.w as i32;
            let [cut, whole] = [n.clip, n.rect];
            let ends = [(cut.x, whole.x), (end(cut), end(whole))];
            let (seen, stand) = ends[step as usize % 2];
            assert_eq!(seen, stand, "tree {step}, {w} x {h}")
        }
        let before = places(&t);
        for id in t.nodes.keys().copied().collect::<Vec<_>>() {
            t.invalidate(id)
        }
        t.layout(w, h, 1, &s).unwrap();
        assert_eq!(places(&t), before, "tree {step}, {w} x {h}");
    }
    assert!(bars.iter().all(|count| *count > TREES / 100), "{bars:?}")
}
const TREES: u32 = 1_000;
/// What is not in the window takes no memory, and comes back.
#[test]
fn the_lines_of_a_hidden_text_are_forgotten() {
    let s = english();
    let mut t = window(SENTENCE);
    let lines = shown(&mut t, (300, 160), 1, &s);
    assert_eq!(t.texts.borrow().wrapped(), [2]);
    t.show(TEXT, false).unwrap();
    assert_eq!(shown(&mut t, (300, 160), 1, &s), [""; 0]);
    assert_eq!(t.nodes[&4].rect.y, 0);
    assert_eq!(t.texts.borrow().wrapped(), [0; 0]);
    t.show(TEXT, true).unwrap();
    assert_eq!(shown(&mut t, (300, 160), 1, &s), lines);
    t.remove(TEXT).unwrap();
    shown(&mut t, (300, 160), 1, &s);
    assert_eq!(t.texts.borrow().wrapped(), [0; 0]);
}
/// As when the app's next window has an error. The old one goes on.
#[test]
fn a_refused_window_leaves_the_text_of_the_old_one() {
    let s = english();
    let mut t = window(SENTENCE);
    let lines = shown(&mut t, (300, 160), 1, &s);
    drop(next(&mut t, "Something else"));
    super::paint(&t, &s, 1, true);
    let mut drawn = t.drawn();
    drawn.retain(|text| text != "Next");
    assert_eq!(drawn, lines);
}
/// An address that just fits on a line gets one of its own. In less width it is broken, and the text
/// can be lower. So what fits beside a bar may need one without.
#[test]
fn an_address_makes_no_bar_come_and_go() {
    let (mut lower, address) = (0, "see http://sumi.example/docs/kami/long-windows now ");
    for s in [english(), arabic()] {
        for count in 1..4 {
            let mut t = window(&address.repeat(count));
            for w in 60..400 {
                t.layout(w, 2_000, 1, &s).unwrap();
                let below = |t: &Tree| t.nodes[&4].rect.y as u32 + t.nodes[&4].rect.h;
                let high = below(&t);
                t.layout(w - 14, 2_000, 1, &s).unwrap();
                let beside = below(&t);
                for h in [high - 1, high, beside - 1, beside] {
                    t.layout(w, h, 1, &s).unwrap();
                    let area = &t.nodes[&2];
                    assert_eq!(area.has_bar(), area.overflow > 0, "{w} x {h}");
                    assert_eq!(area.has_bar(), h < beside, "{w} x {h}");
                    let end = below(&t).saturating_sub(h);
                    assert_eq!(area.overflow, end, "{w} x {h}");
                }
                lower += u32::from(beside < high)
            }
        }
    }
    assert!(lower > 50, "{lower}")
}
