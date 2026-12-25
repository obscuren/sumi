use super::*;
use crate::{Direction, Edit};

/// A scroll area with a paragraph, and something that is higher than the window.
fn window(text: &str, size: (u32, u32)) -> Tree {
    tree(
        size,
        [
            (1, Widget::new(2, Kind::Scroll).grow(1)),
            (2, Widget::new(3, Kind::Paragraph).text(text.into())),
            (2, Widget::new(4, Kind::Canvas).min(10, 1_000)),
        ],
    )
}
fn scroll(t: &mut Tree, size: (u32, u32), down: u32) {
    t.nodes.get_mut(&2).unwrap().scroll = down;
    t.invalidate(2);
    lay_out(t, size)
}
/// What is told of the text, and that the rest is counted. A sign says if something is missing before
/// it, and is not among what this returns.
fn told(t: &Tree) -> Option<String> {
    let s = described(t);
    s.check().unwrap();
    let n = node(&s, 3);
    let text = t.nodes[&3].text.as_ref().unwrap();
    let value = n.value.as_deref();
    let given = value.map(|value| value.strip_prefix('…').unwrap_or(value));
    let len = given.unwrap_or_default().len();
    assert_eq!(len as u64 + n.more, text.len() as u64);
    assert!(given.is_none_or(|given| (given == value.unwrap()) == text.starts_with(given)));
    assert_eq!(s.cut_short, t.nodes[&2].has_bar() && n.more > 0);
    assert_eq!((n.role, n.label.as_str()), (Role::Text, ""));
    given.map(str::to_owned)
}
/// The picture says which lines are in view. Each of these has one letter of its own.
#[test]
fn the_text_out_of_sight_is_counted_not_given() {
    let s = Appearance::new(1).snapshot();
    let lines: Vec<_> = ('A'..='Z').map(|c| c.to_string().repeat(9)).collect();
    let text = lines.join("\n");
    let size = (150, 90);
    let high = window(&text, size).nodes[&3].line_height;
    for down in [0, 1, 7, high - 5, high, 100, 24 * high, 24 * high + 6] {
        let window = |text: &str| {
            let mut t = window(text, size);
            scroll(&mut t, size, down);
            t
        };
        let t = window(&text);
        let before = picture(&t, &s, 1);
        let said = told(&t).unwrap();
        assert!(said.lines().count() < 9, "{said}");
        for (at, line) in lines.iter().enumerate() {
            let other = text.replace(line, "|");
            let seen = picture(&window(&other), &s, 1) != before;
            // Of a line at the edge the part in view can be empty.
            let edge = [said.lines().next(), said.lines().last()].contains(&Some(line));
            let given = said.lines().any(|said| said == line);
            assert!(seen == given || edge && !seen, "{at} at {down}: {said}");
        }
    }
    let mut t = window(&text, size);
    scroll(&mut t, size, 26 * high);
    assert_eq!(told(&t), None);
}
/// How long the text of the app is in what is told, without the signs for what is missing.
fn without_signs(said: &str) -> usize {
    said.replace('…', "").len()
}
/// What the window says of the text, with the letters that are missing counted.
fn beside(text: &str, s: &sumi_gfx::appearance::Snapshot, scale: u8, wide: u32) -> (Tree, String) {
    let mut t = Tree::new(1, Kind::Row).unwrap();
    t.add(1, Widget::new(2, Kind::Canvas).min(wide, 10))
        .unwrap();
    t.add(1, Widget::new(3, Kind::Paragraph).text(text.into()))
        .unwrap();
    t.layout(150, 90, scale, s).unwrap();
    let described = described(&t);
    let n = node(&described, 3);
    let said = n.value.clone().unwrap_or_default();
    assert_eq!(without_signs(&said) as u64 + n.more, text.len() as u64);
    assert_eq!(described.cut_short, n.more > 0);
    // An empty text would say that there is none.
    assert_eq!(n.value.is_none(), said.is_empty());
    (t, said)
}
/// In a row that is too narrow. The picture is the judge: another digit in the text changes what is
/// told exactly if it changes the picture.
#[test]
fn of_a_line_that_is_cut_at_the_side_only_the_letters_in_view_are_told() {
    let text = "0123456789 012\n\n3456\r\n\u{202e}789 0123456 0123456789012345678901234567";
    let mut arabic = Appearance::new(1);
    arabic.update(1, 2, "locale=ar").unwrap();
    for s in [Appearance::new(1).snapshot(), arabic.snapshot()] {
        for scale in [1, 2] {
            for wide in [60, 90, 100, 110, 125, 135, 145] {
                let (t, said) = beside(text, &s, scale, wide);
                let before = picture(&t, &s, scale);
                // The first and the last that are told of each line can have no ink in view.
                let mut only_told = 0;
                for (at, digit) in text.char_indices().filter(|(_, c)| c.is_ascii_digit()) {
                    let mut other = text.to_owned();
                    other.replace_range(at..=at, if digit == '8' { "1" } else { "8" });
                    let (t, other) = beside(&other, &s, scale, wide);
                    let seen = picture(&t, &s, scale) != before;
                    let told = other != said;
                    assert!(told || !seen, "{at} beside {wide}: {said:?}");
                    only_told += u32::from(told && !seen);
                }
                let lines = 90 / t.nodes[&3].line_height + 1;
                assert!(only_told <= lines, "{only_told} beside {wide}: {said:?}");
            }
        }
    }
}
/// The spaces and line breaks after a line go with it, so that no words are joined that are none.
#[test]
fn lines_that_are_cut_at_the_side_stay_lines() {
    let s = Appearance::new(1).snapshot();
    let text = "one\ntwo three four\n\nfive six seven\n";
    let (t, whole) = beside(text, &s, 1, 10);
    assert_eq!(whole, text);
    assert!(t.nodes[&3].clip == t.nodes[&3].rect);
    let (_, said) = beside(text, &s, 1, 125);
    assert!(said.len() < text.len(), "{said:?}");
    assert_eq!(said.lines().count(), text.lines().count(), "{said:?}");
    for (said, line) in said.lines().zip(text.lines()) {
        // Of a line that is cut off a word can be missing, or its end.
        let mut words = line.split(' ');
        let mut known = |told: &str| {
            let told = told.trim_end_matches('…');
            words.any(|word| word.starts_with(told))
        };
        assert!(
            said.split_whitespace().all(&mut known),
            "{said:?} of {line:?}"
        );
        assert_eq!(said.is_empty(), line.is_empty());
    }
}
/// "Do not" above "delete" must not become "do delete". In an Arabic window the lines stand at the
/// right side, so it is their start that is cut off.
#[test]
fn a_sign_stands_where_letters_are_missing_at_a_side() {
    let mut arabic = Appearance::new(1);
    arabic.update(1, 2, "locale=ar").unwrap();
    let text = "do not\nit\ndeleting  \n\nthat\n";
    for s in [Appearance::new(1).snapshot(), arabic.snapshot()] {
        let mut holes = [0; 6];
        for wide in 100..145 {
            let (_, said) = beside(text, &s, 1, wide);
            assert_eq!(said.lines().count(), text.lines().count());
            for (said, line) in said.lines().zip(text.lines()) {
                // The spaces behind a line are not drawn, so they are never missing.
                let (told, letters) = (said.trim_end(), line.trim_end());
                assert_eq!(said.len() - told.len(), line.len() - letters.len());
                let part = if s.locale.rtl() {
                    let part = told.strip_prefix('…');
                    part.inspect(|part| assert!(letters.ends_with(part)))
                } else {
                    let part = told.strip_suffix('…');
                    part.inspect(|part| assert!(letters.starts_with(part)))
                };
                match part {
                    Some(part) => assert!((1..letters.len()).contains(&part.len()), "{said:?}"),
                    None => assert_eq!(said, line),
                }
            }
            holes[said.matches('…').count()] += 1
        }
        // One hole, two, and more or none.
        assert!(holes[1] > 0 && holes[2] > 0, "{holes:?}")
    }
}
/// Also one that has such a sign itself.
#[test]
fn a_text_without_a_hole_is_told_letter_for_letter() {
    let s = Appearance::new(1).snapshot();
    for text in ["i\n\nl \r\n…\n\u{202e}", "", "\n"] {
        // The place is cut off, but no letter.
        let mut t = Tree::new(1, Kind::Row).unwrap();
        t.add(1, Widget::new(2, Kind::Canvas).min(110, 10)).unwrap();
        t.add(1, Widget::new(3, Kind::Paragraph).text(text.into()))
            .unwrap();
        t.layout(150, 90, 1, &s).unwrap();
        assert!(t.nodes[&3].clip.w < t.nodes[&3].rect.w);
        t.set_label(3, "Answer").unwrap();
        t.layout(150, 90, 1, &s).unwrap();
        let described = described(&t);
        let n = node(&described, 3);
        assert_eq!((n.value.as_deref(), n.more), (Some(text), 0), "{text:?}");
        assert!(!described.cut_short)
    }
}
/// Such a letter ends where the view starts, and yet it is not cut off.
#[test]
fn letters_without_width_at_an_edge_of_a_text_are_not_missing() {
    let mut arabic = Appearance::new(1);
    arabic.update(1, 2, "locale=ar").unwrap();
    let english = Appearance::new(1).snapshot();
    for letter in ["\u{feff}", "\u{200b}", "\u{ad}", "\u{301}"] {
        assert_eq!(wide(letter), 0);
        let edge = letter.repeat(130);
        for s in [&english, &arabic.snapshot()] {
            for (many, cut) in [(3, false), (200, true)] {
                let text = edge.clone() + &"i".repeat(many) + &edge;
                let mut t = Tree::new(1, Kind::Column).unwrap();
                t.add(1, Widget::new(2, Kind::Label).label(&text)).unwrap();
                t.layout(150, 90, 1, s).unwrap();
                let described = described(&t);
                let n = node(&described, 2);
                is_whole_but_for_a_side(&n.label, &text, n.more, cut, s.locale.rtl());
            }
            // A line of a paragraph, of which no letter or some are cut off.
            let edge = letter.repeat(3);
            for (many, wide, cut) in [(3, 110, false), (12, 135, true)] {
                let text = edge.clone() + &"i".repeat(many) + &edge;
                let (t, said) = beside(&text, s, 1, wide);
                assert!(t.nodes[&3].clip.w < t.nodes[&3].rect.w);
                let more = text.len() - without_signs(&said);
                is_whole_but_for_a_side(&said, &text, more as u64, cut, s.locale.rtl());
            }
        }
    }
}
/// How wide a text is, in pixels.
fn wide(text: &str) -> u32 {
    let size = Appearance::new(1).snapshot().theme.ui_size;
    let line = sumi_gfx::text::layout(text, sumi_gfx::text::Face::Ui, size, 1);
    line.unwrap().width()
}
/// Only letters at the side where lines end are missing, if any are.
fn is_whole_but_for_a_side(said: &str, text: &str, more: u64, cut: bool, rtl: bool) {
    let given = said.trim_matches('…');
    assert_eq!(given.len() as u64 + more, text.len() as u64);
    assert_eq!(more > 0, cut, "{said:?}");
    if rtl {
        assert!(text.ends_with(given), "{said:?}")
    } else {
        assert!(text.starts_with(given), "{said:?}")
    }
    assert_eq!(said.starts_with('…'), cut && rtl, "{said:?}");
}
/// "Do not" can stand in the line above. What is missing below is only counted, as it comes after
/// all that is told.
#[test]
fn a_sign_stands_for_the_lines_above() {
    let text = "Do not\ndelete\nthe orders\nof May";
    let high = window(text, (150, 90)).nodes[&3].line_height;
    let size = (150, 2 * high);
    for (down, told) in [
        (0, "Do not\ndelete"),
        // Of the first and the third line only a part is in view, and neither is drawn.
        (high - 1, "…delete"),
        (1, "…delete"),
        (high, "…delete\nthe orders"),
        (3 * high, "…of May"),
    ] {
        let mut t = window(text, size);
        scroll(&mut t, size, down);
        let s = described(&t);
        let n = node(&s, 3);
        assert_eq!(n.value.as_deref(), Some(told));
        assert_eq!(without_signs(told) as u64 + n.more, text.len() as u64);
    }
    // Also for a line without letters.
    let mut t = window("\ndelete", size);
    scroll(&mut t, size, high);
    assert_eq!(node(&described(&t), 3).value.as_deref(), Some("…delete"));
    // Where the line was broken by us, and where the text is cut off at a side as well.
    let mut arabic = Appearance::new(1);
    arabic.update(1, 2, "locale=ar").unwrap();
    for s in [Appearance::new(1).snapshot(), arabic.snapshot()] {
        let text = "delete delete delete delete";
        let mut t = tree(
            size,
            [
                (1, Widget::new(2, Kind::Scroll).grow(1)),
                (2, Widget::new(5, Kind::Row)),
                (5, Widget::new(6, Kind::Canvas).min(130, 10)),
                (5, Widget::new(3, Kind::Paragraph).text(text.into())),
                (2, Widget::new(4, Kind::Canvas).min(10, 1_000)),
            ],
        );
        t.nodes.get_mut(&2).unwrap().scroll = high;
        t.invalidate(2);
        t.layout(size.0, size.1, 1, &s).unwrap();
        assert!(t.nodes[&3].clip.w < t.nodes[&3].rect.w);
        let described = described(&t);
        let n = described.nodes.iter().find(|n| n.role == Role::Text);
        let n = n.unwrap();
        let said = n.value.as_deref().unwrap();
        assert_eq!(without_signs(said) as u64 + n.more, text.len() as u64);
        assert!(said.starts_with('…') && !said.contains("……"), "{said}");
        // For what is above and the end of each line, or only for the start of each.
        let signs = if s.locale.rtl() { 2 } else { 3 };
        assert_eq!(said.matches('…').count(), signs, "{said}");
    }
}
/// The line `…` that is drawn for the end of a huge text is none of its letters.
#[test]
fn the_mark_of_a_text_that_is_cut_is_told_as_a_sign() {
    let text = "x".repeat(crate::flow::LIMIT + 9);
    let size = (600, 90);
    let mut t = window(&text, size);
    let n = &t.nodes[&3];
    let down = n.rect.h - n.line_height;
    scroll(&mut t, size, down);
    let s = described(&t);
    let n = node(&s, 3);
    assert_eq!(n.value.as_deref(), Some("…"));
    assert_eq!(n.more, text.len() as u64);
}
/// A sign is no text of the app, so it is not counted when it goes with the rest.
#[test]
fn what_is_cut_at_the_limit_is_counted_without_the_signs() {
    let s = Appearance::new(1).snapshot();
    let letter = |c: char, marks| c.to_string() + &"\u{301}".repeat(marks);
    let line = letter('m', 40).repeat(4) + "\n";
    // The first line moves the others on by so many bytes.
    let ask = |before: usize| {
        let first = "i".repeat(before % 2) + &letter('i', before / 2) + "\n";
        let text = first + &line.repeat(80);
        let mut t = Tree::new(1, Kind::Row).unwrap();
        t.add(1, Widget::new(2, Kind::Canvas).min(125, 10)).unwrap();
        t.add(1, Widget::new(3, Kind::Paragraph).text((&*text).into()))
            .unwrap();
        t.layout(150, 1_500, 1, &s).unwrap();
        let described = described(&t);
        described.check().unwrap();
        let n = node(&described, 3);
        let said = n.value.clone().unwrap();
        assert!((4_094..=4_096).contains(&said.len()), "{}", said.len());
        assert_eq!(without_signs(&said) as u64 + n.more, text.len() as u64);
        said
    };
    let sign = ask(0).rfind('…').unwrap();
    // It ends just before the limit, at it, and one, two and three bytes behind it.
    let all: Vec<_> = (4_092 - sign..=4_096 - sign).map(ask).collect();
    let ends = all.iter().map(|said| (said.ends_with('…'), said.len()));
    let ends: Vec<_> = ends.collect();
    assert_eq!(
        ends[1..],
        [
            (true, 4_096),
            (false, 4_094),
            (false, 4_095),
            (false, 4_096)
        ]
    );
}
/// `more` cannot say where the missing letters are. So a sign says it if they come before. Without
/// one they come after.
#[test]
fn a_sign_stands_before_a_text_of_which_the_start_is_missing() {
    let text = "Ink for order 1042, and glue for the one after that";
    let mut t = tree((150, 90), [(1, Widget::new(2, Kind::Field))]);
    t.set_value(2, text).unwrap();
    t.focus(2).unwrap();
    t.edit(Edit::Move(Direction::Home, false)).unwrap();
    let mut starts = std::collections::BTreeSet::new();
    for _ in 0..=text.len() {
        lay_out(&mut t, (150, 90));
        let s = described(&t);
        let n = node(&s, 2);
        let said = n.value.as_deref().unwrap();
        let given = said.replace('…', "");
        let start = text.find(&given).unwrap();
        assert_eq!(said, if start > 0 { "…" } else { "" }.to_owned() + &given);
        assert_eq!(given.len() as u64 + n.more, text.len() as u64);
        starts.insert(start);
        t.edit(Edit::Move(Direction::Right, false)).unwrap()
    }
    assert!(starts.contains(&0) && starts.contains(&1) && starts.len() > 9)
}
/// As the assistant's window will have it.
#[test]
fn an_answer_below_a_long_question_is_told_as_far_as_it_is_in_view() {
    let question = "a long question ".repeat(6);
    let answer = "An answer that needs more than one line. ".repeat(3) + "4711";
    for high in [40, 160] {
        let window = |answer: &str| {
            tree(
                (300, high),
                [
                    (1, Widget::new(2, Kind::Scroll).grow(1)),
                    (2, Widget::new(3, Kind::Label).label(&question)),
                    (2, Widget::new(4, Kind::Paragraph).text(answer.into())),
                ],
            )
        };
        let s = Appearance::new(1).snapshot();
        let t = window(&answer);
        let other = window(&answer.replace("4711", "4712"));
        let seen = picture(&t, &s, 1) != picture(&other, &s, 1);
        let said = node(&described(&t), 4).value.clone().unwrap();
        assert_eq!(
            (said.ends_with("4711"), said == answer),
            (seen, seen),
            "{high}"
        );
        assert_eq!(seen, high == 160);
    }
}
/// Whole lines, as they were given and not as they are drawn, and no line break of ours.
#[test]
fn a_text_that_is_all_in_view_is_told_as_it_is() {
    for text in [
        "\n",
        "a long text that needs more than one of these lines  ",
        "a\r\n\tb\u{202e}\0\n\n",
    ] {
        let t = window(text, (200, 160));
        assert_eq!(told(&t).as_deref(), Some(text));
    }
    let t = window("one two three four five six seven", (70, 40));
    let said = told(&t).unwrap();
    assert!(said.starts_with("one two") && said.len() < 30, "{said}");
}
#[test]
fn a_change_of_a_paragraph_out_of_view_makes_another_revision() {
    let mut names = Names::default();
    let mut ask = |t: &Tree| {
        let s = t.describe(&mut names, SURFACE, |_| About::default(), nothing);
        let s = s.unwrap();
        (s.revision, node(&s, 3).value.clone())
    };
    let size = (150, 90);
    let start = "Ink\n".repeat(20);
    let mut t = window(&(start.clone() + "41"), size);
    let (first, said) = ask(&t);
    // Neither scrolling nor another width changes what the window says.
    scroll(&mut t, size, 1_000);
    lay_out(&mut t, (60, 200));
    assert_eq!(ask(&t).0, first);
    assert_eq!(ask(&window(&(start + "42"), size)), (first + 1, said));
}
/// In a large window more can be in view than a description may have of one element.
#[test]
fn a_description_has_room_for_the_rest_of_the_window() {
    let text = "漢字".repeat(20_000);
    let s = described(&window(&text, (1_500, 1_000)));
    let said = node(&s, 3).value.as_deref().unwrap();
    assert!(said.len() > 4_000 && said.len() <= 4_096);
    assert!(text.starts_with(said) && s.cut_short);
    assert_eq!(node(&s, 3).more as usize, text.len() - said.len());
    // The sign in front takes some of the room.
    let mut t = window(&text, (1_500, 1_000));
    let high = t.nodes[&3].line_height;
    scroll(&mut t, (1_500, 1_000), high);
    let s = described(&t);
    s.check().unwrap();
    let said = node(&s, 3).value.as_deref().unwrap();
    assert!((4_094..=4_096).contains(&said.len()) && s.cut_short);
    assert!(text.contains(said.strip_prefix('…').unwrap()));
    let given = without_signs(said);
    assert_eq!(node(&s, 3).more as usize, text.len() - given);
}
#[test]
fn an_empty_paragraph_is_told_only_if_the_app_says_something_of_it() {
    let mut t = window("", (150, 90));
    let listed = |t: &Tree| contents(&described(t)).contains("text");
    // As its text comes later.
    assert!(!listed(&tree(
        (150, 90),
        [(1, Widget::new(3, Kind::Paragraph))]
    )));
    assert!(!listed(&t));
    t.set_label(3, "Answer").unwrap();
    lay_out(&mut t, (150, 90));
    assert!(contents(&described(&t)).contains("text \"Answer\"\n"));
}
#[test]
fn a_private_paragraph_tells_nothing() {
    let private = Widget::new(3, Kind::Paragraph).text("margin 41".into());
    let t = tree((150, 90), [(1, private.private(true))]);
    let s = described(&t);
    assert!(!format!("{s:?}").contains("margin"));
    assert_eq!(s.nodes[1].more, 0);
    let mut names = Names::default();
    let mut of = |text: &str| {
        let part = Widget::new(3, Kind::Paragraph).text(text.into());
        let t = tree((150, 90), [(1, part.private(true))]);
        let s = t.describe(&mut names, SURFACE, |_| About::default(), nothing);
        s.unwrap().revision
    };
    assert_eq!(of("margin 41"), of("margin 42 and more"));
}
/// A label is one line, and an edge can cut it off. The picture is the judge again.
#[test]
fn of_a_long_label_only_the_letters_in_view_are_told() {
    // Digits are all equally wide, so changing one moves no other.
    let long = "0123456789".repeat(30);
    let mut arabic = Appearance::new(1);
    arabic.update(1, 2, "locale=ar").unwrap();
    for s in [Appearance::new(1).snapshot(), arabic.snapshot()] {
        for kind in [Kind::Label, Kind::Status(Status::Ok)] {
            for scale in [1, 2] {
                let window = |text: &str| {
                    let mut t = Tree::new(1, Kind::Column).unwrap();
                    t.add(1, Widget::new(2, kind).label(text)).unwrap();
                    t.layout(150, 90, scale, &s).unwrap();
                    t
                };
                let t = window(&long);
                let before = picture(&t, &s, scale);
                let described = described(&t);
                let n = node(&described, 2);
                // In an Arabic window it ends at the right side, so what is cut off is its start.
                let said = n.label.strip_prefix('…');
                assert_eq!(said.is_some(), s.locale.rtl());
                let said = said.unwrap_or(&n.label);
                assert_eq!(said.len() as u64 + n.more, long.len() as u64);
                assert!(described.cut_short);
                assert!((10..40).contains(&said.len()), "{said}");
                let start = if s.locale.rtl() {
                    assert!(long.ends_with(said));
                    long.len() - said.len()
                } else {
                    assert!(long.starts_with(said));
                    0
                };
                let given = start..start + said.len();
                for at in (0..60).chain(long.len() - 60..long.len()) {
                    let mut other = long.clone();
                    let digit = if at % 10 == 8 { "1" } else { "8" };
                    other.replace_range(at..=at, digit);
                    let seen = picture(&window(&other), &s, scale) != before;
                    let edge = at == given.start || at + 1 == given.end;
                    let told = given.contains(&at);
                    assert!(seen == told || edge && !seen, "{at} of {}", n.label);
                }
            }
        }
    }
}
/// A name that is cut off by a few pixels stays a name.
#[test]
fn a_short_label_is_told_whole_as_soon_as_a_part_of_it_is_in_view() {
    for (len, whole) in [(1, true), (256, true), (257, false), (1_024, false)] {
        let text = "x".repeat(len);
        let label = Widget::new(2, Kind::Label).label(&text);
        let s = described(&tree((60, 90), [(1, label)]));
        assert_eq!(node(&s, 2).label.len() == len, whole);
        assert_eq!(node(&s, 2).more == 0, whole);
        // A button is called something, however long that is.
        let button = Widget::new(2, Kind::Button).label(&text);
        let s = described(&tree((60, 90), [(1, button)]));
        assert_eq!(node(&s, 2).label.len(), len);
    }
}
/// Between two paints nothing would bound what is kept, and there can be thousands out of view.
#[test]
fn asking_for_texts_keeps_nothing_and_does_nothing_for_those_out_of_view() {
    let long = "x".repeat(1_000);
    let mut parts = vec![(1, Widget::new(2, Kind::Scroll).grow(1))];
    let text = |id| {
        let text = format!("{id} ") + &long;
        match id % 2 {
            1 => Widget::new(id, Kind::Label).label(&text),
            _ => Widget::new(id, Kind::Paragraph).text(text.into()),
        }
    };
    parts.extend((3..103).map(|id| (2, text(id))));
    let mut t = tree((150, 90), parts);
    let env = Appearance::new(1).snapshot();
    picture(&t, &env, 1);
    let known = t.texts.borrow().known_texts();
    t.take_work();
    assert!(node(&described(&t), 3).label.len() < 40);
    assert_eq!(t.take_work().measured, 0);
    // Without a picture in between, the one label in view is laid out for each description.
    for n in 0..3 {
        t.set_label(3, &format!("{n}{long}")).unwrap();
        lay_out(&mut t, (150, 90));
        t.take_work();
        assert!(node(&described(&t), 3).label.starts_with(&n.to_string()));
        assert!(t.take_work().measured <= 1);
    }
    let [_, lines, _, mono, ..] = t.texts.borrow().known_texts();
    assert_eq!([&lines, &mono], [&known[1], &known[3]]);
}
