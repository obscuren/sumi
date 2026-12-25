use super::*;

pub(super) fn english() -> Rc<Snapshot> {
    Appearance::new(1).snapshot()
}
pub(super) fn arabic() -> Rc<Snapshot> {
    let mut a = Appearance::new(1);
    a.update(1, 2, "locale=ar").unwrap();
    a.snapshot()
}
/// Boxes of 40 pixels with the ids from `first`, and 4 between two of them.
fn boxes(first: Id, count: u64) -> Vec<Part> {
    let one = |id| Part {
        min: (20, 40),
        ..part(id, Kind::Canvas, "", vec![])
    };
    (first..first + count).map(one).collect()
}
/// A scroll area of 100 pixels with 10 boxes from 100, below a field.
fn area() -> Part {
    let parts = vec![
        part(2, Kind::Field, "", vec![]),
        Part {
            grow: 1,
            ..part(3, Kind::Scroll, "", boxes(100, 10))
        },
    ];
    part(1, Kind::Column, "", parts)
}
fn laid_out(window: &Part, s: &Snapshot) -> Tree {
    let mut t = window.build();
    t.layout(301, 160, 1, s).unwrap();
    t
}
fn middle(r: Rect) -> (i32, i32) {
    (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
}
fn again(t: &mut Tree, s: &Snapshot) {
    t.layout(301, 160, 1, s).unwrap();
}

#[test]
fn the_wheel_moves_the_innermost_that_can() {
    let s = english();
    let mut window = area();
    // An inner area with more than fits, and one that shows all it has.
    let inner = |id, count| part(id, Kind::Scroll, "", boxes(id * 100, count));
    window.parts[1].parts.insert(0, inner(4, 5));
    window.parts[1].parts.insert(1, inner(5, 1));
    for p in &mut window.parts[1].parts[..2] {
        p.min = (0, 50);
    }
    let mut t = laid_out(&window, &s);
    let (x, y) = middle(t.bounds(4).unwrap());
    assert!(t.wheel(x, y, 1));
    let line = t.nodes[&4].scroll;
    assert!(line > 10);
    again(&mut t, &s);
    assert!(t.wheel(x, y, 2));
    assert_eq!((t.nodes[&4].scroll, t.nodes[&3].scroll), (3 * line, 0));
    again(&mut t, &s);
    // The other one has nothing to scroll, so the area around it moves.
    let (x, y) = middle(t.bounds(5).unwrap());
    assert!(t.wheel(x, y, 1));
    assert_eq!((t.nodes[&4].scroll, t.nodes[&3].scroll), (3 * line, line));
    again(&mut t, &s);
    // Nothing is beside the window or above the area.
    assert!(!t.wheel(-1, 50, 1));
    assert!(!t.wheel(5, 5, 1));
}
#[test]
fn at_the_end_the_wheel_moves_the_outer_one() {
    let s = english();
    let mut window = area();
    let mut inner = part(4, Kind::Scroll, "", boxes(400, 2));
    inner.min = (0, 50);
    window.parts[1].parts.insert(0, inner);
    let mut t = laid_out(&window, &s);
    let (x, y) = middle(t.bounds(4).unwrap());
    // It goes to the end, and no part of that turn moves the outer one.
    assert!(t.wheel(x, y, 100));
    assert_eq!((t.nodes[&4].scroll, t.nodes[&3].scroll), (34, 0));
    again(&mut t, &s);
    assert!(t.wheel(x, y, 1));
    assert!(t.nodes[&3].scroll > 0);
    again(&mut t, &s);
    // Up again, the inner one is first once more, and at the top nothing moves.
    assert!(t.wheel(x, 40, -100));
    assert_eq!(t.nodes[&4].scroll, 0);
    again(&mut t, &s);
    assert!(t.wheel(x, 40, -100));
    again(&mut t, &s);
    t.take_damage();
    assert!(!t.wheel(x, 40, -100));
    assert_eq!(t.take_damage(), None);
}
#[test]
fn the_wheel_moves_the_rows_of_a_list_and_then_the_area() {
    let s = english();
    let mut window = area();
    let mut list = part(4, Kind::List, "", vec![]);
    list.rows = (1..=20).map(|i| (i, "item".into())).collect();
    window.parts[1].parts.insert(0, list);
    let mut t = window.build();
    t.layout(301, 260, 1, &s).unwrap();
    let (x, y) = middle(t.bounds(4).unwrap());
    t.press(x, y);
    t.release(x, y);
    let chosen = t.chosen(4);
    assert!(t.wheel(x, y, 3));
    assert_eq!(t.nodes[&4].first_row(), 3);
    assert!(t.wheel(x, y, 100));
    assert_eq!((t.nodes[&4].first_row(), t.nodes[&3].scroll), (12, 0));
    // A rebuild or a change of size leaves the rows there, though the chosen one is out of sight.
    let mut t = window.rebuild(&mut t);
    t.layout(301, 250, 1, &s).unwrap();
    assert_eq!((t.nodes[&4].first_row(), t.chosen(4)), (12, chosen));
    assert!(t.wheel(x, y, 3));
    assert!(t.nodes[&3].scroll > 0);
    // Choosing by key brings the chosen row back.
    t.focus(4).unwrap();
    let next = t.choose(false).unwrap();
    assert_eq!(Some(next), chosen.map(|row| row + 1));
    assert!(t.nodes[&4].first_row() < next as usize);
}
#[test]
fn a_list_without_a_chosen_row_stays_where_it_is() {
    let s = english();
    let mut list = part(2, Kind::List, "", vec![]);
    list.rows = (1..=30).map(|i| (i, "item".into())).collect();
    list.grow = 1;
    let mut window = part(1, Kind::Column, "", vec![list]);
    for chosen in [false, true] {
        let mut t = window.build();
        t.layout(301, 215, 1, &s).unwrap();
        let (r, line) = (t.nodes[&2].rect, t.nodes[&2].line_height as i32);
        if chosen {
            t.press(r.x + 5, r.y + 5);
            t.release(r.x + 5, r.y + 5);
            assert_eq!(t.chosen(2), Some(1));
        }
        assert!(t.wheel(r.x + 5, r.y + 5, 100));
        t.layout(301, 215, 1, &s).unwrap();
        let first = t.nodes[&2].first_row();
        assert!(first > 0);
        // Below the last whole row there is no row, and a click there changes nothing.
        let below = r.y + (30 - first as i32) * line + 1;
        assert!(contains(r, r.x + 5, below));
        t.press(r.x + 5, below);
        assert_eq!(t.release(r.x + 5, below), None);
        t.layout(301, 215, 1, &s).unwrap();
        assert_eq!(t.nodes[&2].first_row(), first);
        assert_eq!(t.chosen(2), chosen.then_some(1));
        let mut t = window.rebuild(&mut t);
        t.layout(301, 210, 1, &s).unwrap();
        assert_eq!(t.nodes[&2].first_row(), first);
    }
    // The same when the chosen row is removed, by either way to do that.
    let mut t = window.build();
    t.layout(301, 215, 1, &s).unwrap();
    t.focus(2).unwrap();
    assert_eq!(t.choose(true), Some(30));
    let first = t.nodes[&2].first_row();
    window.parts[0].rows.pop();
    let mut u = window.rebuild(&mut t);
    let rows: Vec<_> = window.parts[0]
        .rows
        .iter()
        .map(|(id, text)| (*id, text.as_str()))
        .collect();
    t.items(2, &rows).unwrap();
    for t in [&mut t, &mut u] {
        t.layout(301, 215, 1, &s).unwrap();
        assert_eq!((t.nodes[&2].first_row(), t.chosen(2)), (first - 1, None));
    }
}
#[test]
fn the_wheel_works_over_disabled_elements_but_not_behind_a_dialog() {
    let s = english();
    let mut window = area();
    window.parts[1].parts.push(part(50, Kind::Dialog, "", {
        let mut inner = part(51, Kind::Scroll, "", boxes(500, 4));
        inner.min = (0, 40);
        vec![inner]
    }));
    let mut t = laid_out(&window, &s);
    let (x, y) = middle(t.bounds(100).unwrap());
    t.enable(100, false).unwrap();
    assert!(t.wheel(x, y, 1));
    t.enable(3, false).unwrap();
    again(&mut t, &s);
    assert!(!t.wheel(x, y, 1));
    t.enable(3, true).unwrap();
    t.scroll(3, i32::MAX).unwrap();
    again(&mut t, &s);
    t.modal(Some(50)).unwrap();
    let before = t.nodes[&3].scroll;
    let (x, y) = middle(t.bounds(51).unwrap());
    assert!(!t.wheel(x, y, -1));
    assert!(t.wheel(x, y, 100));
    again(&mut t, &s);
    assert!(!t.wheel(x, y, 1));
    assert_eq!(t.nodes[&3].scroll, before);
}
#[test]
fn a_scroll_bar_needs_something_to_scroll() {
    for s in [english(), arabic()] {
        let mut window = area();
        window.parts[1].parts.truncate(2);
        let mut t = laid_out(&window, &s);
        assert_eq!(t.nodes[&3].bar, EMPTY);
        assert_eq!(t.bounds(100).unwrap().w, 301);
        assert!(t.focus(3).is_err());
        // One more is too much. The bar gets its own room, on the side where a line ends.
        window.parts[1].parts = boxes(100, 4);
        let mut t = window.rebuild(&mut t);
        again(&mut t, &s);
        let (bar, row) = (t.nodes[&3].bar, t.bounds(100).unwrap());
        assert_eq!((bar.y, bar.h), (t.nodes[&3].rect.y, t.nodes[&3].rect.h));
        assert_eq!(bar.w + row.w, 301);
        if s.locale.rtl() {
            assert_eq!((bar.x, row.x), (0, bar.w as i32));
        } else {
            assert_eq!((bar.x, row.x), (row.w as i32, 0));
        }
        let (x, y) = middle(bar);
        assert_eq!(t.hit(x, y), Some(3));
        t.focus(3).unwrap();
        // When all fits again, the bar goes, and the focus with it.
        t.layout(301, 400, 1, &s).unwrap();
        assert_eq!((t.nodes[&3].bar, t.focused()), (EMPTY, None));
    }
}
#[test]
fn the_handle_shows_the_part_and_is_never_too_small() {
    let s = english();
    for count in [4, 10, 100, 3_000] {
        let mut window = area();
        window.parts[1].parts = boxes(100, count);
        let mut t = laid_out(&window, &s);
        let (bar, handle) = (t.nodes[&3].bar, t.nodes[&3].handle());
        let all = 44 * count as u32 - 4;
        assert_eq!(handle.h, (bar.h * bar.h / all).max(16), "{count}");
        assert_eq!(handle.y, bar.y);
        t.scroll(3, i32::MAX).unwrap();
        again(&mut t, &s);
        let handle = t.nodes[&3].handle();
        assert_eq!(handle.y + handle.h as i32, bar.y + bar.h as i32);
    }
}
#[test]
fn dragging_the_handle_reaches_the_last_row() {
    for s in [english(), arabic()] {
        for count in [4, 10, 3_000] {
            let mut window = area();
            window.parts[1].parts = boxes(100, count);
            let mut t = laid_out(&window, &s);
            t.focus(2).unwrap();
            let handle = t.nodes[&3].handle();
            let (x, y) = (handle.x + 3, handle.y + 5);
            t.press(x, y);
            assert_eq!(t.dragging(), Some(3));
            // The pointer stays on the same spot of the handle, wherever it is beside the bar.
            let travel = (t.nodes[&3].bar.h - handle.h) as i32;
            for (dx, dy) in [(0, 1), (-90, travel / 2), (400, travel - 1)] {
                t.drag(x + dx, y + dy);
                again(&mut t, &s);
                assert_eq!(t.nodes[&3].handle().y, handle.y + dy, "{count}");
            }
            t.drag(x, 5_000);
            again(&mut t, &s);
            let (last, bar) = (t.bounds(99 + count).unwrap(), t.nodes[&3].bar);
            assert_eq!((last.y + last.h as i32, last.h), (bar.y + bar.h as i32, 40));
            t.drag(x, -5_000);
            again(&mut t, &s);
            assert_eq!(t.nodes[&3].scroll, 0);
            assert_eq!(t.release(x, -5_000), None);
            // It is over, and the field kept the focus.
            t.drag(x, 5_000);
            assert_eq!(t.nodes[&3].scroll, 0);
            assert_eq!((t.dragging(), t.focused()), (None, Some(2)));
        }
    }
}
#[test]
fn holding_the_handle_still_moves_nothing() {
    let s = english();
    let mut window = area();
    window.parts[1].parts = boxes(100, 3_000);
    let mut t = laid_out(&window, &s);
    // One pixel of the bar stands for more than a thousand here.
    t.scroll(3, 40_321).unwrap();
    again(&mut t, &s);
    let (x, y) = middle(t.nodes[&3].handle());
    t.press(x, y);
    t.drag(x + 1, y);
    assert_eq!(t.nodes[&3].scroll, 40_321);
}
#[test]
fn a_press_beside_the_handle_moves_a_page() {
    let s = english();
    let mut t = laid_out(&area(), &s);
    let bar = t.nodes[&3].bar;
    let (x, bottom) = (bar.x + 2, bar.y + bar.h as i32 - 1);
    t.press(x, bottom);
    let page = t.nodes[&3].scroll;
    // A line of the page before stays in sight.
    assert!(page < bar.h && page > bar.h - 30, "{page}");
    assert_eq!((t.dragging(), t.focused()), (None, None));
    again(&mut t, &s);
    assert_eq!(t.release(x, bottom), None);
    t.press(x, bar.y);
    assert_eq!(t.nodes[&3].scroll, 0);
}
#[test]
fn a_click_in_an_area_focuses_it() {
    let s = english();
    let mut window = area();
    window.parts[1].parts[0] = part(100, Kind::Button, "Go", vec![]);
    let mut t = laid_out(&window, &s);
    for (id, focus) in [(101, 3), (100, 100), (2, 2)] {
        let (x, y) = middle(t.bounds(id).unwrap());
        t.press(x, y);
        t.release(x, y);
        assert_eq!(t.focused(), Some(focus));
    }
    // A split around it takes the focus only by its divider and by keys.
    let mut halves = part(5, Kind::Split(500), "", boxes(500, 1));
    halves.parts.push(part(6, Kind::Scroll, "", boxes(600, 1)));
    window.parts[1].parts.insert(0, halves);
    let mut t = laid_out(&window, &s);
    for id in [500, 600] {
        let (x, y) = middle(t.bounds(id).unwrap());
        t.focus(2).unwrap();
        t.press(x, y);
        assert_eq!(t.focused(), Some(3));
    }
}
/// A split of two boxes with a minimum of 60 and 40 pixels.
fn split(share: u16) -> Part {
    let mut parts = boxes(10, 2);
    parts[0].min.0 = 60;
    parts[1].min.0 = 40;
    part(1, Kind::Split(share), "", parts)
}
#[test]
fn the_splitter_follows_the_pointer_and_keeps_minimums() {
    for s in [english(), arabic()] {
        let mut t = laid_out(&split(500), &s);
        let first = |t: &Tree| t.bounds(10).unwrap().w as i32;
        let (x, y) = middle(t.nodes[&1].bar);
        let start = first(&t);
        // In a locale that runs to the left, the first part is on the right.
        let ahead = if s.locale.rtl() { -1 } else { 1 };
        t.press(x, y);
        assert_eq!(t.dragging(), Some(1));
        for by in [1, 2, 37, -61, 0] {
            t.drag(x + ahead * by, y - 500);
            again(&mut t, &s);
            assert_eq!(first(&t), start + by);
            assert_eq!(middle(t.nodes[&1].bar).0, x + ahead * by);
        }
        // Past a minimum it stops, and it comes back with the pointer.
        for (by, w) in [(-5_000, 60), (5_000, 301 - 4 - 40), (10, start + 10)] {
            t.drag(x + ahead * by, y);
            again(&mut t, &s);
            assert_eq!(first(&t), w);
        }
        assert_eq!(t.release(x, y), None);
        t.drag(x, y);
        again(&mut t, &s);
        assert_eq!((first(&t), t.focused()), (start + 10, None));
        // With no room for both minimums nothing moves.
        t.layout(90, 50, 1, &s).unwrap();
        let share = t.share(1);
        let (x, y) = middle(t.nodes[&1].bar);
        t.press(x, y);
        t.drag(x - 30, y);
        assert_eq!(t.share(1), share);
    }
}
/// The outermost pixels where the divider is taken, on the left and on the right.
fn ends(t: &Tree) -> (i32, i32) {
    let bar = t.nodes[&1].bar;
    (bar.x - 4, bar.x + bar.w as i32 + 3)
}
#[test]
fn a_press_beside_the_divider_drags_it_without_a_jump() {
    let mut window = split(500);
    for p in &mut window.parts {
        p.kind = Kind::Button
    }
    for (s, scale) in [(english(), 1), (arabic(), 1), (english(), 2), (arabic(), 2)] {
        for right in [false, true] {
            let mut t = window.build();
            t.layout(301, 160, scale, &s).unwrap();
            let bar = t.nodes[&1].bar;
            assert_eq!(bar.w, 4);
            let (x, out) = if right {
                (ends(&t).1, 1)
            } else {
                (ends(&t).0, -1)
            };
            // The element there is not pressed, and not even one that is disabled is in the way.
            let part = t.hit(x, 50).unwrap();
            assert_ne!(part, 1);
            for enabled in [true, false] {
                t.enable(part, enabled).unwrap();
                t.press(x, 50);
                assert_eq!(
                    (t.dragging(), t.pressed.map(|p| p.on), t.focused()),
                    (Some(1), None, None)
                );
                t.drag(x, 90);
                t.layout(301, 160, scale, &s).unwrap();
                assert_eq!(t.nodes[&1].bar, bar);
                t.drag(x + 7, 90);
                t.layout(301, 160, scale, &s).unwrap();
                assert_eq!(t.nodes[&1].bar.x, bar.x + 7);
                t.drag(x, 90);
                t.layout(301, 160, scale, &s).unwrap();
                assert_eq!(t.release(x, 90), None);
            }
            t.enable(part, true).unwrap();
            // One pixel further out is the element.
            t.press(x + out, 50);
            assert_eq!((t.dragging(), t.pressed.map(|p| p.on)), (None, Some(part)));
            assert_eq!(t.release(x + out, 50), Some(part));
        }
        // A disabled split stays as it is.
        let mut t = window.build();
        t.enable(1, false).unwrap();
        t.layout(301, 160, scale, &s).unwrap();
        for x in [ends(&t).0, ends(&t).0 + 5] {
            t.press(x, 50);
            assert_eq!(t.dragging(), None);
        }
    }
}
#[test]
fn a_scroll_bar_beside_the_divider_wins() {
    // The bar of the first part is beside the divider in both directions of the text.
    let mut window = split(500);
    window.parts[0] = part(3, Kind::Scroll, "", boxes(100, 10));
    for s in [english(), arabic()] {
        let mut t = laid_out(&window, &s);
        let (left, right) = ends(&t);
        let (on_bar, on_part) = if s.locale.rtl() {
            (right, left)
        } else {
            (left, right)
        };
        let (bar, divider) = (t.nodes[&3].bar, t.nodes[&1].bar);
        assert!(contains(bar, on_bar, 5));
        t.press(on_bar, 5);
        assert_eq!(t.dragging(), Some(3));
        t.drag(on_bar, 25);
        again(&mut t, &s);
        assert!(t.nodes[&3].scroll > 0);
        // Beside the handle it moves a page.
        t.release(on_bar, 25);
        let before = t.nodes[&3].scroll;
        t.press(on_bar, 155);
        assert_eq!(t.dragging(), None);
        again(&mut t, &s);
        assert!(t.nodes[&3].scroll > before);
        // Not even a disabled one leaves its place to the divider.
        t.enable(3, false).unwrap();
        t.press(on_bar, 5);
        assert_eq!(t.dragging(), None);
        t.press(on_part, 5);
        assert_eq!(t.dragging(), Some(1));
        assert_eq!(t.nodes[&1].bar, divider);
    }
}
#[test]
fn a_press_ends_a_composition_but_looking_for_a_bar_does_not() {
    let s = english();
    let mut window = area();
    window.parts.push(part(4, Kind::Label, "Label", vec![]));
    let mut t = laid_out(&window, &s);
    let on_label = middle(t.bounds(4).unwrap());
    let on_bar = middle(t.nodes[&3].handle());
    let composed = |t: &Tree| t.nodes[&2].field.display(false).text.to_string();
    t.focus(2).unwrap();
    for (at, taken) in [(on_bar, true), (on_label, false)] {
        t.edit(Edit::Preedit("kana")).unwrap();
        assert_eq!(
            (t.bar_at(at.0, at.1).is_some(), t.press_bar(at.0, at.1)),
            (taken, taken)
        );
        assert_eq!(composed(&t).is_empty(), taken);
        t.press(at.0, at.1);
        assert!(composed(&t).is_empty());
        t.release(at.0, at.1);
    }
}
#[test]
fn the_wheel_does_nothing_while_a_bar_is_held() {
    let s = english();
    let mut t = laid_out(&area(), &s);
    let (x, y) = middle(t.nodes[&3].handle());
    t.press(x, y);
    assert!(!t.wheel(x, y, 3));
    again(&mut t, &s);
    assert_eq!(t.nodes[&3].scroll, 0);
    t.release(x, y);
    assert!(t.wheel(x, y, 3));
}
#[test]
fn page_keys_on_a_list_never_move_only_its_view() {
    let s = english();
    let mut window = area();
    let mut list = part(4, Kind::List, "", vec![]);
    list.rows = (1..=20).map(|i| (i, "item".into())).collect();
    window.parts[1].parts.insert(0, list);
    let mut t = window.build();
    t.layout(301, 260, 1, &s).unwrap();
    t.focus(4).unwrap();
    t.choose(false);
    // They are for the area around it, and the row that the keys move stays in the list's view.
    for (pages, moves) in [(1, true), (-1, true), (-1, false)] {
        assert_eq!(t.step(Step::Pages(pages)), moves);
        t.layout(301, 260, 1, &s).unwrap();
        assert_eq!(
            (t.nodes[&4].first_row(), t.nodes[&3].scroll > 0),
            (0, pages > 0)
        );
    }
    // Without an area around it nothing moves.
    let mut list = window.parts.remove(1).parts.remove(0);
    list.id = 5;
    window.parts.push(list);
    let mut t = window.build();
    t.layout(301, 160, 1, &s).unwrap();
    t.focus(5).unwrap();
    assert!(!t.step(Step::Pages(1)));
    assert_eq!(t.nodes[&5].first_row(), 0);
}
#[test]
fn content_that_was_hidden_comes_back_where_it_was() {
    let s = english();
    let mut t = laid_out(&area(), &s);
    t.wheel(20, 100, 3);
    again(&mut t, &s);
    let (scroll, first) = (t.nodes[&3].scroll, t.nodes[&100].rect);
    assert!(scroll > 0);
    for shown in [false, true] {
        for id in 100..110 {
            t.show(id, shown).unwrap();
        }
        again(&mut t, &s);
    }
    assert_eq!((t.nodes[&3].scroll, t.nodes[&100].rect), (scroll, first));
}
#[test]
fn a_list_with_other_rows_starts_at_the_top() {
    let s = english();
    let rows = |ids: std::ops::Range<Id>| ids.map(|i| (i, "item".to_owned())).collect::<Vec<_>>();
    let mut window = part(1, Kind::Column, "", vec![part(2, Kind::List, "", vec![])]);
    let first_after = |window: &mut Part, now: std::ops::Range<Id>, rebuild: bool| {
        window.parts[0].rows = rows(1..41);
        let mut t = laid_out(window, &s);
        t.wheel(5, 5, 9);
        again(&mut t, &s);
        assert_eq!(t.nodes[&2].first_row(), 9);
        window.parts[0].rows = rows(now);
        if rebuild {
            t = window.rebuild(&mut t);
        } else {
            let rows = window.parts[0].rows.iter();
            let rows: Vec<_> = rows.map(|(id, text)| (*id, text.as_str())).collect();
            t.items(2, &rows).unwrap();
        }
        again(&mut t, &s);
        t.nodes[&2].first_row()
    };
    for rebuild in [true, false] {
        assert_eq!(first_after(&mut window, 41..81, rebuild), 0);
        assert_eq!(first_after(&mut window, 0..0, rebuild), 0);
        // One row that stays is enough to stay.
        assert_eq!(first_after(&mut window, 40..80, rebuild), 9);
        assert_eq!(first_after(&mut window, 1..61, rebuild), 9);
    }
}
#[test]
fn rows_added_or_removed_above_leave_a_list_where_it_is() {
    let s = english();
    let mut window = part(1, Kind::Column, "", vec![part(2, Kind::List, "", vec![])]);
    let mut first_after = |down: i32, now: Vec<Id>, rebuild: bool| {
        let rows = |ids: Vec<Id>| ids.into_iter().map(|i| (i, "item".to_owned())).collect();
        window.parts[0].rows = rows((1..41).collect());
        let mut t = laid_out(&window, &s);
        t.wheel(5, 5, down);
        again(&mut t, &s);
        window.parts[0].rows = rows(now);
        if rebuild {
            t = window.rebuild(&mut t);
        } else {
            let rows = window.parts[0].rows.iter();
            let rows: Vec<_> = rows.map(|(id, text)| (*id, text.as_str())).collect();
            t.items(2, &rows).unwrap();
        }
        again(&mut t, &s);
        let n = &t.nodes[&2];
        n.rows[n.first_row()].0
    };
    for rebuild in [true, false] {
        // The tenth row is on top. Three come above it, and then five go.
        let more = (101..104).chain(1..41).collect();
        assert_eq!(first_after(9, more, rebuild), 10);
        assert_eq!(first_after(9, (6..41).collect(), rebuild), 10);
        // Without the two on top the next one stays where it was, so two come from above.
        let without = (1..41).filter(|id| ![10, 11].contains(id)).collect();
        assert_eq!(first_after(9, without, rebuild), 8);
        // Sorted the other way, the list goes with that row.
        assert_eq!(first_after(9, (1..41).rev().collect(), rebuild), 10);
        // At the very top a new row shows.
        assert_eq!(first_after(0, (1..42).rev().collect(), rebuild), 41);
        // The end is still the end.
        assert_eq!(first_after(99, (30..41).collect(), rebuild), 33);
    }
}
#[test]
fn between_two_dividers_the_one_under_the_pointer_is_taken() {
    // The inner split fills the second part, and its first part is as narrow as can be.
    let s = english();
    let mut window = split(500);
    let mut inner = part(20, Kind::Split(0), "", boxes(200, 2));
    inner.parts[0].min.0 = 2;
    window.parts[1] = inner;
    let mut t = laid_out(&window, &s);
    let (outer, inner) = (t.nodes[&1].bar, t.nodes[&20].bar);
    assert_eq!(inner.x - outer.x, 6);
    for (bar, id) in [(outer, 1), (inner, 20)] {
        for x in bar.x..bar.x + bar.w as i32 {
            t.press(x, 50);
            assert_eq!(t.dragging(), Some(id));
        }
    }
}
#[test]
fn a_split_without_two_parts_has_no_divider() {
    let s = english();
    let mut t = laid_out(&split(500), &s);
    t.focus(1).unwrap();
    t.show(11, false).unwrap();
    again(&mut t, &s);
    assert_eq!((t.nodes[&1].bar, t.focused()), (EMPTY, None));
}
#[test]
fn a_drag_goes_on_after_a_layout_and_a_rebuild() {
    let s = english();
    let mut window = area();
    let mut t = laid_out(&window, &s);
    let handle = t.nodes[&3].handle();
    let (x, y) = middle(handle);
    t.press(x, y);
    t.drag(x, y + 10);
    // Another size, new rows, and a text that changes while the button is down.
    t.layout(280, 160, 1, &s).unwrap();
    window.parts[1].parts.extend(boxes(200, 3));
    let mut t = window.rebuild(&mut t);
    again(&mut t, &s);
    t.set_label(3, "Rows").unwrap();
    assert_eq!(t.dragging(), Some(3));
    t.drag(x, 1_000);
    again(&mut t, &s);
    assert_eq!(t.nodes[&3].scroll, t.nodes[&3].overflow);
    assert_eq!(t.bounds(202).unwrap().h, 40);
    // Something else that is hidden does not end it. The area itself does.
    t.show(2, false).unwrap();
    assert_eq!(t.dragging(), Some(3));
    t.show(3, false).unwrap();
    assert_eq!(t.dragging(), None);

    let mut t = laid_out(&window, &s);
    t.press(x, y);
    window.parts.pop();
    assert_eq!(window.rebuild(&mut t).dragging(), None);
    t.remove(3).unwrap();
    assert_eq!(t.dragging(), None);
}
#[test]
fn the_view_stays_when_rows_are_added() {
    let s = english();
    let mut window = area();
    let mut t = laid_out(&window, &s);
    // In the middle, and at the end.
    for lines in [3, 1_000] {
        t.wheel(10, 100, lines);
        again(&mut t, &s);
        let before = t.nodes[&105].rect;
        let first = 200 + lines as Id;
        window.parts[1].parts.extend(boxes(first, 5));
        t = window.rebuild(&mut t);
        again(&mut t, &s);
        assert_eq!(t.nodes[&105].rect, before);
    }
}
#[test]
fn keys_move_a_focused_area() {
    let s = english();
    let mut t = laid_out(&area(), &s);
    t.focus(3).unwrap();
    let (view, end) = (t.nodes[&3].rect.h, t.nodes[&3].overflow);
    let mut at = |by| {
        let moved = t.step(by);
        again(&mut t, &s);
        (moved, t.nodes[&3].scroll)
    };
    let (_, line) = at(Step::Lines(1));
    assert!(line > 10 && line < 30);
    assert_eq!(at(Step::Lines(-1)), (true, 0));
    let (_, page) = at(Step::Pages(1));
    assert_eq!(page, view - line);
    assert_eq!(at(Step::Pages(-1)), (true, 0));
    assert_eq!(at(Step::End), (true, end));
    assert_eq!(at(Step::Pages(1)), (false, end));
    assert_eq!(at(Step::Home), (true, 0));
}
#[test]
fn tab_reaches_an_area_and_then_what_is_in_it() {
    let s = english();
    let mut window = area();
    for at in [0, 9] {
        let id = window.parts[1].parts[at].id;
        window.parts[1].parts[at] = part(id, Kind::Button, "Go", vec![]);
    }
    let mut t = laid_out(&window, &s);
    let order = [2, 3, 100, 109, 2];
    for id in order {
        assert_eq!(t.traverse(false), Some(id));
        again(&mut t, &s);
    }
    for &id in order.iter().rev().skip(1) {
        assert_eq!(t.traverse(true), Some(id));
        again(&mut t, &s);
    }
}
#[test]
fn focus_scrolls_into_view() {
    let s = english();
    // The last box is in an area of its own, which is out of sight too.
    let mut window = area();
    let mut inner = part(4, Kind::Scroll, "", boxes(400, 3));
    inner.min = (0, 60);
    inner.parts[2] = part(402, Kind::Button, "Go", vec![]);
    window.parts[1].parts.push(inner);
    let mut t = laid_out(&window, &s);
    t.focus(4).unwrap();
    assert_eq!(t.traverse(false), Some(402));
    again(&mut t, &s);
    let (clip, all) = (t.bounds(402).unwrap(), t.nodes[&402].rect);
    assert_eq!(clip, all);
    // What can be seen stays where it is.
    t.take_damage();
    t.reveal(402);
    assert_eq!(t.take_damage(), None);
    // From below, the first box comes to the top.
    t.reveal(100);
    again(&mut t, &s);
    assert_eq!(t.nodes[&3].scroll, 0);
    // Typing in a field that was scrolled away brings it back.
    let mut window = area();
    window.parts[1].parts[0] = part(100, Kind::Field, "", vec![]);
    let mut t = laid_out(&window, &s);
    t.focus(100).unwrap();
    t.wheel(20, 100, 100);
    again(&mut t, &s);
    t.edit(Edit::Insert("a")).unwrap();
    again(&mut t, &s);
    assert_eq!(t.nodes[&3].scroll, 0);
}
#[test]
fn a_chosen_row_scrolls_into_view() {
    let s = english();
    let mut window = area();
    let mut list = part(4, Kind::List, "", vec![]);
    list.rows = (1..=8).map(|i| (i, "item".into())).collect();
    window.parts[1].parts = vec![list];
    let mut t = laid_out(&window, &s);
    t.focus(4).unwrap();
    for i in 0..8 {
        t.choose(false);
        again(&mut t, &s);
        let (list, area) = (&t.nodes[&4], t.nodes[&3].rect);
        let y = list.rect.y + i * list.line_height as i32;
        assert!(y >= area.y, "{i}");
        assert!(y + list.line_height as i32 <= area.y + area.h as i32, "{i}");
    }
}
#[test]
fn an_element_larger_than_the_view_shows_as_much_as_fits() {
    let s = english();
    let mut window = area();
    window.parts[1].parts[4].min.1 = 500;
    let mut t = laid_out(&window, &s);
    let view = t.nodes[&3].rect;
    // From above its start is nearer, and from below its end.
    t.reveal(104);
    again(&mut t, &s);
    assert_eq!(t.nodes[&104].rect.y, view.y);
    t.wheel(10, 100, 2);
    again(&mut t, &s);
    t.take_damage();
    t.reveal(104);
    assert_eq!(t.take_damage(), None);
    t.scroll(3, i32::MAX).unwrap();
    again(&mut t, &s);
    t.reveal(104);
    again(&mut t, &s);
    assert_eq!(t.nodes[&104].rect.y + 500, view.y + view.h as i32);
}
#[test]
fn a_splitter_steps_by_keys() {
    for s in [english(), arabic()] {
        let mut t = laid_out(&split(500), &s);
        assert_eq!(t.traverse(false), Some(1));
        let start = t.nodes[&1].bar.x;
        for (to, moved) in [(Direction::Left, -1), (Direction::Right, 0)] {
            assert!(t.step_split(to));
            again(&mut t, &s);
            assert_eq!((t.nodes[&1].bar.x - start).signum(), moved);
        }
        for (to, w) in [(Direction::Home, 60), (Direction::End, 301 - 4 - 40)] {
            assert!(t.step_split(to));
            again(&mut t, &s);
            assert_eq!(t.bounds(10).unwrap().w, w);
        }
        assert!(!t.step_split(Direction::End));
    }
}
#[test]
fn the_frame_of_the_focus_leaves_the_texts_alone() {
    let mut window = area();
    window.parts[1].padding = 6;
    let rows = (0..20).map(|i| part(100 + i, Kind::Label, "Row", vec![]));
    window.parts[1].parts = rows.collect();
    for (s, side) in [(english(), -2), (arabic(), 301 - 6 - 6 + 1)] {
        let mut t = laid_out(&window, &s);
        let plain = paint(&t, &s, 1, true);
        t.take_damage();
        t.focus(3).unwrap();
        let focused = paint(&t, &s, 1, true);
        let area = t.nodes[&3].rect;
        let damage = t.take_damage().unwrap();
        let changed = |x: i32, y: i32| {
            let at = (y * 301 + x) as usize;
            plain[at] != focused[at]
        };
        for y in 0..160 {
            for x in 0..301 {
                assert!(!changed(x, y) || contains(damage, x, y), "{x} {y}");
            }
            // All of the frame's side is in the space beside the texts.
            let inside = contains(area, area.x, y);
            assert_eq!(changed(area.x + side, y), inside, "{y}");
        }
        for y in area.y + 1..area.y + area.h as i32 - 1 {
            let row = t.nodes[&100].rect;
            assert!((row.x..row.x + row.w as i32).all(|x| !changed(x, y)), "{y}");
        }
    }
}
#[test]
fn bars_are_drawn_with_the_theme_and_the_focus_shows() {
    let mut window = area();
    let mut halves = split(500);
    halves.id = 60;
    window.parts[1].parts[0] = halves;
    for s in [english(), arabic()] {
        for scale in [1, 2] {
            let mut t = window.build();
            t.layout(301, 160, scale, &s).unwrap();
            let at = |px: &[u32], (x, y): (i32, i32)| {
                let k = scale as usize;
                px[y as usize * k * 301 * k + x as usize * k] & 0xffffff
            };
            let rgb =
                |c: sumi_gfx::appearance::Rgb| sumi_gfx::Color::rgb(c).premultiplied() & 0xffffff;
            let px = paint(&t, &s, scale, true);
            let (bar, handle) = (t.nodes[&3].bar, t.nodes[&3].handle());
            let below = (bar.x + 5, bar.y + bar.h as i32 - 5);
            assert_eq!(at(&px, middle(handle)), rgb(s.theme.face));
            assert_eq!(at(&px, (handle.x + 1, handle.y)), rgb(s.theme.light));
            assert_ne!(at(&px, below), at(&px, middle(handle)));
            // The frame of the focus is on top of what is in the area.
            let corner = t.nodes[&3].rect;
            let corner = (corner.x, corner.y + 20);
            t.focus(3).unwrap();
            let focused = paint(&t, &s, scale, true);
            assert_eq!(at(&focused, corner), rgb(s.theme.outline));
            assert_ne!(at(&px, corner), rgb(s.theme.outline));
            assert_eq!(paint(&t, &s, scale, false), px);
            // Of a splitter, the divider shows it.
            let divider = t.nodes[&60].bar;
            t.focus(60).unwrap();
            let focused = paint(&t, &s, scale, true);
            assert_eq!(
                at(&focused, (divider.x, divider.y + 5)),
                rgb(s.theme.outline)
            );
        }
    }
}
