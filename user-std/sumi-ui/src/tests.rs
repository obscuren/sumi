use super::*;
use sumi_gfx::appearance::Appearance;
#[test]
fn edit_clusters_and_repair_boundaries() {
    let mut t = tree();
    t.focus(6).unwrap();
    t.edit(Edit::Insert("e\u{301}👩‍🔬!")).unwrap();
    t.edit(Edit::Move(Direction::Left, false)).unwrap();
    t.edit(Edit::Backspace).unwrap();
    assert_eq!(t.value(6), Some("e\u{301}!"));
    t.edit(Edit::Move(Direction::Home, true)).unwrap();
    assert_eq!(t.selection(6), Some("e\u{301}"));
    t.edit(Edit::Delete).unwrap();
    t.edit(Edit::Insert("a")).unwrap();
    t.edit(Edit::Insert("\u{301}")).unwrap();
    t.edit(Edit::Backspace).unwrap();
    assert_eq!(t.value(6), Some("!"));
    t.edit(Edit::SelectAll).unwrap();
    for invalid in ["\r", "\0", &"x".repeat(4097)] {
        assert!(t.edit(Edit::Insert(invalid)).is_err());
        assert_eq!(t.selection(6), Some("!"));
    }
}
#[test]
fn secrets_have_no_copy_or_value_and_owner_consumes_once() {
    let mut t = tree();
    t.add(1, Node::new(8, Kind::Secret).label("Password"))
        .unwrap();
    t.focus(8).unwrap();
    t.edit(Edit::Insert("private")).unwrap();
    t.edit(Edit::SelectAll).unwrap();
    t.edit(Edit::Preedit("test")).unwrap();
    assert_eq!(t.value(8), None);
    assert_eq!(t.selection(8), None);
    assert_eq!(t.nodes[&8].field.display(true).text, "••••");
    t.reset();
    assert_eq!(t.nodes[&8].field.display(true).text, "•••••••");
    assert_eq!(t.take_secret(8).unwrap(), "private");
    assert_eq!(t.take_secret(8).unwrap(), "");
    assert!(t.take_secret(6).is_err());
}
#[test]
fn lose_composition_on_focus_reset_and_disable() {
    let mut t = tree();
    t.focus(6).unwrap();
    for i in 0..3 {
        t.edit(Edit::Preedit("abc")).unwrap();
        assert_eq!(t.value(6), Some(""));
        match i {
            0 => t.focus(3).unwrap(),
            1 => t.enable(2, false).unwrap(),
            _ => t.reset(),
        }
        assert_eq!(t.nodes[&6].field.display(false).text, "");
        t.focus(6).unwrap();
    }
    t.enable(6, false).unwrap();
    assert_eq!(t.edit(Edit::Insert("a")), Err(Error::Inactive));
}

fn paint(t: &Tree, s: &sumi_gfx::appearance::Snapshot, scale: u8, active: bool) -> Vec<u32> {
    use sumi_gfx::{Canvas, Color, Format, text::Text};
    let (w, h) = (301 * scale as u32, 160 * scale as u32);
    let mut px = vec![0; (w * h) as usize];
    let mut c = Canvas::new(&mut px, w, h, w as usize, scale, Format::Opaque).unwrap();
    t.paint(&mut c, &mut Text::default(), s, active, |_, _, c| {
        c.fill(Rect::new(0, 0, 500, 500), Color::rgba(1, 2, 3, 255))
    })
    .unwrap();
    px
}
#[test]
fn painting_is_clipped_and_scale_aware() {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Canvas).min(10, 20)).unwrap();
    t.add(1, Node::new(3, Kind::Secret).label("Password"))
        .unwrap();
    let mut a = Appearance::new(1);
    for scale in [1, 2] {
        let s = a.snapshot();
        t.layout(301, 160, scale, &s).unwrap();
        assert!(t.take_damage().is_some());
        t.focus(3).unwrap();
        t.edit(Edit::Insert("aaaaaaaa")).unwrap();
        let data = paint(&t, &s, scale, true);
        assert_eq!(
            data.iter().filter(|x| **x & 0xffffff == 0x010203).count(),
            (301 * 20) * (scale as usize).pow(2)
        );
        t.edit(Edit::SelectAll).unwrap();
        t.edit(Edit::Insert("iiiiiiii")).unwrap();
        assert_eq!(paint(&t, &s, scale, true), data);
        assert_ne!(paint(&t, &s, scale, false), data);
        t.enable(3, false).unwrap();
        assert_ne!(paint(&t, &s, scale, true), data);
        t.enable(3, true).unwrap();
        t.take_secret(3).unwrap();
        t.take_damage();
        a.update(
            1,
            s.revision + 1,
            if scale == 1 { "font=15" } else { "font=14" },
        )
        .unwrap();
        t.layout(301, 160, scale, &a.snapshot()).unwrap();
        assert_eq!(t.take_damage(), Some(Rect::new(0, 0, 301, 160)));
    }
}
#[test]
fn lists_and_menus_use_stable_row_ids() {
    let mut t = tree();
    t.add(1, Node::new(8, Kind::Menu)).unwrap();
    assert!(t.items(8, &[(1, "open"), (1, "close")]).is_err());
    t.items(8, &[(17, "open"), (9, "close")]).unwrap();
    t.focus(8).unwrap();
    assert_eq!(t.choose(false), Some(17));
    assert_eq!(t.choose(false), Some(9));
    t.items(8, &[(9, "close")]).unwrap();
    assert_eq!(t.chosen(8), Some(9));
    t.items(8, &[]).unwrap();
    assert_eq!(t.chosen(8), None);
}
#[test]
fn clicking_a_scrolled_list_keeps_the_row_under_the_pointer() {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::List)).unwrap();
    t.items(2, &(1..=12).map(|i| (i, "item")).collect::<Vec<_>>())
        .unwrap();
    t.layout(301, 400, 1, &Appearance::new(1).snapshot())
        .unwrap();
    t.focus(2).unwrap();
    for _ in 0..12 {
        t.choose(false);
    }
    t.press(2, 3);
    assert_eq!(t.release(2, 3), Some(2));
    assert_eq!(t.chosen(2), Some(5));
}
fn tree() -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Row).grow(1)).unwrap();
    for i in 3..=5 {
        t.add(
            2,
            Node::new(i, Kind::Button).label("Open").min(26, 22).grow(1),
        )
        .unwrap();
    }
    t.add(1, Node::new(6, Kind::Field).label("Name")).unwrap();
    t.layout(301, 160, 1, &Appearance::new(1).snapshot())
        .unwrap();
    t
}
#[test]
fn parentage_and_retirement_are_permanent() {
    let mut t = tree();
    assert_eq!(t.add(6, Node::new(7, Kind::Label)), Err(Error::Parent));
    assert_eq!(t.add(40, Node::new(7, Kind::Label)), Err(Error::Parent));
    assert_eq!(t.add(1, Node::new(6, Kind::Label)), Err(Error::Identity));
    t.focus(4).unwrap();
    t.remove(2).unwrap();
    assert_eq!(t.focused(), None);
    assert!(t.bounds(4).is_none());
    assert_eq!(t.add(1, Node::new(4, Kind::Label)), Err(Error::Identity));
    assert_eq!(t.remove(1), Err(Error::Parent));
}
#[test]
fn nesting_and_sizes_have_finite_limits() {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    for i in 2..=MAX_DEPTH as u64 {
        t.add(i - 1, Node::new(i, Kind::Column)).unwrap()
    }
    assert_eq!(
        t.add(MAX_DEPTH as u64, Node::new(1_000, Kind::Row)),
        Err(Error::Limit)
    );
    assert_eq!(
        t.layout(u32::MAX, 14, 1, &Appearance::new(1).snapshot()),
        Err(Error::Limit)
    );
}
#[test]
fn hit_testing_preserves_clips_and_focus_order() {
    let mut t = tree();
    let p = t.bounds(3).unwrap();
    assert_eq!(t.hit(p.x + 1, p.y + 1), Some(3));
    t.enable(4, false).unwrap();
    assert_eq!(t.traverse(false), Some(3));
    assert_eq!(t.traverse(false), Some(5));
    assert_eq!(t.traverse(false), Some(6));
    assert_eq!(t.traverse(true), Some(5));
    t.show(2, false).unwrap();
    assert_eq!(t.focused(), None);
    assert_ne!(t.hit(p.x + 1, p.y + 1), Some(3));
    assert_eq!(t.traverse(false), Some(6));
}
#[test]
fn modal_and_cancelled_clicks_cannot_reach_the_background() {
    let mut t = tree();
    t.add(1, Node::new(7, Kind::Dialog)).unwrap();
    t.add(7, Node::new(8, Kind::Button).label("Cancel"))
        .unwrap();
    t.layout(320, 180, 1, &Appearance::new(1).snapshot())
        .unwrap();
    let p = t.bounds(3).unwrap();
    t.press(p.x + 1, p.y + 1);
    t.reset();
    assert_eq!(t.release(p.x + 1, p.y + 1), None);
    t.modal(Some(7)).unwrap();
    assert!(t.focus(3).is_err());
    assert_eq!(t.traverse(false), Some(8));
    assert_eq!(t.traverse(false), Some(8));
    assert_ne!(t.hit(p.x + 1, p.y + 1), Some(3));
}
#[test]
fn scrolling_retires_offscreen_hits_and_clamps_to_content() {
    let mut t = Tree::new(1, Kind::Scroll).unwrap();
    let snapshot = Appearance::new(1).snapshot();
    for i in 2..6 {
        t.add(1, Node::new(i, Kind::Button).min(40, 40)).unwrap()
    }
    t.layout(100, 50, 1, &snapshot).unwrap();
    assert_eq!(t.hit(10, 1), Some(2));
    assert_eq!(t.hit(10, 49), Some(3));
    t.scroll(1, i32::MAX).unwrap();
    assert_eq!(t.hit(10, 49), None);
    t.layout(100, 50, 1, &snapshot).unwrap();
    assert_eq!(t.hit(10, 49), Some(5));
    assert_eq!(t.bounds(2), Some(EMPTY));
    t.scroll(1, i32::MIN).unwrap();
    t.layout(100, 50, 1, &snapshot).unwrap();
    assert_eq!(t.hit(10, 1), Some(2));
}
#[test]
fn splitter_respects_minimums_and_grid_does_not_wrap() {
    let mut t = Tree::new(1, Kind::Split(100)).unwrap();
    t.add(1, Node::new(2, Kind::Canvas).min(60, 40)).unwrap();
    t.add(1, Node::new(3, Kind::Grid(2)).grow(1)).unwrap();
    for i in 4..8 {
        t.add(3, Node::new(i, Kind::Canvas).min(30, 10).grow(1))
            .unwrap()
    }
    let snapshot = Appearance::new(1).snapshot();
    t.layout(204, 100, 2, &snapshot).unwrap();
    assert_eq!(t.bounds(2).unwrap().w, 60);
    assert_eq!(t.bounds(7).unwrap(), Rect::new(136, 52, 68, 48));
    t.split(1, 990).unwrap();
    t.layout(204, 100, 2, &snapshot).unwrap();
    assert_eq!(t.bounds(3).unwrap().w, 64);
    t.layout(20, 1, 1, &snapshot).unwrap();
    assert_eq!(t.bounds(2), Some(Rect::new(0, 0, 20, 1)));
    assert_eq!(t.bounds(7), Some(EMPTY));
    assert_eq!(t.hit(i32::MAX, i32::MIN), None);
}
#[test]
fn mirrored_layout_preserves_logical_ids_and_nonoverlap() {
    let mut t = tree();
    let a = t.bounds(3).unwrap();
    let b = t.bounds(5).unwrap();
    assert!(a.x + a.w as i32 <= b.x);
    let mut theme = Appearance::new(1);
    theme.update(1, 2, "locale=ar").unwrap();
    t.layout(301, 160, 1, &theme.snapshot()).unwrap();
    let x = t.bounds(3).unwrap();
    let y = t.bounds(5).unwrap();
    assert!(y.x + y.w as i32 <= x.x);
    assert!(t.take_damage().is_some());
    assert_eq!(t.take_damage(), None);
}

#[test]
fn row_buttons_keep_their_height() {
    let mut t = Tree::new(1, Kind::Row).unwrap();
    t.add(1, Node::new(2, Kind::Button).label("OK")).unwrap();
    let s = sumi_gfx::appearance::Appearance::new(1).snapshot();
    t.layout(200, 150, 1, &s).unwrap();
    let r = t.bounds(2).unwrap();
    assert!(r.h < 50 && r.y > 50);
}

#[test]
fn choice_activation_and_cancel_preserve_groups() {
    let mut t = Tree::new(1, Kind::Row).unwrap();
    t.add(1, Node::new(2, Kind::Checkbox).label("Keep"))
        .unwrap();
    t.add(1, Node::new(3, Kind::Radio).label("A").checked(true))
        .unwrap();
    t.add(1, Node::new(4, Kind::Radio).label("B")).unwrap();
    t.add(1, Node::new(5, Kind::Progress).progress(40).min(60, 12))
        .unwrap();
    let s = Appearance::new(1).snapshot();
    for scale in [1, 2] {
        t.layout(301, 160, scale, &s).unwrap();
        let r = t.bounds(2).unwrap();
        t.press(r.x, r.y);
        t.release(-1, -1);
        assert_eq!(t.checked(2), Some(false));
        t.press(r.x, r.y);
        assert_eq!(t.release(r.x, r.y), Some(2));
        assert_eq!(t.checked(2), Some(true));
        let before = paint(&t, &s, scale, true);
        assert_eq!(t.activate(4), Some(4));
        assert_ne!(before, paint(&t, &s, scale, true));
        assert_eq!(t.checked(3), Some(false));
        assert_eq!(t.checked(4), Some(true));
        assert_eq!(t.activate(5), None);
        t.activate(2);
        t.activate(3);
    }
}
#[test]
fn masked_grapheme_hit_testing_and_grey_focus() {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Secret)).unwrap();
    let s = Appearance::new(1).snapshot();
    for scale in [1, 2] {
        t.layout(301, 160, scale, &s).unwrap();
        t.focus(2).unwrap();
        t.edit(Edit::Insert("e\u{301}猫")).unwrap();
        t.edit(Edit::Move(Direction::Left, false)).unwrap();
        let x = t.caret_x(2, &s).unwrap();
        assert_eq!(t.nodes[&2].field.display(true).text, "••");
        assert_eq!(paint(&t, &s, scale, true)[0] & 0xffffff, 0x5e5e5a);
        t.edit(Edit::Move(Direction::End, false)).unwrap();
        t.place_caret(2, x, false, &s).unwrap();
        t.edit(Edit::Backspace).unwrap();
        assert_eq!(t.take_secret(2).unwrap(), "猫");
    }
}

#[test]
fn full_secret_can_scroll_compose_and_place_the_caret_across_mask_runs() {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Secret)).unwrap();
    let s = Appearance::new(1).snapshot();
    for scale in [1, 2] {
        t.layout(301, 160, scale, &s).unwrap();
        t.focus(2).unwrap();
        t.edit(Edit::Insert(&"x".repeat(2048))).unwrap();
        let first = paint(&t, &s, scale, true);
        t.edit(Edit::Insert(&"x".repeat(2048))).unwrap();
        assert!(t.edit(Edit::Insert("x")).is_err());
        let end = t.caret_x(2, &s).unwrap();
        let painted = paint(&t, &s, scale, true);
        assert_eq!(painted, first);
        t.place_caret(2, end, false, &s).unwrap();
        t.edit(Edit::Backspace).unwrap();
        t.edit(Edit::Preedit("y")).unwrap();
        assert_ne!(paint(&t, &s, scale, true), painted);
        t.edit(Edit::Insert("z")).unwrap();
        t.edit(Edit::Move(Direction::Home, false)).unwrap();
        assert!(t.caret_x(2, &s).unwrap() < end);
        assert_ne!(paint(&t, &s, scale, true), painted);
        t.edit(Edit::SelectAll).unwrap();
        paint(&t, &s, scale, true);
        t.place_caret(2, end - 1, true, &s).unwrap();
        assert_eq!(t.take_secret(2).unwrap(), "x".repeat(4095) + "z");
    }
}

/// 70 groups of 70 buttons under `kind`: 4,971 elements. Groups have the ids from 2, buttons
/// from 1,000.
fn groups(kind: Kind, group: Kind) -> Tree {
    let mut t = Tree::new(1, kind).unwrap();
    for g in 0..70 {
        t.add(1, Node::new(2 + g, group)).unwrap();
        for b in 0..70 {
            let button = Node::new(1_000 + 70 * g + b, Kind::Button).label("x");
            t.add(2 + g, button).unwrap();
        }
    }
    t
}
#[test]
fn five_thousand_elements_fit() {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Field)).unwrap();
    t.add(1, Node::new(3, Kind::Scroll).grow(1)).unwrap();
    t.add(3, Node::new(4, Kind::Column)).unwrap();
    for i in 0..5_000 {
        let kind = if i % 2 == 0 {
            Kind::Label
        } else {
            Kind::Button
        };
        t.add(4, Node::new(10 + i, kind).label(&format!("Row {i}")))
            .unwrap();
    }
    let s = Appearance::new(1).snapshot();
    t.layout(301, 160, 1, &s).unwrap();
    assert!(t.bounds(10).unwrap().h > 0);
    let top = paint(&t, &s, 1, true);
    // The last one is far below the largest size of a window, and still comes into view.
    t.scroll(3, i32::MAX).unwrap();
    t.layout(301, 160, 1, &s).unwrap();
    let last = t.bounds(5_009).unwrap();
    assert_eq!(last.y + last.h as i32, 160);
    assert_eq!(t.hit(last.x + 1, last.y + 1), Some(5_009));
    assert_ne!(paint(&t, &s, 1, true), top);
    t.focus(2).unwrap();
    t.edit(Edit::Insert("a")).unwrap();
    assert_eq!(t.value(2), Some("a"));
}
#[test]
fn rows_and_retired_ids_have_no_count() {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::List)).unwrap();
    let keys: Vec<Id> = (1..=5_000).collect();
    let rows: Vec<_> = keys.iter().map(|&k| (k, "item")).collect();
    t.items(2, &rows).unwrap();
    t.highlight(2, &keys).unwrap();
    for id in 3..70_000 {
        t.add(1, Node::new(id, Kind::Label)).unwrap();
        t.remove(id).unwrap();
    }
}
#[test]
fn nesting_stops_at_64() {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    for i in 2..=63 {
        t.add(i - 1, Node::new(i, Kind::Column).grow(1)).unwrap()
    }
    t.add(63, Node::new(64, Kind::Column).grow(1).min(20, 20))
        .unwrap();
    assert_eq!(t.add(64, Node::new(65, Kind::Label)), Err(Error::Limit));
    let s = Appearance::new(1).snapshot();
    t.layout(301, 160, 1, &s).unwrap();
    assert_eq!(t.hit(5, 5), Some(64));
    paint(&t, &s, 1, true);
}
#[test]
fn a_hit_visits_one_branch() {
    let mut t = groups(Kind::Column, Kind::Row);
    assert_eq!(t.nodes.len(), 4_971);
    t.layout(8_000, 8_000, 1, &Appearance::new(1).snapshot())
        .unwrap();
    // The first of all is the last that a search from the front reaches.
    for id in [1_000, 1_000 + 70 * 35 + 35, 1_000 + 70 * 69 + 69] {
        let r = t.bounds(id).unwrap();
        t.visited.set(0);
        assert_eq!(t.hit(r.x + 1, r.y + 1), Some(id));
        assert!(t.visited.get() < 200, "{} elements", t.visited.get());
    }
}
#[test]
fn hidden_branches_are_not_painted() {
    let mut t = groups(Kind::Scroll, Kind::Column);
    let s = Appearance::new(1).snapshot();
    // First the groups below the window are out of sight, then one is hidden as well.
    for first in [1_000, 1_070] {
        t.layout(301, 160, 1, &s).unwrap();
        assert_eq!(t.hit(2, 2), Some(first));
        t.visited.set(0);
        paint(&t, &s, 1, true);
        assert!(t.visited.get() < 200, "{} elements", t.visited.get());
        t.show(2, false).unwrap();
    }
}
#[test]
fn tab_looks_no_further_than_the_next_stop() {
    let mut t = groups(Kind::Column, Kind::Row);
    t.focus(1_069).unwrap();
    t.enable(3, false).unwrap();
    for (back, next) in [(false, 1_140), (true, 1_069), (true, 1_068)] {
        t.visited.set(0);
        assert_eq!(t.traverse(back), Some(next));
        assert!(t.visited.get() < 10, "{} elements", t.visited.get());
    }
    // At either end it starts again from the other.
    t.focus(5_899).unwrap();
    assert_eq!(t.traverse(false), Some(1_000));
    assert_eq!(t.traverse(true), Some(5_899));
}
#[test]
fn a_window_too_large_for_a_snapshot_still_works() {
    use semantics::{Publisher, Surface};
    let mut t = groups(Kind::Column, Kind::Row);
    t.layout(8_000, 8_000, 1, &Appearance::new(1).snapshot())
        .unwrap();
    let mut publisher = Publisher::new(Surface {
        session: 1,
        generation: 2,
        window: 3,
    });
    assert!(publisher.publish(&t).is_err());
    let r = t.bounds(5_899).unwrap();
    t.press(r.x + 1, r.y + 1);
    assert_eq!(t.release(r.x + 1, r.y + 1), Some(5_899));
}
