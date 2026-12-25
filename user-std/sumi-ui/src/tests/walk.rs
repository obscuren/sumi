//! A person who moves through a text comes past every line.
use super::{scrolling::english, *};
use std::collections::BTreeSet;

const AREA: Id = 2;
const INNER: Id = 3;
/// The first paragraph. The others follow.
const FIRST: Id = 10;

#[derive(Clone, Copy, Debug)]
enum Look {
    Plain,
    Code,
    Large,
    List,
    LargeList,
}
use Look::*;
/// A text of so many lines, some of them blank. The number in a line says which it is.
fn text(look: Look, id: Id, count: usize) -> Node {
    let blank = |at: usize| at % 5 == 3 && at + 1 < count;
    let mut text = String::new();
    let mut spans = Vec::new();
    for at in 0..count {
        let start = text.len();
        if !blank(at) {
            text += &format!("Line {}", 1000 * id as usize + at);
            spans.push((start..text.len(), Style::Item))
        }
        if at + 1 < count {
            text.push('\n')
        }
    }
    let code = (0..text.len(), Style::Block);
    let node = Node::new(id, Kind::Paragraph).text(text.as_str().into());
    match look {
        Plain => node,
        Code => node.spans([code].into()),
        Large => node.large(true),
        List => node.spans(spans.into()),
        LargeList => node.spans(spans.into()).large(true),
    }
}
/// A line of a paragraph: its paragraph, its number there, its top and its end.
type Row = (Id, usize, i64, i64);
fn rows(t: &Tree, inside: Id) -> Vec<Row> {
    let mut ids = vec![inside];
    let mut found = Vec::new();
    while let Some(id) = ids.pop() {
        let n = &t.nodes[&id];
        ids.extend(&n.children);
        if n.kind != Kind::Paragraph {
            continue;
        }
        let high = i64::from(n.line_height);
        let count = n.text.as_ref().unwrap().split('\n').count();
        assert_eq!(n.rect.h, count as u32 * n.line_height);
        let top = |at: usize| i64::from(n.rect.y) + at as i64 * high;
        found.extend((0..count).map(|at| (id, at, top(at), top(at) + high)))
    }
    found
}
fn name(t: &Tree, id: Id, at: usize) -> &str {
    let text = t.nodes[&id].text.as_ref().unwrap();
    text.split('\n').nth(at).unwrap()
}
fn view(t: &Tree, area: Id) -> (i64, i64) {
    let r = t.nodes[&area].clip;
    (r.y.into(), i64::from(r.y) + i64::from(r.h))
}
/// Only which texts are drawn matters here, so one pixel is enough. That is many times as fast.
fn paint(t: &Tree, s: &Snapshot) {
    use sumi_gfx::{Canvas, Format, text::Text};
    let mut pixel = [0];
    let mut c = Canvas::new(&mut pixel, 1, 1, 1, 1, Format::Opaque).unwrap();
    t.paint(&mut c, &mut Text::default(), s, true, |_, _, _| ())
        .unwrap()
}
/// The lines that a person sees whole in this area. All that are drawn have to be told, and can be
/// selected.
fn look(t: &mut Tree, (w, h): (u32, u32), areas: &[Id], s: &Snapshot) -> BTreeSet<(Id, usize)> {
    t.layout(w, h, 1, s).unwrap();
    paint(t, s);
    let (mut seen, mut names) = (BTreeSet::new(), BTreeSet::new());
    for &area in areas {
        let (from, to) = view(t, area);
        let mut rows = rows(t, area);
        rows.retain(|row| row.3 > from && row.2 < to && to > from);
        // Of a text in an inner area, only what that shows as well.
        let whole = |row: &Row| {
            let around = t.nodes[&row.0].parent.unwrap();
            let (first, last) = view(t, around);
            row.2 >= from.max(first) && row.3 <= to.min(last)
        };
        let shows = |row: &Row| !name(t, row.0, row.1).is_empty();
        let own = |row: &Row| t.nodes[&row.0].parent == Some(area);
        // Nothing would be left of the text without the lines that are cut.
        let cut = !rows.iter().any(|row| whole(row) && shows(row));
        for row in rows.iter().filter(|row| own(row) && shows(row)) {
            let (id, at) = (row.0, row.1);
            let r = t.nodes[&id].rect;
            if cut || whole(row) {
                names.insert(name(t, id, at).to_string());
                let y = (row.2.max(from) + row.3.min(to)) / 2;
                let x = r.x + r.w as i32 / 2;
                let letter = t.text_at(id, x, y as i32).unwrap();
                let before: usize = (0..at).map(|at| name(t, id, at).len() + 1).sum();
                assert_eq!(letter.line_start(), before)
            }
            if whole(row) {
                seen.insert((id, at));
            }
        }
    }
    let drawn: BTreeSet<_> = t.drawn().into_iter().collect();
    let drawn: BTreeSet<_> = drawn.into_iter().filter(|s| s.starts_with('L')).collect();
    assert_eq!(drawn, names);
    let texts = t.nodes.keys().filter_map(|id| t.paragraph_in_view(*id));
    let told: Vec<_> = texts.map(|(told, _)| told).collect();
    let told = told.iter().flat_map(|told| told.split('\n'));
    let told = told.map(|line| line.trim_start_matches('…').to_string());
    let told: BTreeSet<_> = told.filter(|line| !line.is_empty()).collect();
    assert_eq!(told, names);
    seen
}
/// Go on until nothing moves any more, and give all that was seen whole on the way.
fn go(
    t: &mut Tree,
    size: (u32, u32),
    areas: &[Id],
    s: &Snapshot,
    act: impl Fn(&mut Tree) -> bool,
) -> BTreeSet<(Id, usize)> {
    let mut seen = look(t, size, areas, s);
    for _ in 0..2_000 {
        if !act(t) {
            return seen;
        }
        seen.extend(look(t, size, areas, s))
    }
    panic!("there is no end")
}
/// The heights of the usual run. All of them take one to two minutes.
fn some(h: u32) -> bool {
    h <= 60 && h % 3 == 1 || h.is_multiple_of(29)
}
/// Run this after a change to `scrollbar.rs`, or to `Tree::lines_in_view` or where an area gets its place:
/// `cargo test --manifest-path user-std/Cargo.toml -p sumi-ui --lib every_height -- --ignored`
#[test]
#[ignore = "takes one to two minutes; run it after a change to how areas scroll"]
fn every_height_is_as_good_as_some() {
    let all = |_| true;
    each_look(all);
    mixed_texts(all);
    partly_outside(all);
    around_and_in(all);
    before_the_next_layout(all);
    steps_are_as_long_as_they_can_be(all);
    lower_than_a_line(all)
}
type Act = (&'static str, fn(&mut Tree, bool) -> bool);
fn by(down: bool, count: i32) -> i32 {
    if down { count } else { -count }
}
fn beside(t: &mut Tree, down: bool) -> bool {
    let n = &t.nodes[&AREA];
    let (bar, before) = (n.bar, n.scroll);
    let y = if down {
        bar.y + bar.h as i32 - 1
    } else {
        bar.y
    };
    t.press(bar.x + 3, y);
    t.release(bar.x + 3, y);
    t.nodes[&AREA].scroll != before
}
fn wheel(t: &mut Tree, lines: i32) -> bool {
    let r = t.nodes[&AREA].clip;
    t.wheel(r.x + 5, r.y + r.h as i32 / 2, lines)
}
const ACTS: [Act; 5] = [
    ("arrows", |t, down| t.step(Step::Lines(by(down, 1)))),
    ("pages", |t, down| t.step(Step::Pages(by(down, 1)))),
    ("wheel", |t, down| wheel(t, by(down, 3))),
    ("fast wheel", |t, down| wheel(t, by(down, 12))),
    ("beside the bar", beside),
];
fn area(texts: Vec<Node>) -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(AREA, Kind::Scroll).grow(1)).unwrap();
    for text in texts {
        t.add(AREA, text).unwrap()
    }
    t
}
fn all_of(t: &Tree, fits: impl Fn(&Row) -> bool) -> BTreeSet<(Id, usize)> {
    let rows = rows(t, 1).into_iter();
    rows.filter(|row| !name(t, row.0, row.1).is_empty() && fits(row))
        .map(|row| (row.0, row.1))
        .collect()
}
fn walk(make: impl Fn() -> Tree, heights: impl Iterator<Item = u32>, what: &str) {
    let s = english();
    for h in heights {
        let size = (200, h);
        let mut t = make();
        look(&mut t, size, &[AREA], &s);
        let whole = all_of(&t, |row| row.3 - row.2 <= h.into());
        if t.nodes[&AREA].overflow == 0 {
            assert_eq!(look(&mut t, size, &[AREA], &s), whole, "{what}, {h} high");
            continue;
        }
        t.focus(AREA).unwrap();
        for (way, act) in ACTS {
            let handle = t.nodes[&AREA].handle();
            // The handle needs two more places than the ends, or nothing beside it can be hit.
            if way == "beside the bar" && t.nodes[&AREA].bar.h < handle.h + 2 {
                continue;
            }
            for down in [true, false] {
                let seen = go(&mut t, size, &[AREA], &s, |t| act(t, down));
                assert!(
                    seen == whole,
                    "{what}, {h} high, {way}, down {down}: {:?}",
                    whole.difference(&seen)
                );
                let n = &t.nodes[&AREA];
                assert_eq!(n.scroll, if down { n.overflow } else { 0 });
            }
        }
        // The end and the start.
        for (step, at) in [(Step::End, true), (Step::Home, false)] {
            t.step(step);
            look(&mut t, size, &[AREA], &s);
            let n = &t.nodes[&AREA];
            assert_eq!(n.scroll, if at { n.overflow } else { 0 });
        }
        // The hand on the bar.
        let n = &t.nodes[&AREA];
        let (handle, travel) = (n.handle(), n.bar.h - n.handle().h);
        if travel == 0 {
            continue;
        }
        let most = n.overflow.div_ceil(travel) + 1;
        t.press(handle.x + 3, handle.y);
        let mut seen = BTreeSet::new();
        for y in 0..=travel as i32 {
            t.drag(handle.x + 3, handle.y + y);
            seen.extend(look(&mut t, size, &[AREA], &s))
        }
        t.release(handle.x + 3, handle.y);
        // One pixel of the bar can stand for more than the view has.
        let near = all_of(&t, |row| row.3 - row.2 + i64::from(most) <= h.into());
        assert!(seen.is_superset(&near), "{what}, {h} high, drag");
        assert_eq!(t.nodes[&AREA].scroll, t.nodes[&AREA].overflow);
    }
}
#[test]
fn every_line_is_whole_somewhere_on_the_way() {
    each_look(some)
}
fn each_look(heights: impl Fn(u32) -> bool) {
    // So many that they do not fit in the highest view.
    for (look, count) in [
        (Plain, 21),
        (Code, 18),
        (Large, 13),
        (List, 18),
        (LargeList, 13),
    ] {
        let make = || area(vec![text(look, FIRST, count)]);
        walk(
            make,
            (1..=320).filter(|h| heights(*h)),
            &format!("{look:?}"),
        )
    }
}
#[test]
fn every_line_of_mixed_texts_is_whole_somewhere_on_the_way() {
    mixed_texts(some)
}
fn mixed_texts(heights: impl Fn(u32) -> bool) {
    let mixed = |looks: &[(Look, usize)]| {
        let looks = looks.to_vec();
        move || {
            let texts = looks.iter().zip(FIRST..);
            area(
                texts
                    .map(|(&(look, count), id)| text(look, id, count))
                    .collect(),
            )
        }
    };
    let short = [
        (Large, 1),
        (Plain, 1),
        (Code, 2),
        (List, 3),
        (Large, 2),
        (Plain, 4),
    ];
    walk(
        mixed(&short),
        (1..=240).filter(|h| heights(*h)),
        "short ones",
    );
    let long = [(Plain, 7), (Large, 5), (List, 4), (Code, 2), (LargeList, 3)];
    walk(mixed(&long), (1..=320).filter(|h| heights(*h)), "long ones")
}
/// An area that goes on below the window shows a person only what is in the window.
#[test]
fn an_area_that_is_partly_outside_the_window_shows_its_lines() {
    partly_outside(some)
}
fn partly_outside(heights: impl Fn(u32) -> bool) {
    let s = english();
    for looks in [[Plain; 2], [Large; 2], [Code, LargeList]] {
        for h in (41..=110).filter(|h| heights(*h)) {
            let mut t = Tree::new(1, Kind::Column).unwrap();
            t.add(1, Node::new(5, Kind::Canvas).min(10, 40)).unwrap();
            t.add(1, Node::new(AREA, Kind::Scroll).min(0, 60)).unwrap();
            for (look, id) in looks.into_iter().zip(FIRST..) {
                t.add(AREA, text(look, id, 9)).unwrap()
            }
            let size = (200, h);
            look(&mut t, size, &[AREA], &s);
            let r = t.nodes[&AREA].rect;
            let (from, to) = view(&t, AREA);
            if from == to {
                continue;
            }
            assert!(r.h >= 60 && from == r.y.into());
            t.focus(AREA).unwrap();
            for (way, act) in &ACTS[..4] {
                let seen = go(&mut t, size, &[AREA], &s, |t| act(t, true));
                // The end of the text stays below the window.
                let whole = all_of(&t, |row| row.3 - row.2 <= to - from && row.3 <= to);
                assert!(seen.is_superset(&whole), "{looks:?}, {h} high, {way}");
                assert!(!whole.is_empty() || to - from < 28);
                let seen = go(&mut t, size, &[AREA], &s, |t| act(t, false));
                assert!(seen.is_superset(&whole), "{looks:?}, {h} high, {way}, up");
                assert_eq!(t.nodes[&AREA].scroll, 0)
            }
        }
    }
}
/// The area with the focus moves first, and then the one around it.
#[test]
fn every_line_around_and_in_an_inner_area_is_whole_somewhere_on_the_way() {
    around_and_in(some)
}
fn around_and_in(heights: impl Fn(u32) -> bool) {
    let s = english();
    for looks in [[Plain; 3], [Large, Plain, Large], [Code, LargeList, Plain]] {
        for h in (1..=200).filter(|h| heights(*h)) {
            let mut t = area(vec![text(looks[0], FIRST, 9)]);
            t.add(AREA, Node::new(INNER, Kind::Scroll).min(0, 60))
                .unwrap();
            t.add(INNER, text(looks[1], FIRST + 1, 12)).unwrap();
            t.add(AREA, text(looks[2], FIRST + 2, 9)).unwrap();
            let size = (200, h);
            let both = [AREA, INNER];
            look(&mut t, size, &both, &s);
            let whole = all_of(&t, |row| row.3 - row.2 <= h.into());
            t.focus(INNER).unwrap();
            for (way, act) in &ACTS[..2] {
                for down in [true, false] {
                    let seen = go(&mut t, size, &both, &s, |t| act(t, down));
                    let lost: Vec<_> = whole.difference(&seen).collect();
                    assert!(
                        lost.is_empty(),
                        "{looks:?}, {h} high, {way}, {down}: {lost:?}"
                    )
                }
            }
        }
    }
}
/// Two keys can come before the next picture, also with a new window between them. The second one goes as
/// far as if the first had been shown.
#[test]
fn a_step_before_the_next_layout_goes_as_far() {
    before_the_next_layout(some)
}
fn before_the_next_layout(heights: impl Fn(u32) -> bool) {
    let s = english();
    let make = || {
        let looks = [(Large, 5), (Plain, 6), (LargeList, 4), (Code, 9)].into_iter();
        area(
            looks
                .zip(FIRST..)
                .map(|((look, count), id)| text(look, id, count))
                .collect(),
        )
    };
    for h in (30..=140).filter(|h| heights(*h)) {
        for by in [Step::Lines(1), Step::Pages(1), Step::Lines(-3)] {
            for rebuilt in [false, true] {
                let mut places = [true, false].map(|laid_out| {
                    let mut t = make();
                    t.layout(200, h, 1, &s).unwrap();
                    t.focus(AREA).unwrap();
                    if let Step::Lines(-3) = by {
                        t.step(Step::End);
                    }
                    t.layout(200, h, 1, &s).unwrap();
                    let steps = (0..4).map(|_| {
                        t.step(by);
                        if rebuilt {
                            let mut old = std::mem::replace(&mut t, make());
                            t.retain_controls(&old);
                            t.adopt(&mut old);
                            t.focus(AREA).unwrap();
                        }
                        if laid_out {
                            t.layout(200, h, 1, &s).unwrap()
                        }
                        t.nodes[&AREA].scroll
                    });
                    steps.collect::<Vec<_>>()
                });
                let [shown, at_once] = &mut places;
                assert_eq!(shown, at_once, "{h} high, {by:?}, {rebuilt}")
            }
        }
    }
}
/// What an inner area does not show makes no step shorter, and one that is out of view does not move.
#[test]
fn what_an_inner_area_hides_does_not_count() {
    let s = english();
    let mut t = area(vec![]);
    t.add(AREA, Node::new(INNER, Kind::Scroll).min(0, 60))
        .unwrap();
    t.add(INNER, text(Large, FIRST, 40)).unwrap();
    t.add(AREA, Node::new(5, Kind::Canvas).min(10, 1_000))
        .unwrap();
    let size = (200, 109);
    t.layout(size.0, size.1, 1, &s).unwrap();
    t.focus(AREA).unwrap();
    let page = size.1 - t.line();
    for at in 1..=5 {
        assert!(t.step(Step::Pages(1)));
        t.layout(size.0, size.1, 1, &s).unwrap();
        assert_eq!(t.nodes[&AREA].scroll, at * page)
    }
    t.step(Step::End);
    t.layout(size.0, size.1, 1, &s).unwrap();
    t.focus(INNER).unwrap();
    for by in [Step::Lines(1), Step::Pages(1)] {
        assert!(!t.step(by));
        assert_eq!(t.nodes[&INNER].scroll, 0)
    }
    // Up again is the way to it.
    assert!(t.step(Step::Pages(-1)));
    assert!(!t.nodes[&AREA].at_end)
}
/// Where no line has room, none can be seen whole, and a step is as long as in any other area.
#[test]
fn a_view_lower_than_a_line_takes_no_smaller_steps() {
    lower_than_a_line(some)
}
fn lower_than_a_line(heights: impl Fn(u32) -> bool) {
    let s = english();
    for h in (1..28).filter(|h| heights(*h)) {
        let mut t = area(vec![text(Large, FIRST, 9)]);
        t.layout(200, h, 1, &s).unwrap();
        t.focus(AREA).unwrap();
        for at in 1..=4 {
            t.step(Step::Lines(1));
            t.layout(200, h, 1, &s).unwrap();
            assert_eq!(t.nodes[&AREA].scroll, at * t.line())
        }
    }
}
/// It stops at the first line that was not whole, and at nothing else: not at the end of a text, not at a
/// line that the edge of an inner area cuts, and not at what is out of view altogether.
#[test]
fn a_step_is_as_long_as_it_can_be() {
    steps_are_as_long_as_they_can_be(some)
}
fn steps_are_as_long_as_they_can_be(heights: impl Fn(u32) -> bool) {
    let s = english();
    let canvas = |id| Node::new(id, Kind::Canvas).min(10, 70);
    for h in (30..=200).filter(|h| heights(*h)) {
        for down_in in [0, 5, 40] {
            let mut t = area(vec![
                text(Large, FIRST, 3),
                canvas(5),
                text(Code, FIRST + 1, 4),
            ]);
            t.add(AREA, Node::new(INNER, Kind::Scroll).min(0, 60))
                .unwrap();
            t.add(INNER, text(Large, FIRST + 2, 9)).unwrap();
            for node in [canvas(6), text(Plain, FIRST + 3, 5), canvas(7)] {
                t.add(AREA, node).unwrap()
            }
            t.layout(200, h, 1, &s).unwrap();
            t.scroll(INNER, down_in).unwrap();
            t.focus(AREA).unwrap();
            for by in [
                Step::Lines(1),
                Step::Lines(-1),
                Step::Lines(3),
                Step::Lines(-3),
                Step::Pages(1),
                Step::Pages(-1),
            ] {
                let (line, page) = (t.line() as i32, (h - t.line()).max(t.line()) as i32);
                let far = match by {
                    Step::Lines(count) => count * line,
                    Step::Pages(count) => count * page,
                    _ => unreachable!(),
                };
                t.step(if far > 0 { Step::Home } else { Step::End });
                t.layout(200, h, 1, &s).unwrap();
                loop {
                    let (from, to) = view(&t, AREA);
                    let mut most = i64::from(far.abs());
                    for (id, _, top, end) in rows(&t, AREA) {
                        // An inner area shows only what is whole in it.
                        let around = &t.nodes[&t.nodes[&id].parent.unwrap()];
                        let (first, last) = (i64::from(around.rect.y), i64::from(around.rect.h));
                        let inner =
                            around.kind == Kind::Scroll && t.nodes[&id].parent != Some(AREA);
                        if inner && (top < first || end > first + last) || end - top > to - from {
                            continue;
                        }
                        if far > 0 && end > to {
                            most = most.min(top - from)
                        } else if far < 0 && top < from {
                            most = most.min(to - end)
                        }
                    }
                    let n = &t.nodes[&AREA];
                    let (before, last) = (i64::from(n.scroll), i64::from(n.overflow));
                    let there = (before + most * i64::from(far.signum())).clamp(0, last);
                    let moved = t.step(by);
                    let what = format!("{h} high, {down_in} down inside, {by:?} from {before}");
                    assert_eq!(i64::from(t.nodes[&AREA].scroll), there, "{what}");
                    if !moved {
                        break;
                    }
                    t.layout(200, h, 1, &s).unwrap()
                }
            }
        }
    }
}
/// Nothing brings more of it into view, so it moves although a line has no room.
#[test]
fn a_strip_moves_if_nothing_around_it_can() {
    let s = english();
    // The window ends 10 points below the top of the inner area. The outer one has no more to show.
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(5, Kind::Canvas).min(10, 40)).unwrap();
    t.add(1, Node::new(AREA, Kind::Scroll).min(0, 60)).unwrap();
    t.add(AREA, Node::new(INNER, Kind::Scroll).min(0, 60))
        .unwrap();
    t.add(INNER, text(Plain, FIRST, 9)).unwrap();
    t.layout(200, 40 + s.theme.spacing as u32 + 10, 1, &s)
        .unwrap();
    let (area, inner) = (&t.nodes[&AREA], &t.nodes[&INNER]);
    assert_eq!((area.overflow, inner.clip.h, inner.rect.h), (0, 10, 60));
    t.focus(INNER).unwrap();
    assert!(t.step(Step::Lines(1)));
    assert_eq!(t.nodes[&INNER].scroll, t.line())
}
/// A text that is not shown has no line for which an area would have to wait.
#[test]
fn a_hidden_text_makes_no_area_wait() {
    let s = english();
    for hidden in [false, true] {
        let mut t = area(vec![]);
        t.add(AREA, Node::new(INNER, Kind::Scroll).min(0, 60))
            .unwrap();
        t.add(INNER, text(Large, FIRST, 2)).unwrap();
        t.add(INNER, text(Plain, FIRST + 1, 9)).unwrap();
        t.add(AREA, Node::new(5, Kind::Canvas).min(10, 500))
            .unwrap();
        // A line of the plain text has room in it, and none of the large one.
        t.layout(200, 22, 1, &s).unwrap();
        t.show(FIRST, !hidden).unwrap();
        t.layout(200, 22, 1, &s).unwrap();
        t.focus(INNER).unwrap();
        assert!(t.step(Step::Lines(1)));
        let moved = [INNER, AREA].map(|id| t.nodes[&id].scroll > 0);
        assert_eq!(moved, [hidden, !hidden])
    }
}
