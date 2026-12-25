use super::*;
use crate::{Direction, Edit};

/// A scroll area with a field and something that is higher than the window.
fn window(text: &str) -> Tree {
    let mut t = tree(
        (150, 90),
        [
            (1, Widget::new(2, Kind::Scroll).grow(1)),
            (2, Widget::new(3, Kind::Field).label("Note")),
            (2, Widget::new(4, Kind::Canvas).min(10, 1_000)),
        ],
    );
    t.set_value(3, text).unwrap();
    t
}
/// What is told of the text, and that the rest is counted. A sign says if something is missing before
/// it, and is not among what this returns.
fn told(t: &Tree) -> Option<String> {
    let s = described(t);
    s.check().unwrap();
    let field = node(&s, 3);
    let text = t.value(3).unwrap();
    let value = field.value.as_deref();
    let given = value.map(|value| value.strip_prefix('…').unwrap_or(value));
    let len = given.unwrap_or_default().len();
    assert_eq!(len as u64 + field.more, text.len() as u64);
    assert!(given.is_none_or(|given| (given == value.unwrap()) == text.starts_with(given)));
    given.map(str::to_owned)
}
/// Put the caret before the letter with this number.
fn go(t: &mut Tree, letter: usize) {
    t.focus(3).unwrap();
    t.edit(Edit::Move(Direction::Home, false)).unwrap();
    for _ in 0..letter {
        t.edit(Edit::Move(Direction::Right, false)).unwrap()
    }
}
/// How far to scroll so that of the field only the lowest row of its line is in view.
fn lowest(t: &Tree, scale: u8) -> u32 {
    let line = t.texts.borrow_mut().line(sumi_gfx::text::Face::Mono, "M");
    let line = line.unwrap().height().div_ceil(scale.into());
    t.nodes[&3].rect.h.saturating_sub(line) / 2 + line - 1
}
/// The picture says what is in view: a letter that changes it is told, and no other one. Only of a
/// letter at an edge the part in view can be empty, or of all if only the edge of the line is in view.
#[test]
fn a_field_tells_the_letters_that_are_in_view() {
    let text: String = ('a'..='z').chain('A'..='Z').collect();
    let env = Appearance::new(1).snapshot();
    let mut large = (*env).clone();
    (large.theme.mono_size, large.theme.spacing) = (19, 9);
    for (s, scale) in [(&*env, 1), (&*env, 2), (&large, 1), (&large, 2)] {
        let mut t = window(&text);
        t.layout(150, 90, scale, s).unwrap();
        let (field, lowest) = (t.nodes[&3].rect.h, lowest(&t, scale));
        // The caret, the size of the window, and how far it is scrolled down.
        for (caret, size, down) in [
            (52, (150, 90), 0),
            (40, (150, 90), 0),
            (0, (150, 90), 0),
            // Only the upper half of the letters, and only the lower.
            (30, (101, field / 2), 0),
            (30, (60, 90), field / 2),
            // Only the lowest row of the line, where few letters have ink.
            (30, (150, 90), lowest),
        ] {
            let window = |text: &str| {
                let mut t = window(text);
                go(&mut t, caret);
                for _ in 0..2 {
                    t.layout(size.0, size.1, scale, s).unwrap();
                    t.nodes.get_mut(&2).unwrap().scroll = down;
                    t.invalidate(2)
                }
                t.layout(size.0, size.1, scale, s).unwrap();
                t
            };
            let t = window(&text);
            let before = picture(&t, s, scale);
            let said = told(&t).unwrap();
            assert!(!said.is_empty() && said.len() < text.len(), "{said}");
            let start = text.find(&said).unwrap();
            let given = start..start + said.len();
            for at in 0..text.len() {
                // Of two letters a part can look the same.
                let seen = ["#", "|"].iter().any(|letter| {
                    let mut other = text.clone();
                    other.replace_range(at..=at, letter);
                    picture(&window(&other), s, scale) != before
                });
                let edge = at == given.start || at + 1 == given.end;
                assert!(!seen || given.contains(&at), "{at}, {said}");
                let edge = edge || down == lowest;
                assert!(seen || !given.contains(&at) || edge, "{at}, {said}");
            }
        }
    }
}
#[test]
fn a_short_text_is_told_whole() {
    let without_width = "\u{feff}\u{200b}iii\u{ad}\u{200b}";
    for text in [
        "",
        "North",
        "a\nb",
        "e\u{301}é漢",
        "\r\n\u{202e}x",
        without_width,
    ] {
        assert_eq!(told(&window(text)).as_deref(), Some(text));
    }
}
/// Only the lower edge of the field is in view, and nothing of its text.
#[test]
fn a_field_without_its_text_in_view_tells_none() {
    let mut t = window("North Paper");
    let high = t.bounds(3).unwrap().h;
    for (down, left) in [(high - 1, 1), (high, 0)] {
        t.nodes.get_mut(&2).unwrap().scroll = down;
        t.invalidate(2);
        lay_out(&mut t, (150, 90));
        assert_eq!(t.bounds(3).unwrap().h, left);
        assert_eq!(told(&t), None);
    }
    // In a high field there is a lot below the text.
    let field = t.nodes.get_mut(&3).unwrap();
    field.min.h = 60;
    t.nodes.get_mut(&2).unwrap().scroll = 50;
    t.invalidate(3);
    lay_out(&mut t, (150, 90));
    assert_eq!(t.bounds(3).unwrap().h, 10);
    assert_eq!(told(&t), None);
}
/// Where the view ends between two letters, the second one is not told.
#[test]
fn no_letter_is_told_of_which_nothing_is_in_view() {
    let (mut exact, letters) = (0, "abcdefghijklmnopqrstuvwxyz");
    let mut t = window(letters);
    go(&mut t, 0);
    for wide in 100..130 {
        lay_out(&mut t, (wide, 90));
        let mono = sumi_gfx::text::Face::Mono;
        let letter = t.texts.borrow_mut().line(mono, "a").unwrap().width();
        let gap = t.basis.unwrap().gap as i32;
        let room = crate::edit::place(t.nodes[&3].rect, gap, 0).0.w;
        assert_eq!(told(&t).unwrap().len() as u32, room.div_ceil(letter));
        exact += u32::from(room.is_multiple_of(letter))
    }
    assert!(exact > 1)
}
#[test]
fn what_is_out_of_view_is_told_if_it_is_selected() {
    let text = "Ink for order 1042, and glue for the one after that";
    let mut t = window(text);
    t.focus(3).unwrap();
    t.edit(Edit::SelectAll).unwrap();
    let said = told(&t).unwrap();
    assert!(text.ends_with(&said) && said.len() < text.len(), "{said}");
    let all = Subject::Text {
        node: 3,
        text: text.into(),
        total: text.len() as u64,
    };
    assert_eq!(described(&t).subject, all);
}
/// What is being composed is not in the text yet, so it is not told, but it moves the rest.
#[test]
fn a_composition_is_not_told() {
    let mut t = window("0123456789");
    go(&mut t, 4);
    t.edit(Edit::Preedit("kana")).unwrap();
    assert_eq!(told(&t).as_deref(), Some("0123456789"));
    // The caret is behind it, so now it fills the field. Of the next letter only its first pixel,
    // under the caret, is in view.
    let long = "kana".repeat(10);
    t.edit(Edit::Preedit(&long)).unwrap();
    assert_eq!(told(&t).as_deref(), Some("4"));
    // It stands in the place of what is selected.
    t.edit(Edit::SelectAll).unwrap();
    t.edit(Edit::Preedit("ka")).unwrap();
    assert_eq!(told(&t), None);
}
/// The whole text counts, also what is not told.
#[test]
fn a_change_out_of_view_makes_another_revision() {
    let mut names = Names::default();
    let mut ask = |t: &Tree| {
        let s = t.describe(&mut names, SURFACE, |_| About::default(), nothing);
        let s = s.unwrap();
        (s.revision, node(&s, 3).value.clone())
    };
    let end = "x".repeat(100);
    let mut t = window(&format!("41{end}"));
    let (first, told) = ask(&t);
    let told = told.unwrap();
    assert!(end.contains(told.strip_prefix('…').unwrap()));
    t.set_value(3, &format!("42{end}")).unwrap();
    assert_eq!(ask(&t), (first + 1, Some(told)));
    // Where in the text the person is does not count.
    go(&mut t, 0);
    let (now, told) = ask(&t);
    assert_eq!(now, first + 1);
    assert!(told.unwrap().starts_with("42x"));
}
/// It is cut where it is drawn, and the end that one sees is that of the cut text.
#[test]
fn a_huge_text_tells_no_more_than_a_short_one() {
    for letter in ["x", "\u{202e}", "é"] {
        let ask = |many| {
            let mut t = window(&("a".to_owned() + &letter.repeat(many)));
            let end = told(&t).unwrap();
            go(&mut t, 0);
            (told(&t).unwrap(), end)
        };
        let (short, huge) = (ask(200), ask(1 << 20));
        assert!(huge.0.starts_with('a') && huge.0.len() < 200);
        assert_eq!(huge.0, short.0);
        // The mark that something is missing takes some of the place.
        assert!(!huge.1.is_empty() && short.1.ends_with(&huge.1));
    }
}
/// The line counts as in view, and not the ink in it.
#[test]
fn a_line_that_is_partly_in_view_is_told_also_without_ink() {
    let window = |text| {
        let mut t = window(text);
        let down = lowest(&t, 1);
        t.nodes.get_mut(&2).unwrap().scroll = down;
        t.invalidate(2);
        lay_out(&mut t, (150, 90));
        t
    };
    let env = Appearance::new(1).snapshot();
    let t = window("nnnn");
    assert!(picture(&t, &env, 1) == picture(&window("xxxx"), &env, 1));
    assert_eq!(told(&t).as_deref(), Some("nnnn"));
}
/// An app has a second to answer, and between two paints nothing would bound what is kept.
#[test]
fn asking_keeps_nothing_and_does_nothing_for_fields_out_of_view() {
    let long = "x".repeat(4_000);
    let mut parts = vec![(1, Widget::new(2, Kind::Scroll).grow(1))];
    parts.push((2, Widget::new(3, Kind::Field)));
    parts.push((2, Widget::new(4, Kind::Canvas).min(10, 1_000)));
    parts.extend((5..105).map(|id| (2, Widget::new(id, Kind::Field))));
    let mut t = tree((150, 90), parts);
    for id in (5..105).chain([3]) {
        t.set_value(id, &format!("{id}{long}")).unwrap()
    }
    lay_out(&mut t, (150, 90));
    let env = Appearance::new(1).snapshot();
    picture(&t, &env, 1);
    let known = t.texts.borrow().known_texts();
    t.take_work();
    described(&t);
    // The lines of the one in view are those of the picture.
    assert_eq!(t.take_work().measured, 0);
    for text in ["one", "two", "three"] {
        t.set_value(3, text).unwrap();
        t.set_value(5, text).unwrap();
        lay_out(&mut t, (150, 90));
        t.take_work();
        assert_eq!(told(&t).as_deref(), Some(text));
        // All of it, and what is before the caret, which is the same here.
        assert!(t.take_work().measured <= 2);
        assert_eq!(t.texts.borrow().known_texts(), known)
    }
}
/// Only the start of it is told, but a change of the rest counts.
#[test]
fn a_huge_selected_text_counts_whole() {
    let mut names = Names::default();
    let mut ask = |last: &str| {
        let text = "漢".repeat(1 << 17) + last;
        let mut t = window(&text);
        t.focus(3).unwrap();
        t.edit(Edit::SelectAll).unwrap();
        let s = t.describe(&mut names, SURFACE, |_| About::default(), nothing);
        let s = s.unwrap();
        let Subject::Text {
            text: told, total, ..
        } = s.subject
        else {
            panic!("{:?}", s.subject)
        };
        assert_eq!(total, text.len() as u64);
        assert!(told.len() > SUBJECT - 100 && told.len() <= SUBJECT);
        assert!(text.starts_with(&told) && s.cut_short);
        (s.revision, told)
    };
    let (first, told) = ask("1");
    assert_eq!(ask("1"), (first, told.clone()));
    assert_eq!(ask("2"), (first + 1, told));
}
