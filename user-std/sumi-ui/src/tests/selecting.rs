use super::{
    scrolling::{arabic, english},
    *,
};
use crate::flow::LIMIT;
use unicode_segmentation::UnicodeSegmentation;

const TEXT: Id = 3;
const ODD: &str = "Two e\u{301}toiles, 墨在纸上, \u{1f469}\u{200d}\u{1f52c} \u{1f1f3}\u{1f1f1} and \u{1}\u{202e}odd.\n\n\
                   שלום עולם مرحبا بالعالم o\u{308}\u{323}\r\nLast  line   ";

fn window(text: &str) -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Scroll).grow(1)).unwrap();
    t.add(2, Node::new(TEXT, Kind::Paragraph).text(text.into()))
        .unwrap();
    t.add(1, Node::new(4, Kind::Field).label("Field")).unwrap();
    t
}
fn next(old: &mut Tree, mut t: Tree) -> Tree {
    t.retain_controls(old);
    t.adopt(old);
    t
}
fn show(t: &mut Tree, (w, h): (u32, u32), scale: u8, s: &Snapshot) -> Vec<u32> {
    t.layout(w, h, scale, s).unwrap();
    super::paint(t, s, scale, true)
}
/// One press and its release.
fn press(t: &mut Tree, x: i32, y: i32, extend: bool, word: bool) {
    let on = t.text_at(TEXT, x, y);
    t.press_on(TEXT, x, y);
    if let Some(on) = on {
        t.press_text(TEXT, &on, extend, word)
    }
}
fn selected(t: &Tree) -> &str {
    t.selection(TEXT).unwrap_or_default()
}
fn letters(text: &str) -> BTreeSet<usize> {
    let starts = text.grapheme_indices(true).map(|(at, _)| at);
    starts.chain([text.len()]).collect()
}
/// As a pixel of a picture has it.
fn color(rgb: sumi_gfx::appearance::Rgb) -> u32 {
    let mut pixel = [0];
    let format = sumi_gfx::Format::Opaque;
    let mut c = sumi_gfx::Canvas::new(&mut pixel, 1, 1, 1, 1, format).unwrap();
    c.fill(Rect::new(0, 0, 1, 1), sumi_gfx::Color::rgb(rgb));
    pixel[0]
}
/// In pixels of the screen.
fn width(text: &str, s: &Snapshot, scale: u8) -> u32 {
    use sumi_gfx::text::{Face, layout};
    let line = layout(text, Face::Ui, s.theme.ui_size, scale);
    line.unwrap().width()
}

#[test]
fn no_letter_is_cut_wherever_a_drag_goes() {
    let whole = letters(ODD);
    for s in [english(), arabic()] {
        for (w, scale) in [(300, 1), (140, 1), (140, 2)] {
            let mut t = window(ODD);
            show(&mut t, (w, 160), scale, &s);
            let mut ends = BTreeSet::new();
            for y in (0..130).step_by(5) {
                for x in -3..=w as i32 {
                    let place = t.nodes[&TEXT].clip;
                    if !contains(place, x, y) {
                        // Beside the text the nearest letter counts.
                        press(&mut t, 1, 1, false, false);
                    } else {
                        press(&mut t, x, y, false, false)
                    }
                    assert_eq!(selected(&t), "");
                    let start = t.nodes[&TEXT].selected.unwrap().range().start;
                    t.drag_text(x, y);
                    let range = t.nodes[&TEXT].selected.unwrap().range();
                    assert!(whole.contains(&range.start) && whole.contains(&range.end));
                    ends.extend([start, range.start, range.end]);
                    t.release_on(Some(TEXT), x, y);
                    assert_eq!(t.marking(), None);
                    t.layout(w, 160, scale, &s).unwrap()
                }
            }
            // Of the spaces behind a line, only the start can be pressed.
            let behind = |at: &&usize| ODD[..**at].ends_with(' ') && !ODD[**at..].starts_with(' ');
            let missing: Vec<_> = whole.difference(&ends).filter(|at| !behind(at)).collect();
            let spaces = |at: &&&usize| !ODD[***at..].starts_with([' ', '\r', '\n']);
            assert_eq!(missing.iter().filter(spaces).count(), 0, "{missing:?}");
        }
    }
}
/// The keys come by every letter, forwards and back, and the lines keep the column.
#[test]
fn keys_come_by_every_letter() {
    for s in [english(), arabic()] {
        let mut t = window(ODD);
        show(&mut t, (140, 160), 1, &s);
        t.focus(TEXT).unwrap();
        t.select_by(Toward::Left, false);
        let mut at = Vec::new();
        for &end in &letters(ODD) {
            assert_eq!(selected(&t), &ODD[..end]);
            at.push(end);
            t.select_by(Toward::Right, true);
        }
        for end in at.into_iter().rev() {
            assert_eq!(selected(&t), &ODD[..end]);
            t.select_by(Toward::Left, true);
        }
        for to in [Toward::PageDown, Toward::Down] {
            t.select_by(to, true);
            for _ in 0..20 {
                t.select_by(Toward::Down, true);
            }
            assert_eq!(selected(&t), ODD);
            for _ in 0..20 {
                t.select_by(Toward::Up, true);
            }
            assert_eq!(selected(&t), "")
        }
    }
    let text = "a long line\nb\nanother one";
    let s = english();
    let mut t = window(text);
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    t.select_by(Toward::Left, false);
    t.select_by(Toward::End, true);
    assert_eq!(selected(&t), "a long line");
    t.select_by(Toward::Down, true);
    assert_eq!(selected(&t), "a long line\nb");
    t.select_by(Toward::Down, true);
    assert!(selected(&t).len() > "a long line\nb\nanoth".len());
    // The arrows alone go to an end of what is selected, and from there on.
    t.select_by(Toward::Left, false);
    t.select_by(Toward::Right, true);
    assert_eq!(selected(&t), "a");
    t.select_by(Toward::Right, false);
    t.select_by(Toward::Right, true);
    assert_eq!(selected(&t), " ");
}
#[test]
fn a_double_click_selects_a_word_and_a_drag_from_there_more_of_them() {
    let s = english();
    let text = "Don't pay 1,042.50 now, 墨在\n(www.sumi.example)";
    let mut t = window(text);
    show(&mut t, (400, 160), 1, &s);
    let high = t.nodes[&TEXT].line_height as i32;
    let point = |at: usize| {
        let line = text[..at].rfind('\n').map_or(0, |end| end + 1);
        let drawn = |part: &str| {
            let face = sumi_gfx::text::Face::Ui;
            sumi_gfx::text::layout(part, face, s.theme.ui_size, 1)
                .unwrap()
                .width() as i32
        };
        (
            drawn(&text[line..at]) + 1,
            if line > 0 { high + 2 } else { 2 },
        )
    };
    for (on, word) in [
        ("on't", "Don't"),
        ("042", "1,042.50"),
        ("now", "now"),
        (", ", ","),
        ("在", "在"),
        ("sumi", "www.sumi.example"),
    ] {
        let (x, y) = point(text.find(on).unwrap());
        press(&mut t, x, y, false, true);
        assert_eq!(selected(&t), word);
        // A hand that shakes changes nothing.
        t.drag_text(x + 1, y);
        assert_eq!(selected(&t), word)
    }
    let ((x, y), (left, _), (right, _)) = (point(6), point(1), point(19));
    press(&mut t, x, y, false, true);
    assert_eq!(selected(&t), "pay");
    t.drag_text(left, y);
    assert_eq!(selected(&t), "Don't pay");
    t.drag_text(right, y);
    assert_eq!(selected(&t), "pay 1,042.50 now");
    // Behind the end of a line it is the last word, and in an empty text none.
    press(&mut t, 390, y, false, true);
    assert_eq!(selected(&t), "在");
}
/// The `…` stands for all the rest, as in a field.
#[test]
fn all_of_a_text_that_is_too_long_can_be_selected() {
    let s = english();
    let text = "Words and more. ".repeat(LIMIT / 16) + "The rest.";
    let mut t = window(&text);
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    assert!(t.select_text(TEXT));
    assert_eq!(selected(&t), text);
    t.select_by(Toward::Left, true);
    assert_eq!(selected(&t).len(), LIMIT);
    t.select_by(Toward::Left, true);
    assert_eq!(selected(&t).len(), LIMIT - 1);
    for _ in 0..3 {
        t.select_by(Toward::Right, true);
    }
    assert_eq!(selected(&t), text);
    // The end of the line of the `…` is the end of all.
    t.select_by(Toward::End, true);
    assert_eq!(selected(&t), text);
    // By the mouse.
    show(&mut t, (300, 160), 1, &s);
    let last = t.nodes[&TEXT].clip;
    let y = last.y + last.h as i32 - 2;
    press(&mut t, 1, y, false, false);
    t.drag_text(200, y);
    assert_eq!(selected(&t), "The rest.");
    press(&mut t, 2, y, false, true);
    assert_eq!(selected(&t), "The rest.");
    // More comes, that nobody sees.
    let more = text.clone() + " And more.";
    let mut t = next(&mut t, window(&more));
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(selected(&t), "The rest.");
}
/// A text that only gets longer keeps its selection, also if what comes belongs to the last letter.
#[test]
fn a_selection_follows_its_letters() {
    let s = english();
    for (before, now, left) in [
        ("cafe", "cafe and more", Some("cafe")),
        ("cafe", "cafe\u{301}", Some("cafe\u{301}")),
        (
            "\u{1f1f3}",
            "\u{1f1f3}\u{1f1f1}",
            Some("\u{1f1f3}\u{1f1f1}"),
        ),
        ("a\r", "a\r\nb", Some("a\r\n")),
        ("cafe", "caf\u{e9}", None),
        ("cafe", "caf", None),
        ("cafe", " cafe", None),
        ("cafe", "", None),
    ] {
        let mut t = window(before);
        show(&mut t, (300, 160), 1, &s);
        t.select_text(TEXT);
        let mut t = next(&mut t, window(now));
        assert_eq!(t.selection(TEXT), left, "{now:?}");
        show(&mut t, (300, 160), 1, &s);
    }
    // Also from the end to the start.
    let mut t = window("cafe");
    show(&mut t, (300, 160), 1, &s);
    press(&mut t, 290, 2, false, false);
    t.drag_text(0, 2);
    let mut t = next(&mut t, window("cafe\u{301} noir"));
    assert_eq!(selected(&t), "cafe\u{301}");
    show(&mut t, (300, 160), 1, &s);
    // What stands behind it may change.
    let mut t = window("cafe noir");
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    t.select_by(Toward::Left, false);
    t.select_by(Toward::Right, true);
    let t = next(&mut t, window("coffee"));
    assert_eq!(selected(&t), "c")
}
#[test]
fn a_press_is_for_the_letters_on_the_screen() {
    let s = english();
    let size = (300, 160);
    let text = "One line\nAnother line\nThe last";
    let mut t = window(text);
    show(&mut t, size, 1, &s);
    t.picture_sent();
    t.picture_ended(true);
    let high = t.nodes[&TEXT].line_height as i32;
    // Another picture is on its way, with a line more above. Nobody sees it.
    let mut t = next(&mut t, window("New\nOne line\nAnother line\nThe last"));
    show(&mut t, size, 1, &s);
    t.picture_sent();
    let at_line = |t: &mut Tree, line: i32| {
        t.nodes.get_mut(&TEXT).unwrap().selected = None;
        press(t, 1, line * high + 2, false, true);
        selected(t).to_owned()
    };
    // None of its lines is where it was, so all of it would be a guess.
    assert_eq!([0, 1, 2].map(|line| at_line(&mut t, line)), ["", "", ""]);
    // If the new line stands below, all stay where they were.
    let mut t = window(text);
    show(&mut t, size, 1, &s);
    t.picture_sent();
    t.picture_ended(true);
    let mut t = next(&mut t, window("One line\nOther words\nThe last"));
    assert!(t.text_at(TEXT, 1, 2).is_none(), "nothing has a place yet");
    show(&mut t, size, 1, &s);
    assert_eq!(at_line(&mut t, 0), "One");
    assert_eq!(at_line(&mut t, 1), "");
    // A picture that was dropped can have come on screen. What both show counts.
    t.picture_sent();
    t.picture_ended(false);
    assert_eq!(at_line(&mut t, 0), "One");
    assert_eq!(at_line(&mut t, 1), "");
    let on = t.text_at(TEXT, 1, 5 * high);
    assert!(on.is_none(), "nothing is certain below");
    show(&mut t, size, 1, &s);
    t.picture_sent();
    t.picture_ended(true);
    assert_eq!(at_line(&mut t, 1), "Other");
}
#[test]
fn a_private_or_an_empty_text_gives_nothing() {
    let s = english();
    let text = || Node::new(TEXT, Kind::Paragraph).text("margin 41".into());
    for (what, part) in [
        ("private", text().private(true)),
        ("empty", text().text("".into())),
        ("kept by the app", text().selects(false)),
        ("in a private part", text()),
    ] {
        let mut t = Tree::new(1, Kind::Column).unwrap();
        let around = Node::new(2, Kind::Column).private(what == "in a private part");
        t.add(1, around).unwrap();
        t.add(2, part).unwrap();
        t.add(1, Node::new(4, Kind::Field)).unwrap();
        show(&mut t, (300, 160), 1, &s);
        t.focus(4).unwrap();
        assert!(t.text_at(TEXT, 2, 2).is_none(), "{what}");
        press(&mut t, 2, 2, false, false);
        t.drag_text(90, 2);
        t.release(90, 2);
        assert_eq!(
            (t.focused(), t.focus(TEXT)),
            (Some(4), Err(Error::Inactive))
        );
        assert!(!t.select_text(TEXT) && !t.select_by(Toward::Down, true));
        assert_eq!((t.selection(TEXT), t.selected_range(TEXT)), (None, None));
    }
    // What was selected before the app said so is gone.
    let mut t = window("margin 41");
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    t.select_text(TEXT);
    let mut new = window("margin 41");
    new.nodes.get_mut(&2).unwrap().private = true;
    let t = next(&mut t, new);
    assert_eq!((t.selection(TEXT), t.focused()), (None, None));
}
/// Who clicked a text to scroll goes on with the keys when that text is gone.
#[test]
fn the_keys_go_on_when_a_text_with_the_focus_is_gone() {
    let s = english();
    let with = |text: &str| {
        let mut t = window(text);
        for id in 10..40 {
            t.add(2, Node::new(id, Kind::Label).label("Row")).unwrap()
        }
        t
    };
    let mut t = with("Loading");
    show(&mut t, (300, 160), 1, &s);
    t.press(2, 2);
    assert_eq!(t.focused(), Some(TEXT));
    let mut t = next(&mut t, with(""));
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), Some(2));
    assert!(t.step(Step::Pages(1)));
    // Without an area it goes back to where it was.
    let mut t = window("Loading");
    show(&mut t, (300, 160), 1, &s);
    t.focus(4).unwrap();
    t.press(2, 2);
    assert_eq!(t.focused(), Some(TEXT));
    let t = next(&mut t, window(""));
    assert_eq!(t.focused(), Some(4));
}
/// The area around a gone text has the old bar until the next layout.
#[test]
fn the_keys_pass_an_area_that_loses_its_bar() {
    const OTHER: Id = 5;
    let s = english();
    let long = "One\n".repeat(60);
    // An area with a text and rows, a field and another long text.
    let tree = |text: &str, rows: Id| {
        let mut t = window(text);
        for id in 10..10 + rows {
            t.add(2, Node::new(id, Kind::Label).label("Row")).unwrap()
        }
        t.add(1, Node::new(OTHER, Kind::Paragraph).text("Two".into()))
            .unwrap();
        t
    };
    let on_text = |field: bool, rows| {
        let mut t = tree(&long, rows);
        show(&mut t, (300, 160), 1, &s);
        if field {
            t.focus(4).unwrap()
        }
        t.press_on(TEXT, 2, 2);
        assert_eq!(t.focused(), Some(TEXT));
        t
    };
    let mut t = next(&mut on_text(true, 0), tree("", 0));
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), Some(4));
    // Without a last place there is none.
    let mut t = next(&mut on_text(false, 0), tree("", 0));
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), None);
    // The bar goes later: in a larger window, with the rows, or with all of the area.
    let after = |t: &mut Tree| {
        let mut t = next(t, tree("", 40));
        show(&mut t, (300, 160), 1, &s);
        assert_eq!(t.focused(), Some(2));
        t
    };
    let mut t = after(&mut on_text(true, 40));
    show(&mut t, (300, 2_000), 1, &s);
    assert_eq!(t.focused(), Some(4));
    let mut t = next(&mut after(&mut on_text(true, 40)), tree("", 0));
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), Some(4));
    let mut without = Tree::new(1, Kind::Column).unwrap();
    without.add(1, Node::new(4, Kind::Field)).unwrap();
    let t = next(&mut after(&mut on_text(true, 40)), without);
    assert_eq!(t.focused(), Some(4));
    // The text goes with its area at once.
    let mut without = Tree::new(1, Kind::Column).unwrap();
    without.add(1, Node::new(4, Kind::Field)).unwrap();
    let t = next(&mut on_text(true, 40), without);
    assert_eq!(t.focused(), Some(4));
    // The field can be gone too by the time that the bar goes.
    let mut t = after(&mut on_text(true, 40));
    t.remove(4).unwrap();
    show(&mut t, (300, 2_000), 1, &s);
    assert_eq!(t.focused(), None);
    // If the field is gone with the text, nothing has the focus, and it is no last place later either.
    let mut new = tree("", 0);
    new.nodes.get_mut(&4).unwrap().enabled = false;
    let mut t = next(&mut on_text(true, 0), new);
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), None);
    let mut without = Tree::new(1, Kind::Column).unwrap();
    without.add(1, Node::new(7, Kind::Label)).unwrap();
    let mut t = next(&mut on_text(true, 0), without);
    assert_eq!(t.focused(), None);
    let mut t = next(&mut t, tree(&long, 0));
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    let mut t = next(&mut t, tree("", 0));
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), None);
    // Nor if the field was only off while the keys had no place to go to.
    let mut new = tree("", 0);
    new.nodes.get_mut(&4).unwrap().enabled = false;
    let mut t = next(&mut after(&mut on_text(true, 40)), new);
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), None);
    let mut t = next(&mut t, tree(&long, 0));
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    let mut t = next(&mut t, tree("", 0));
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), None);
    // Another text after the first one is no new place to go back to.
    let mut t = after(&mut on_text(true, 40));
    t.focus(OTHER).unwrap();
    let mut new = tree("", 0);
    new.nodes.get_mut(&OTHER).unwrap().text = Some("".into());
    let mut t = next(&mut t, new);
    show(&mut t, (300, 160), 1, &s);
    assert_eq!(t.focused(), Some(4));
    // Who goes to the area does not want to be in the field again.
    let mut t = after(&mut on_text(true, 40));
    t.focus(2).unwrap();
    show(&mut t, (300, 2_000), 1, &s);
    assert_eq!(t.focused(), None);
}
/// Only a text gives the keys to the area around it. A button that goes takes them along, as Return
/// or a letter would be for something else then.
#[test]
fn the_keys_of_anything_but_a_text_go_with_it() {
    const BUTTON: Id = 6;
    let s = english();
    let tree = |button: bool| {
        let mut t = window(&"One\n".repeat(60));
        if button {
            t.add(2, Node::new(BUTTON, Kind::Button).label("Delete all"))
                .unwrap()
        }
        t
    };
    for text_before in [false, true] {
        let mut t = tree(true);
        show(&mut t, (300, 160), 1, &s);
        t.focus(4).unwrap();
        if text_before {
            t.press_on(TEXT, 2, 2);
            assert_eq!(t.focused(), Some(TEXT));
        }
        t.focus(BUTTON).unwrap();
        let mut t = next(&mut t, tree(false));
        assert_eq!(t.focused(), None);
        show(&mut t, (300, 160), 1, &s);
        assert_eq!(t.focused(), None);
    }
}
/// The way to the text does not matter: what counts is where the person was just before it.
#[test]
fn the_keys_go_back_to_where_the_person_was_last() {
    const DELETE: Id = 5;
    const FIELD: Id = 4;
    let s = english();
    let tree = |text: bool| {
        let mut t = Tree::new(1, Kind::Column).unwrap();
        t.add(1, Node::new(DELETE, Kind::Button).label("Delete all"))
            .unwrap();
        t.add(1, Node::new(FIELD, Kind::Field)).unwrap();
        // Longer than the window, so Tab stops at it.
        let long = "One\n".repeat(20);
        if text {
            t.add(1, Node::new(TEXT, Kind::Paragraph).text(long.into()))
                .unwrap()
        }
        t
    };
    type Way = fn(&mut Tree);
    let ways: [(&str, Way); 4] = [
        ("a click", |t| t.press_on(TEXT, 2, 60)),
        ("a menu", |t| {
            let on = t.text_at(TEXT, 2, 60).unwrap();
            t.menu_on_text(TEXT, &on).unwrap()
        }),
        ("the app", |t| t.focus(TEXT).unwrap()),
        ("Tab", |t| assert_eq!(t.traverse(false), Some(TEXT))),
    ];
    for (way, to_text) in ways {
        for clicked_before in [false, true] {
            let mut t = tree(true);
            show(&mut t, (300, 160), 1, &s);
            if clicked_before {
                t.focus(DELETE).unwrap();
                t.press_on(TEXT, 2, 60);
            }
            t.focus(FIELD).unwrap();
            to_text(&mut t);
            assert_eq!(t.focused(), Some(TEXT), "{way}");
            // Nothing new if it is the same text again.
            t.focus(TEXT).unwrap();
            // A change that leaves the text there comes first.
            let mut t = next(&mut t, tree(true));
            show(&mut t, (300, 160), 1, &s);
            let t = next(&mut t, tree(false));
            assert_eq!(t.focused(), Some(FIELD), "{way}, {clicked_before}");
        }
        // Nothing had the focus before it, so nothing has it after it.
        let mut t = tree(true);
        show(&mut t, (300, 160), 1, &s);
        t.focus(DELETE).unwrap();
        t.press_on(TEXT, 2, 60);
        t.enable(TEXT, false).unwrap();
        t.enable(TEXT, true).unwrap();
        assert_eq!(t.focused(), None);
        if way != "Tab" {
            to_text(&mut t);
            assert_eq!(next(&mut t, tree(false)).focused(), None, "{way}");
        }
    }
}
#[test]
fn what_is_selected_is_seen() {
    let s = english();
    let size = (300, 160);
    // As `paint` has it.
    let w = size.0 as usize + 1;
    let mut t = window("One\n\nThree");
    let (focused, other) = (color(s.theme.inactive), color(s.theme.pressed));
    show(&mut t, size, 1, &s);
    t.focus(TEXT).unwrap();
    let high = t.nodes[&TEXT].line_height as usize;
    let rows = |pixels: &[u32], color| {
        [0, 1, 2, 3].map(|line| {
            let line = &pixels[line * high * w..(line + 1) * high * w];
            line.iter().filter(|p| **p == color).count()
        })
    };
    assert_eq!(rows(&show(&mut t, size, 1, &s), focused), [0; 4]);
    t.select_text(TEXT);
    // The empty line shows that it is selected too.
    let some = rows(&show(&mut t, size, 1, &s), focused);
    assert!(
        some[0] > 100 && some[1] >= 3 * high && some[2] > 100 && some[3] == 0,
        "{some:?} {high}"
    );
    t.focus(4).unwrap();
    let pixels = show(&mut t, size, 1, &s);
    let grey = rows(&pixels, other);
    assert!(grey[0] > 100 && grey[1] >= 3 * high && grey[2] > 100);
    // An edge of a letter can have any colour.
    assert!(rows(&pixels, focused).iter().all(|count| *count < 10));
    // The caret stands where the keys go on, only with the focus.
    t.focus(TEXT).unwrap();
    t.select_by(Toward::Left, false);
    t.select_by(Toward::End, false);
    let ink = color(s.theme.ink);
    let one = sumi_gfx::text::layout("One", sumi_gfx::text::Face::Ui, s.theme.ui_size, 1).unwrap();
    let end = |pixels: &[u32]| {
        let column = (2..high).filter(|y| pixels[y * w + one.width() as usize] == ink);
        column.count()
    };
    assert_eq!(end(&show(&mut t, size, 1, &s)), high - 2);
    t.focus(4).unwrap();
    assert_eq!(end(&show(&mut t, size, 1, &s)), 0);
}
/// Neither a move of the pointer nor a key lays out more than a line.
#[test]
fn selecting_costs_no_layout() {
    let s = english();
    let text =
        "The assistant answers with a text, and nobody knows how long it gets. ".repeat(LIMIT / 70);
    let mut t = window(&text);
    show(&mut t, (300, 160), 1, &s);
    t.take_work();
    press(&mut t, 50, 3, false, false);
    for step in 0..100 {
        t.drag_text(step, step);
        show(&mut t, (300, 160), 1, &s);
    }
    let work = t.take_work();
    assert_eq!((work.measured, work.arranged), (0, 0));
    assert!(selected(&t).len() > 100);
    for _ in 0..50 {
        t.select_by(Toward::Down, true);
        show(&mut t, (300, 160), 1, &s);
        assert!(t.take_work().measured <= 2)
    }
}
/// The paragraph can end anywhere in its area, and the pointer can be anywhere outside.
#[test]
fn a_drag_out_of_the_view_scrolls() {
    let s = english();
    let line = |n| format!("Order {n}\n");
    let text: String = (0..200).map(line).collect();
    let mut t = window(&text);
    let size = (300, 160);
    show(&mut t, size, 1, &s);
    press(&mut t, 0, 2, false, false);
    let view = t.nodes[&2].clip.h as i32;
    let mut lines = 0;
    for step in 0..10 {
        t.drag_text(0, view);
        show(&mut t, size, 1, &s);
        let now = selected(&t).lines().count();
        assert!(
            now > lines && (step == 0 || now <= lines + 2),
            "{lines} {now}"
        );
        lines = now
    }
    // Moves without a picture between them go no further.
    t.drag_text(0, view + 1);
    let once = selected(&t).len();
    for _ in 0..5 {
        t.drag_text(0, view + 1)
    }
    assert_eq!(selected(&t).len(), once);
    show(&mut t, size, 1, &s);
    // Further away it goes faster.
    t.drag_text(0, view + 500);
    show(&mut t, size, 1, &s);
    assert!(selected(&t).lines().count() > lines + 20);
    for at in [i32::MAX, i32::MIN] {
        t.drag_text(at, at);
        show(&mut t, size, 1, &s);
        let all = if at > 0 { &*text } else { "" };
        assert_eq!(selected(&t), all);
        assert_eq!(t.nodes[&2].scroll > 0, at > 0);
    }
}
/// The focus stays on a text that is scrolled away, so its keys still have to do something.
#[test]
fn keys_select_in_a_text_that_is_out_of_view() {
    let s = english();
    let size = (300, 160);
    for placed in [false, true] {
        let mut t = window("One\nTwo");
        for id in 10..60 {
            t.add(2, Node::new(id, Kind::Label).label("Row")).unwrap()
        }
        show(&mut t, size, 1, &s);
        t.focus(TEXT).unwrap();
        if placed {
            t.select_by(Toward::Left, false);
            t.select_by(Toward::Down, false);
        }
        t.scroll(2, 1 << 20).unwrap();
        show(&mut t, size, 1, &s);
        assert_eq!(t.nodes[&TEXT].clip.h, 0);
        assert!(t.select_by(Toward::Right, true));
        assert_eq!(selected(&t), if placed { "T" } else { "O" });
        // What the key did is seen.
        show(&mut t, size, 1, &s);
        assert!(t.nodes[&TEXT].clip.h > 0)
    }
}
/// What stands behind a dialog can be read, but a press there is for nothing.
#[test]
fn no_text_behind_a_dialog_is_selected() {
    let s = english();
    let mut t = window("One\nTwo");
    t.add(1, Node::new(5, Kind::Dialog)).unwrap();
    t.add(5, Node::new(6, Kind::Paragraph).text("Sure?".into()))
        .unwrap();
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    t.select_text(TEXT);
    let on = t.text_at(TEXT, 2, 2).unwrap();
    t.modal(Some(5)).unwrap();
    t.press_text(TEXT, &on, false, false);
    assert_eq!((t.marking(), selected(&t)), (None, "One\nTwo"));
    assert!(!t.select_text(TEXT));
    // In the dialog it is as elsewhere.
    t.focus(6).unwrap();
    assert!(t.select_text(6));
    assert_eq!(t.selection(6), Some("Sure?"));
}
/// The frame is beside the letters and not over them.
#[test]
fn a_text_with_the_focus_has_a_frame() {
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Label).label("Name")).unwrap();
    t.add(1, Node::new(TEXT, Kind::Paragraph).text("Words".into()))
        .unwrap();
    let size = (300, 160);
    let before = show(&mut t, size, 1, &s);
    let text = t.nodes[&TEXT].clip;
    t.focus(TEXT).unwrap();
    let after = show(&mut t, size, 1, &s);
    let changed: Vec<_> = (0..before.len())
        .filter(|i| before[*i] != after[*i])
        .collect();
    assert!(changed.len() > 300);
    let inside = |i: &&usize| contains(text, (**i % 301) as i32, (**i / 301) as i32);
    let inside = changed.iter().filter(inside).count();
    // At the edges of the window there is no room beside it.
    assert!(inside <= 2 * text.h as usize, "{inside} {text:?}");
}
fn wide(text: &str, s: &Snapshot) -> i32 {
    let line = sumi_gfx::text::layout(text, sumi_gfx::text::Face::Ui, s.theme.ui_size, 1);
    line.unwrap().width() as i32
}
/// The nearer side of a letter counts, also of one that is shown as another one.
#[test]
fn a_press_is_between_the_nearest_letters() {
    let s = english();
    let mut t = window("W\u{1}W");
    show(&mut t, (300, 160), 1, &s);
    let first = wide("W", &s);
    let second = wide("W\u{fffd}", &s);
    for (x, at) in [
        (0, 0),
        (first / 2 - 1, 0),
        (first / 2 + 2, 1),
        (first + 1, 1),
        ((first + second) / 2 + 2, 2),
        (second + 1, 2),
        (299, 3),
    ] {
        press(&mut t, x, 2, false, false);
        assert_eq!(t.nodes[&TEXT].selected.unwrap().range(), at..at, "{x}");
    }
}
/// Up and Down keep to the place in the window and not to the number of letters.
#[test]
fn a_line_with_odd_characters_keeps_the_column() {
    let s = english();
    let mut t = window("\u{1}\u{1}\u{1}\u{1}\niiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii");
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    t.select_by(Toward::Left, false);
    t.select_by(Toward::End, false);
    t.select_by(Toward::Down, false);
    let at = t.nodes[&TEXT].selected.unwrap().range().end - 5;
    let (odd, letters) = (wide(&"\u{fffd}".repeat(4), &s), wide(&"i".repeat(at), &s));
    assert!((odd - letters).abs() <= wide("i", &s), "{odd} {letters}");
}
#[test]
fn a_page_is_as_long_as_the_view() {
    let s = english();
    let text: String = (100..300).map(|n| format!("Line {n}\n")).collect();
    let mut t = window(&text);
    show(&mut t, (300, 160), 1, &s);
    let high = t.nodes[&TEXT].line_height as i32;
    // The first line is cut off, so the keys begin at the second one.
    t.scroll(2, high / 2).unwrap();
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    t.select_by(Toward::PageDown, true);
    let view = t.nodes[&2].clip.h as i32;
    assert!(selected(&t).starts_with("Line 101"));
    assert_eq!(selected(&t).lines().count() as i32, view / high - 1);
    t.select_by(Toward::PageUp, true);
    assert_eq!(selected(&t), "");
}
/// A drag ends with what it is in, and with the button wherever that goes up.
#[test]
fn a_drag_ends_with_its_text_and_its_button() {
    let s = english();
    let size = (300, 160);
    let held = || {
        let mut t = window("One\nTwo");
        show(&mut t, size, 1, &s);
        press(&mut t, 0, 2, false, false);
        t.drag_text(290, 2);
        assert_eq!((t.marking(), selected(&t)), (Some(TEXT), "One"));
        t
    };
    // More at the end does not end it.
    let mut t = next(&mut held(), window("One\nTwo\nThree"));
    show(&mut t, size, 1, &s);
    assert_eq!(t.marking(), Some(TEXT));
    let mut t = next(&mut held(), window("Other\nTwo"));
    show(&mut t, size, 1, &s);
    t.drag_text(290, 2);
    assert_eq!((t.marking(), selected(&t)), (None, ""));
    let mut t = held();
    t.remove(TEXT).unwrap();
    assert_eq!(t.marking(), None);
    t.drag_text(1, 1);
    // The press is lost, as when the element stands for something else.
    let mut t = held();
    t.pressed = None;
    t.release_on(None, 500, 500);
    assert_eq!(t.marking(), None);
}
#[test]
fn a_selection_has_to_be_painted() {
    let s = english();
    let mut t = window("One\nTwo");
    show(&mut t, (300, 160), 1, &s);
    t.focus(TEXT).unwrap();
    t.take_damage();
    t.select_text(TEXT);
    let text = t.nodes[&TEXT].clip;
    let damage = t.take_damage().unwrap();
    assert_eq!(clip(damage, text), text);
    t.select_text(TEXT);
    assert_eq!(t.take_damage(), None);
}
/// The way back is to what had the focus before the first text of several.
#[test]
fn the_focus_goes_back_over_several_texts() {
    let s = english();
    let window = |texts: [&str; 2]| {
        let mut t = Tree::new(1, Kind::Column).unwrap();
        t.add(1, Node::new(4, Kind::Field)).unwrap();
        for (id, text) in [(5, texts[0]), (6, texts[1])] {
            t.add(1, Node::new(id, Kind::Paragraph).text(text.into()))
                .unwrap()
        }
        t
    };
    let mut t = window(["One", "Two"]);
    show(&mut t, (300, 160), 1, &s);
    t.focus(4).unwrap();
    for id in [5, 6] {
        let place = t.nodes[&id].clip;
        t.press_on(id, place.x + 1, place.y + 1);
        assert_eq!(t.focused(), Some(id));
    }
    let t = next(&mut t, window(["", ""]));
    assert_eq!(t.focused(), Some(4));
}
/// A text beside a higher one is as high as its row. Below its last line is still that line.
#[test]
fn the_room_below_a_text_is_for_its_last_line() {
    let s = english();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Row)).unwrap();
    t.add(2, Node::new(TEXT, Kind::Paragraph).text("One\nTwo".into()))
        .unwrap();
    t.add(2, Node::new(4, Kind::Canvas).min(40, 100)).unwrap();
    show(&mut t, (300, 160), 1, &s);
    let place = t.nodes[&TEXT].clip;
    assert!(place.h > 3 * t.nodes[&TEXT].line_height);
    press(&mut t, 0, 2, false, false);
    t.drag_text(wide("Tw", &s), place.h as i32 - 2);
    assert_eq!(selected(&t), "One\nTw");
    // Beside the text there is none of it.
    for (x, y) in [(-1, 2), (place.w as i32, 2), (2, place.h as i32)] {
        assert!(t.text_at(TEXT, x, y).is_none())
    }
}
/// What the `…` stood for can be there by now, or be another part.
#[test]
fn a_press_on_the_rest_is_for_the_same_rest() {
    let s = english();
    let text = "Words and more. ".repeat(LIMIT / 16) + "The rest.";
    let more = text.clone() + " And more.";
    // The limit is within a letter here, so the rest begins before it.
    let other = text[..LIMIT - 1].to_owned() + "é and more.";
    let short = text[..LIMIT - 5].to_owned();
    for (now, right) in [(&more, true), (&short, false), (&other, false)] {
        let mut t = window(&text);
        show(&mut t, (300, 160), 1, &s);
        t.scroll(2, 1 << 30).unwrap();
        show(&mut t, (300, 160), 1, &s);
        t.picture_sent();
        t.picture_ended(true);
        let view = t.nodes[&2].clip;
        let mut t = next(&mut t, window(now));
        show(&mut t, (300, 160), 1, &s);
        press(&mut t, 2, view.y + view.h as i32 - 2, false, true);
        let rest = if right { &now[LIMIT..] } else { "" };
        assert_eq!(selected(&t), rest);
    }
}
/// Between two lines of one word there is nothing, so the end of one is the start of the next. The end
/// of what is selected stays on the line where it was put.
#[test]
fn the_ends_of_a_line_stay_on_it_within_a_word() {
    // In Chinese a line can end behind any letter. The widths leave room for the frame of the focus.
    for (letter, wide) in [("m", 156), ("墨", 150)] {
        let text = letter.repeat(600);
        let s = english();
        let mut t = window(&text);
        let size = (wide, 160);
        show(&mut t, size, 1, &s);
        let lines: Vec<_> = {
            let flow = t.flow(TEXT, t.nodes[&TEXT].rect.w);
            (0..flow.len()).map(|at| flow.bytes(at).0).collect()
        };
        assert!(lines.len() > 3 && lines[0].end == lines[1].start);
        t.focus(TEXT).unwrap();
        t.select_by(Toward::Left, false);
        for extend in [true, false] {
            for _ in 0..3 {
                t.select_by(Toward::End, extend);
                assert_eq!(t.nodes[&TEXT].selected.unwrap().range().end, lines[0].end);
            }
            for _ in 0..3 {
                t.select_by(Toward::Home, extend);
                assert_eq!(t.nodes[&TEXT].selected.unwrap().range().end, 0);
            }
        }
        // Down and Up go by one line each, also at the end of it.
        t.select_by(Toward::End, false);
        for line in &lines[1..3] {
            t.select_by(Toward::Down, true);
            assert_eq!(selected(&t), &text[lines[0].end..line.end]);
        }
        t.select_by(Toward::Up, true);
        assert_eq!(selected(&t), &text[lines[1].clone()]);
        t.select_by(Toward::Home, true);
        assert_eq!(selected(&t), "");
        // From the start of a line these keys are for that line.
        t.select_by(Toward::End, true);
        assert_eq!(selected(&t), &text[lines[1].clone()]);
        // It is drawn at that end, not at the start of the next line.
        t.select_by(Toward::Down, false);
        t.select_by(Toward::End, false);
        let caret = t.nodes[&TEXT].selected.unwrap().range().end;
        let above = lines.iter().position(|line| line.end == caret).unwrap();
        let pixels = show(&mut t, size, 1, &s);
        let (high, ink) = (t.nodes[&TEXT].line_height as usize, color(s.theme.ink));
        let line = |at: usize, x: usize| {
            let mut rows = at * high..(at + 1) * high;
            rows.all(|y| pixels[y * 301 + x] == ink)
        };
        let end = width(&text[lines[above].clone()], &s, 1);
        assert!(end < wide - 3, "the frame of the focus is there");
        assert!(line(above, end as usize) && !line(above + 1, end as usize));
        // So does a drag to the right of a line, and the keys go on from there.
        let high = t.nodes[&TEXT].line_height as i32;
        press(&mut t, 1, 2, false, false);
        t.drag_text(wide as i32 - 1, high / 2);
        t.release_on(Some(TEXT), wide as i32 - 1, high / 2);
        t.select_by(Toward::End, true);
        assert_eq!(selected(&t), &text[lines[0].clone()]);
        t.select_by(Toward::Home, true);
        assert_eq!(selected(&t), "");
        if letter != "m" {
            // Each letter is a word there. The keys go on from the end of that one.
            press(&mut t, end as i32 - 2, high / 2, false, true);
            t.release_on(Some(TEXT), end as i32 - 2, high / 2);
            t.select_by(Toward::End, true);
            assert_eq!(selected(&t), letter);
        }
        // At the lower edge of the view, neither the end of the line nor what comes after it scrolls.
        let below = t.nodes[&2].clip.h as usize / high as usize;
        t.select_by(Toward::Home, false);
        for _ in 0..below {
            t.select_by(Toward::Down, false);
            show(&mut t, size, 1, &s);
        }
        let (at, scroll) = (t.nodes[&TEXT].selected.unwrap().range(), t.nodes[&2].scroll);
        assert_eq!(at, lines[below].start..lines[below].start);
        t.select_by(Toward::End, false);
        show(&mut t, size, 1, &s);
        assert_eq!(t.nodes[&2].scroll, scroll);
        t.select_by(Toward::Home, true);
        assert_eq!(selected(&t), &text[lines[below].clone()]);
    }
}
/// A point can be two pixels wide. What is marked ends with its letters all the same.
#[test]
fn the_marks_are_as_wide_as_the_letters_at_every_scale() {
    let s = english();
    let text = "One and more";
    let mut t = window(text);
    let mut odd = 0;
    for (scale, end) in (1..=2).flat_map(|scale| (1..=text.len()).map(move |end| (scale, end))) {
        show(&mut t, (300, 160), scale, &s);
        t.focus(TEXT).unwrap();
        t.select_by(Toward::PageUp, false);
        for _ in 0..end {
            t.select_by(Toward::Right, true);
        }
        let per = u32::from(scale);
        let wide = width(&text[..end], &s, scale);
        odd += wide % per;
        let wide = (wide.div_ceil(per) * per) as usize;
        // The key goes on right behind them.
        let pixels = show(&mut t, (300, 160), scale, &s);
        let (w, ink) = (301 * usize::from(scale), color(s.theme.ink));
        let caret = |x: usize| (30..40).all(|y| pixels[y / 3 * w + x] == ink);
        assert!(caret(wide) && !caret(wide - 1), "{scale}");
        // Above the letters there is only what is behind them, but for the frame of the focus.
        t.focus(4).unwrap();
        let pixels = show(&mut t, (300, 160), scale, &s);
        let marked = color(s.theme.pressed);
        let marked: Vec<_> = (0..w).filter(|x| pixels[*x] == marked).collect();
        assert_eq!(marked, Vec::from_iter(0..wide), "{scale} {end}");
    }
    // Half a point is a whole one then.
    assert!(odd > 0);
}
/// Only out of the view a drag scrolls. A line that is cut off at the edge stays where it is.
#[test]
fn a_drag_within_the_view_does_not_scroll() {
    let s = english();
    let mut t = window(&"Order 1042\n".repeat(40));
    let size = (300, 160);
    show(&mut t, size, 1, &s);
    t.nodes.get_mut(&2).unwrap().scroll = 5;
    t.invalidate(2);
    show(&mut t, size, 1, &s);
    let view = t.nodes[&2].clip.h as i32;
    assert_ne!((view + 5) % t.nodes[&TEXT].line_height as i32, 0);
    press(&mut t, 20, view / 2, false, false);
    for y in [0, view - 1] {
        t.drag_text(20, y);
        show(&mut t, size, 1, &s);
        assert!(!selected(&t).is_empty());
        assert_eq!(t.nodes[&2].scroll, 5, "{y}");
    }
}
/// In a scroll area the frame has room at the sides only. Above and below it would cover others.
#[test]
fn the_frame_of_a_text_stays_in_its_area() {
    let s = english();
    let size = (300, 160);
    for lines in [1, 40] {
        let mut t = Tree::new(1, Kind::Column).unwrap();
        let rows = [
            Node::new(5, Kind::Label).label("Above"),
            Node::new(2, Kind::Scroll).grow(1),
            Node::new(6, Kind::Label).label("Below"),
        ];
        t.nodes.get_mut(&1).unwrap().padding = 8;
        for row in rows {
            t.add(1, row).unwrap()
        }
        let text = "Order 1042\n".repeat(lines);
        let text = Node::new(TEXT, Kind::Paragraph).text(text.trim_end().into());
        t.add(2, text).unwrap();
        let before = show(&mut t, size, 1, &s);
        t.focus(TEXT).unwrap();
        let after = show(&mut t, size, 1, &s);
        let (area, text) = (t.nodes[&2].clip, t.nodes[&TEXT].clip);
        let changed = (0..before.len()).filter(|i| before[*i] != after[*i]);
        let changed: Vec<_> = changed
            .map(|i| ((i % 301) as i32, (i / 301) as i32))
            .collect();
        let (left, right) = (text.x, text.x + text.w as i32);
        // Outside of the letters at both sides.
        for side in [left - 2..left, right..right + 2] {
            assert!(changed.iter().any(|(x, _)| side.contains(x)), "{side:?}");
        }
        let down = area.y..area.y + area.h as i32;
        assert!(changed.iter().all(|(_, y)| down.contains(y)), "{lines}");
        // The end of a short text is not the end of the area.
        let below = changed.iter().any(|(_, y)| *y >= text.y + text.h as i32);
        assert_eq!(below, lines == 1);
    }
}
/// The desktop can drop the first picture although it was on the screen. A press is for its letters.
#[test]
fn a_press_on_a_dropped_first_picture_counts() {
    let s = english();
    let size = (300, 160);
    for ended in [false, true] {
        let mut t = window("One line\nAnother line");
        show(&mut t, size, 1, &s);
        t.picture_sent();
        // Input that has to wait is for what is on its way there.
        let waits = t.on_screen();
        if ended {
            t.picture_ended(false);
        }
        // The next picture has something else at that place, and nobody sees it yet.
        let mut t = next(&mut t, window("Another line\nOne line"));
        show(&mut t, size, 1, &s);
        if !ended {
            t.look_at(waits);
        }
        press(&mut t, 2, 2, false, true);
        assert_eq!(selected(&t), "", "{ended}");
        let mut t = next(&mut t, window("One line\nAnother line"));
        show(&mut t, size, 1, &s);
        press(&mut t, 2, 2, false, true);
        assert_eq!(selected(&t), "One", "{ended}");
    }
}
