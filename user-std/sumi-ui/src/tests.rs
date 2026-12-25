use super::{layout::clip, *};
use sumi_gfx::appearance::Appearance;
mod chips;
mod flow;
mod following;
mod looks;
mod pictures;
mod presses;
mod rich;
mod scrolling;
mod selecting;
mod table;
mod walk;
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
/// The text of a field comes from the app, and that may have it from anywhere.
#[test]
fn a_field_takes_every_text_and_changes_none() {
    let s = Appearance::new(1).snapshot();
    let long = "é".repeat(3_000);
    for (text, drawn) in [
        ("", ""),
        ("a\nb\0", "a�b�"),
        ("a\u{202e}fdp.exe", "a�fdp.exe"),
        ("\r\n\u{301}", "��\u{301}"),
        (&"x".repeat(4096), &"x".repeat(4096)),
        (&"x".repeat(4097), &("x".repeat(4093) + "…")),
        (&long, &("é".repeat(2_046) + "…")),
        // Few bytes, but too many to draw.
        (&"\n".repeat(4_000), &("�".repeat(1_364) + "…")),
        (
            &"👩\u{200d}🔬".repeat(1_000),
            &("👩\u{200d}🔬".repeat(372) + "…"),
        ),
    ] {
        let mut t = tree();
        t.set_value(6, text).unwrap();
        t.focus(6).unwrap();
        t.layout(320, 180, 1, &s).unwrap();
        assert_eq!(t.value(6), Some(text));
        assert_eq!(t.nodes[&6].field.display(false).text, drawn);
        let cut = drawn.ends_with('…');
        assert_eq!(t.is_cut(6), cut);
        // The caret comes by every letter that is drawn, in both directions, and by a click.
        let mut places = vec![t.caret_x(6, &s).unwrap()];
        let home = |t: &mut Tree| t.edit(Edit::Move(Direction::Home, false)).unwrap();
        for _ in 0..3 {
            t.edit(Edit::Move(Direction::Left, false)).unwrap();
            places.push(t.caret_x(6, &s).unwrap())
        }
        assert!(places.is_sorted_by(|a, b| a >= b));
        for _ in 0..3 {
            t.edit(Edit::Move(Direction::Right, false)).unwrap();
            assert!(t.caret_x(6, &s).unwrap() >= *places.last().unwrap())
        }
        for x in [i32::MIN, 0, 40, 200, i32::MAX] {
            home(&mut t);
            t.place_caret(6, x, false, &s).unwrap();
            t.caret_x(6, &s).unwrap();
        }
        // A copy of all is really all of it.
        t.edit(Edit::SelectAll).unwrap();
        assert_eq!(t.selection(6).unwrap_or_default(), text);
        // What is shown cut could only be saved cut, so it cannot be changed.
        if cut {
            for edit in [
                Edit::Insert("a"),
                Edit::Insert(""),
                Edit::Preedit("a"),
                Edit::Backspace,
                Edit::Delete,
            ] {
                assert_eq!(t.edit(edit), Err(Error::Text))
            }
            assert_eq!(t.value(6), Some(text));
        }
    }
}
/// The `…` of a cut text is one letter for the caret, and stands for all that is left out.
#[test]
fn the_rest_of_a_cut_text_is_selected_as_one_letter() {
    let text = "x".repeat(4_093) + &"y".repeat(5_000);
    let mut t = tree();
    t.set_value(6, &text).unwrap();
    t.focus(6).unwrap();
    let mut select = |direction, times| {
        let back = matches!(direction, Direction::End);
        t.edit(Edit::Move(direction, false)).unwrap();
        for _ in 0..times {
            let next = if back {
                Direction::Left
            } else {
                Direction::Right
            };
            t.edit(Edit::Move(next, true)).unwrap()
        }
        t.selection(6).unwrap().to_owned()
    };
    assert_eq!(select(Direction::End, 1), "y".repeat(5_000));
    assert_eq!(
        select(Direction::End, 2),
        "x".to_owned() + &"y".repeat(5_000)
    );
    assert_eq!(select(Direction::Home, 4_093), "x".repeat(4_093));
    assert_eq!(select(Direction::Home, 5_000), text);
    // The caret at the end is behind the `…`.
    t.edit(Edit::Move(Direction::End, false)).unwrap();
    let d = t.nodes[&6].field.display(false);
    assert!(d.text.ends_with('…') && d.caret == d.text.len())
}
/// What is drawn in place of an odd character can be longer than that.
#[test]
fn a_field_with_odd_characters_is_edited_like_any_other() {
    let s = Appearance::new(1).snapshot();
    let mut t = tree();
    t.layout(320, 180, 1, &s).unwrap();
    t.set_value(6, "a\n\u{202e}b").unwrap();
    t.focus(6).unwrap();
    let end = t.caret_x(6, &s).unwrap();
    // A click just before the last letter.
    t.place_caret(6, end - 6, false, &s).unwrap();
    t.edit(Edit::Insert("c")).unwrap();
    assert_eq!(t.value(6), Some("a\n\u{202e}cb"));
    let d = t.nodes[&6].field.display(false);
    assert_eq!((d.text.as_str(), d.caret), ("a��cb", "a��c".len()));
    t.edit(Edit::Preedit("n")).unwrap();
    let d = t.nodes[&6].field.display(false);
    assert_eq!((d.text.as_str(), &d.text[d.range.clone()]), ("a��cnb", "n"));
    t.edit(Edit::Backspace).unwrap();
    t.edit(Edit::Backspace).unwrap();
    assert_eq!(t.value(6), Some("a\nb"));
    // What is typed counts as it is drawn, so nothing typed cuts a text.
    t.set_value(6, &"\n".repeat(1_365)).unwrap();
    assert!(!t.is_cut(6));
    assert!(t.edit(Edit::Insert("ab")).is_err());
    t.edit(Edit::Insert("a")).unwrap();
    assert!(!t.is_cut(6));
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
fn every_text_on_one_line_can_be_shown() {
    for (text, shown) in [
        ("a\nb\u{202e}".to_owned(), "a\u{fffd}b\u{fffd}".to_owned()),
        ("é".repeat(512), "é".repeat(512)),
        ("é".repeat(513), "é".repeat(510) + "…"),
    ] {
        assert_eq!(one_line(&text), shown);
        let mut t = Tree::new(1, Kind::Column).unwrap();
        t.add(1, Node::new(2, Kind::List).label(&text)).unwrap();
        t.add(1, Node::new(3, Kind::Button)).unwrap();
        t.items(2, &[(1, &text)]).unwrap();
        t.set_label(3, &text).unwrap();
        assert_eq!([2, 3].map(|id| &*t.nodes[&id].label), [&*shown; 2]);
        assert_eq!(&*t.nodes[&2].rows[0].1, shown);
        t.layout(300, 200, 1, &Appearance::new(1).snapshot())
            .unwrap();
        // It is the same label, so nothing has to be done.
        t.set_label(3, &text).unwrap();
        assert!(!t.needs_layout);
    }
}
#[test]
fn an_element_that_was_seen_is_pressed_where_it_is_now() {
    let mut t = tree();
    let nowhere = (900, 900);
    t.press_on(3, nowhere.0, nowhere.1);
    assert_eq!(t.focused(), Some(3));
    assert_eq!(t.release_on(Some(3), nowhere.0, nowhere.1), Some(3));
    t.press_on(3, nowhere.0, nowhere.1);
    assert_eq!(t.release_on(Some(4), nowhere.0, nowhere.1), None);
    // One that has gone.
    t.press_on(99, 5, 5);
    assert_eq!((t.focused(), t.release_on(Some(99), 5, 5)), (Some(3), None));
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
    // What is no dialog cannot take its place.
    assert!(t.modal(Some(3)).is_err());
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
fn a_choice_unticks_only_its_own_group() {
    let mut t = Tree::new(1, Kind::Row).unwrap();
    for (id, group) in [(2, 7), (3, 7), (4, 8), (5, 8)] {
        let n = Node::new(id, Kind::Radio).group(group);
        t.add(1, n.checked(id == 2 || id == 5)).unwrap();
    }
    t.layout(301, 160, 1, &Appearance::new(1).snapshot())
        .unwrap();
    let chosen = |t: &Tree| [2, 3, 4, 5].map(|id| t.checked(id).unwrap());
    t.activate(2);
    assert_eq!(chosen(&t), [true, false, false, true]);
    t.activate(3);
    assert_eq!(chosen(&t), [false, true, false, true]);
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
fn a_window_too_large_for_a_snapshot_is_cut_and_still_works() {
    use semantics::{Publisher, Surface};
    let mut t = groups(Kind::Column, Kind::Row);
    t.layout(8_000, 8_000, 1, &Appearance::new(1).snapshot())
        .unwrap();
    let mut publisher = Publisher::new(Surface {
        session: 1,
        generation: 2,
        window: 3,
    });
    let snapshot = publisher.publish(&t).unwrap();
    assert!(snapshot.cut_short);
    assert_eq!(snapshot.nodes.len(), semantics::NODES);
    let r = t.bounds(5_899).unwrap();
    t.press(r.x + 1, r.y + 1);
    assert_eq!(t.release(r.x + 1, r.y + 1), Some(5_899));
}

/// A window as an app describes it anew after each change.
#[derive(Clone)]
struct Part {
    id: Id,
    kind: Kind,
    label: String,
    min: (u32, u32),
    padding: u16,
    grow: u8,
    follow_end: bool,
    /// Of a paragraph: whether it is large, and what parts it has.
    look: usize,
    shown: bool,
    rows: Vec<(Id, String)>,
    parts: Vec<Part>,
}
fn part(id: Id, kind: Kind, label: &str, parts: Vec<Part>) -> Part {
    Part {
        id,
        kind,
        label: label.into(),
        min: (0, 0),
        padding: 0,
        grow: 0,
        follow_end: false,
        look: 0,
        shown: true,
        rows: Vec::new(),
        parts,
    }
}
impl Part {
    fn build(&self) -> Tree {
        let mut t = Tree::new(self.id, self.kind).unwrap();
        for p in &self.parts {
            p.add(self.id, &mut t);
        }
        t
    }
    fn add(&self, parent: Id, t: &mut Tree) {
        let node = Node::new(self.id, self.kind)
            .label(&self.label)
            .min(self.min.0, self.min.1)
            .padding(self.padding)
            .grow(self.grow)
            .follow_end(self.follow_end);
        let node = match self.kind {
            // Of some lines.
            Kind::Paragraph => {
                let node = node.text([&*self.label; 9].join(" ").into());
                let node = node.large(self.look % 2 == 1);
                match self.look / 2 {
                    0 => node,
                    1 => node.spans([].into()),
                    2 => node.spans([(0..3, Style::Code)].into()),
                    3 => node.spans([(0..3, Style::Item)].into()),
                    _ => node.spans([(0..9, Style::Item), (0..5, Style::Block)].into()),
                }
            }
            _ => node,
        };
        t.add(parent, node).unwrap();
        if matches!(self.kind, Kind::Field | Kind::Secret) {
            t.set_value(self.id, &self.label).unwrap();
        }
        // Some have labels in them.
        let labels = self.rows.iter().filter(|_| self.kind == Kind::Field);
        for (key, label) in labels.filter(|_| !self.rows.len().is_multiple_of(3)) {
            let id = 1_000_000 + 1_000 * self.id + key;
            let chip = Node::new(id, Kind::Chip).label(label);
            t.add(self.id, chip).unwrap();
            if key % 4 > 0 {
                let cross = Node::new(id + 500, Kind::Remove).label("Remove");
                t.add(id, cross).unwrap()
            }
        }
        if matches!(self.kind, Kind::List | Kind::Menu) {
            let rows: Vec<_> = self.rows.iter().map(|(k, l)| (*k, l.as_str())).collect();
            t.items(self.id, &rows).unwrap();
        }
        if self.kind == Kind::Table {
            let column = |key, name: &str, grow, end| crate::table::Column {
                width: 50,
                grow,
                end,
                sorts: true,
                ..crate::table::Column::new(key, name)
            };
            let name = column(1, &self.label, self.grow, false);
            let columns = vec![name, column(2, "Total", 0, true)];
            let sort = self.rows.first().map(|row| crate::table::Sort {
                column: 1 + row.0 % 3,
                down: row.0 % 2 == 0,
            });
            let rows = Rc::new(Listed(self.rows.clone()));
            t.table(self.id, columns, rows, Default::default(), sort)
                .unwrap();
        }
        for p in &self.parts {
            p.add(self.id, t);
        }
        if !self.shown {
            t.show(self.id, false).unwrap();
        }
    }
    /// The next tree after a change, as a scene makes it.
    fn rebuild(&self, old: &mut Tree) -> Tree {
        let mut t = self.build();
        t.retain_controls(old);
        t.adopt(old);
        t
    }
}
/// The rows of a table as an app with few of them gives them.
struct Listed(Vec<(Id, String)>);
impl crate::table::Rows for Listed {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn version(&self) -> crate::table::Version {
        crate::table::Version::new()
    }
    fn key(&self, at: usize) -> Id {
        self.0[at].0
    }
    fn row(&self, at: usize) -> crate::table::RowData {
        let (key, text) = &self.0[at];
        crate::table::RowData {
            cells: vec![(1, text.clone()), (2, format!("{key}.00"))],
            thing: None,
        }
    }
}
/// Two groups of a label and a button each, and a field.
fn small() -> Part {
    let group = |id, a, b| {
        let parts = vec![
            part(id + 1, Kind::Label, a, vec![]),
            part(id + 2, Kind::Button, b, vec![]),
        ];
        part(id, Kind::Column, "", parts)
    };
    let parts = vec![
        group(10, "One", "Two"),
        group(20, "Three", "Four"),
        part(30, Kind::Field, "Name", vec![]),
    ];
    part(1, Kind::Column, "", parts)
}
/// Every place in a window.
fn places(t: &Tree) -> Vec<(Id, Rect, Rect)> {
    t.nodes.iter().map(|(&i, n)| (i, n.rect, n.clip)).collect()
}
#[test]
fn an_equal_tree_measures_nothing() {
    let s = Appearance::new(1).snapshot();
    let mut old = small().build();
    old.layout(301, 160, 1, &s).unwrap();
    let pixels = paint(&old, &s, 1, true);
    // Each text once, and "M" and the start of the field while painting.
    let first = old.take_work();
    assert!(first.measured >= 5 && first.arranged == 8, "{first:?}");
    assert_eq!(old.take_work(), Work::default());
    let mut new = small().rebuild(&mut old);
    new.layout(301, 160, 1, &s).unwrap();
    assert_eq!(paint(&new, &s, 1, true), pixels);
    assert_eq!(new.take_work(), Work::default());
    assert_eq!(places(&new), places(&old));
    // The old one still works, as the new one may have been refused.
    assert_eq!(paint(&old, &s, 1, true), pixels);
    old.set_label(11, "Uno").unwrap();
    old.layout(301, 160, 1, &s).unwrap();
    paint(&old, &s, 1, true);
    assert_eq!(old.drawn()[0], "Uno");
}
#[test]
fn a_new_theme_or_scale_measures_again() {
    let mut a = Appearance::new(1);
    let window = small();
    let mut t = window.build();
    t.layout(301, 160, 1, &a.snapshot()).unwrap();
    t.take_work();
    // The scale, two sizes of text, and then what moves elements but leaves texts as they are.
    for (change, scale, texts) in [
        ("", 2, 5),
        ("font=16", 2, 5),
        ("font=16\nmono=20", 2, 5),
        ("font=16\nmono=20\nspacing=9", 2, 0),
        ("font=16\nmono=20\nspacing=9\nlocale=ar", 2, 0),
        ("", 1, 5),
    ] {
        let revision = a.snapshot().revision + 1;
        a.update(1, revision, change).unwrap();
        let s = a.snapshot();
        for rebuilt in [false, true] {
            if rebuilt {
                t = window.rebuild(&mut t);
            }
            t.layout(301, 160, scale, &s).unwrap();
            let work = t.take_work();
            let expected = if rebuilt { (0, 0) } else { (texts, 8) };
            assert_eq!((work.measured, work.arranged), expected, "{change}");
            let mut fresh = window.build();
            fresh.layout(301, 160, scale, &s).unwrap();
            assert_eq!(places(&t), places(&fresh), "{change}");
            assert!(paint(&t, &s, scale, true) == paint(&fresh, &s, scale, true));
            t.take_work();
        }
    }
}
#[test]
fn a_resize_of_the_window_measures_nothing() {
    let s = Appearance::new(1).snapshot();
    let mut t = small().build();
    t.layout(301, 160, 1, &s).unwrap();
    t.take_work();
    for (w, h) in [(200, 160), (200, 40), (301, 160)] {
        t.layout(w, h, 1, &s).unwrap();
        let work = t.take_work();
        assert!(work.measured == 0 && work.arranged > 0, "{work:?}");
        let mut fresh = small().build();
        fresh.layout(w, h, 1, &s).unwrap();
        assert_eq!(places(&t), places(&fresh));
    }
}
#[test]
fn texts_that_went_away_are_dropped() {
    let s = Appearance::new(1).snapshot();
    let mut window = small();
    let mut t = window.build();
    t.layout(301, 160, 1, &s).unwrap();
    paint(&t, &s, 1, true);
    t.take_work();
    // Coming back, the first text is new again.
    for text in ["Uno", "One"] {
        window.parts[0].parts[0].label = text.into();
        t = window.rebuild(&mut t);
        t.layout(301, 160, 1, &s).unwrap();
        paint(&t, &s, 1, true);
        assert_eq!(t.drawn()[0], text);
        assert_eq!(t.take_work().measured, 1);
    }
}
#[test]
fn a_moved_branch_is_arranged_again() {
    let s = Appearance::new(1).snapshot();
    let mut window = small();
    let mut old = window.build();
    old.layout(301, 160, 1, &s).unwrap();
    old.take_work();
    // The button of the first group grows, so the second group and the field move down.
    window.parts[0].parts[1].min.1 = 50;
    let mut new = window.rebuild(&mut old);
    new.layout(301, 160, 1, &s).unwrap();
    // The window, the first group and its button, and the four elements that moved.
    let expected = Work {
        measured: 0,
        arranged: 7,
    };
    assert_eq!(new.take_work(), expected);
    assert!(new.bounds(20).unwrap().y > old.bounds(20).unwrap().y);
    assert_eq!(new.bounds(11), old.bounds(11));
    let mut fresh = window.build();
    fresh.layout(301, 160, 1, &s).unwrap();
    assert_eq!(places(&new), places(&fresh));
}
#[test]
fn many_children_of_one_area_are_not_looked_at() {
    for kind in [Kind::Scroll, Kind::Row, Kind::Grid(3)] {
        let mut t = Tree::new(1, kind).unwrap();
        for i in 0..5_000 {
            t.add(1, Node::new(2 + i, Kind::Button).label("x")).unwrap()
        }
        // An element that is hidden does not end the search.
        t.show(3, false).unwrap();
        let s = Appearance::new(1).snapshot();
        t.layout(301, 160, 1, &s).unwrap();
        t.visited.set(0);
        let last = t.nodes.values().rev().find(|n| n.clip != EMPTY).unwrap();
        let (id, r) = (last.id, last.clip);
        assert_eq!(t.hit(r.x, r.y), Some(id));
        paint(&t, &s, 1, true);
        assert!(t.visited.get() < 200, "{} elements", t.visited.get());
    }
}
#[test]
fn huge_contents_do_not_overflow() {
    let s = Appearance::new(1).snapshot();
    // A splitter over eight million pixels wide.
    let mut t = Tree::new(1, Kind::Scroll).unwrap();
    t.add(1, Node::new(2, Kind::Row)).unwrap();
    for i in 0..530 {
        let wide = Node::new(100 + i, Kind::Canvas).min(MAX_SIZE, 10);
        t.add(2, wide).unwrap();
    }
    t.add(1, Node::new(3, Kind::Split(500))).unwrap();
    for id in [4, 5] {
        t.add(3, Node::new(id, Kind::Canvas).min(10, 10)).unwrap();
    }
    t.layout(301, 160, 1, &s).unwrap();
    let gap = u32::from(s.theme.spacing);
    let width = 530 * MAX_SIZE + 529 * gap;
    assert_eq!(t.nodes[&4].rect.w, (width - gap) / 2);

    // Contents of the largest size, one after the other, and something small after them. Two can
    // be scrolled through, and with four no number holds how long they are.
    for (kind, count) in [(Kind::Column, 2), (Kind::Row, 2), (Kind::Column, 4)] {
        let mut t = Tree::new(1, Kind::Scroll).unwrap();
        t.add(1, Node::new(2, Kind::Progress).progress(100).min(10, 300))
            .unwrap();
        let parent = if kind == Kind::Row { 3 } else { 1 };
        if kind == Kind::Row {
            t.add(1, Node::new(3, kind)).unwrap();
        }
        for id in 10..10 + count {
            t.add(parent, Node::new(id, Kind::Column)).unwrap();
            t.nodes.get_mut(&id).unwrap().min = Size {
                w: MAX_CONTENT,
                h: MAX_CONTENT,
            };
        }
        let last = Node::new(6, Kind::Canvas).min(10, 10).padding(8);
        t.add(parent, last).unwrap();
        for locale in ["en-US", "ar"] {
            let mut a = Appearance::new(1);
            a.update(1, 2, &format!("locale={locale}")).unwrap();
            for delta in [i32::MIN, i32::MIN, i32::MAX, i32::MAX] {
                t.scroll(1, delta).unwrap();
                t.layout(301, 160, 1, &a.snapshot()).unwrap();
                paint(&t, &a.snapshot(), 1, true);
            }
            if kind == Kind::Row {
                let x = t.nodes[&6].rect.x;
                assert_eq!(x < 0, locale == "ar", "{x}");
            } else if count == 2 {
                let r = t.bounds(6).unwrap();
                assert_eq!((r.y, r.h), (160 - 18, 10), "{locale}");
            }
        }
    }
}
#[test]
fn a_new_window_starts_at_its_own_place() {
    let s = Appearance::new(1).snapshot();
    let parts = (2..9).map(|id| part(id, Kind::Button, "x", vec![]));
    let window = part(1, Kind::Scroll, "", parts.collect());
    let mut old = window.build();
    old.scroll(1, 30).unwrap();
    old.layout(301, 60, 1, &s).unwrap();
    // Without `retain_controls` nothing says that it was scrolled.
    let mut new = window.build();
    new.adopt(&mut old);
    new.layout(301, 60, 1, &s).unwrap();
    assert_eq!(new.nodes[&2].rect.y, 0);
}
#[test]
fn an_emptied_group_shows_nothing() {
    let s = Appearance::new(1).snapshot();
    let mut window = small();
    // The group itself stays in sight.
    window.parts[0].min = (20, 20);
    let mut t = window.build();
    t.layout(301, 160, 1, &s).unwrap();
    for id in [11, 12] {
        t.remove(id).unwrap();
    }
    t.layout(301, 160, 1, &s).unwrap();
    paint(&t, &s, 1, true);
    assert_eq!(t.drawn(), ["Three", "Four", "Name"]);
}
#[test]
fn a_chosen_row_that_was_cut_off_comes_into_view() {
    let s = Appearance::new(1).snapshot();
    let mut list = part(2, Kind::List, "", vec![]);
    list.rows = (1..=12).map(|i| (i, "item".into())).collect();
    list.grow = 1;
    let window = part(1, Kind::Column, "", vec![list]);
    let mut t = window.build();
    t.layout(301, 400, 1, &s).unwrap();
    // Eight rows, and a part of the ninth.
    let nine = 8 * t.nodes[&2].line_height;
    t.layout(301, nine + 5, 1, &s).unwrap();
    t.press(2, nine as i32 + 2);
    assert_eq!(t.release(2, nine as i32 + 2), Some(2));
    assert_eq!((t.chosen(2), t.nodes[&2].first_row()), (Some(9), 0));
    let mut new = window.rebuild(&mut t);
    new.layout(301, nine + 5, 1, &s).unwrap();
    assert_eq!((new.chosen(2), new.nodes[&2].first_row()), (Some(9), 1));
    // Also if the wheel turned before.
    assert!(new.wheel(2, 2, 1));
    new.layout(301, nine + 5, 1, &s).unwrap();
    new.press(2, nine as i32 + 2);
    assert_eq!(new.release(2, nine as i32 + 2), Some(2));
    let mut new = window.rebuild(&mut new);
    new.layout(301, nine + 5, 1, &s).unwrap();
    assert_eq!((new.chosen(2), new.nodes[&2].first_row()), (Some(11), 3));
}
#[test]
fn rebuilding_without_painting_forgets_as_well() {
    let s = Appearance::new(1).snapshot();
    let mut window = small();
    let mut t = window.build();
    for i in 0..20 {
        window.parts[0].parts[0].label = format!("Text {i}");
        t = window.rebuild(&mut t);
        t.layout(301, 160, 1, &s).unwrap();
        // The four labels and buttons, and what the tree before still held.
        assert!(t.texts.borrow().known_texts()[0].len() <= 5);
    }
}
/// Its rows begin below its top. An area around it has to show the row, and not the empty place.
#[test]
fn an_area_shows_the_chosen_row_of_a_quiet_list() {
    let s = Appearance::new(1).snapshot();
    let mut t = Tree::new(1, Kind::Scroll).unwrap();
    t.add(1, Node::new(2, Kind::List).quiet(true).min(100, 500))
        .unwrap();
    t.items(2, &[(1, "First"), (2, "Second")]).unwrap();
    t.layout(300, 200, 1, &s).unwrap();
    assert_eq!(t.nodes[&2].rect.h, 500);
    t.focus(2).unwrap();
    assert!(t.choose_row(2, 1));
    t.reveal(2);
    t.layout(300, 200, 1, &s).unwrap();
    let first = 500 - 2 * t.nodes[&2].line_height as i32;
    let row = t.nodes[&2].rect.y + first;
    assert!((0..200).contains(&row), "{row}");
}
#[test]
fn a_bold_text_that_is_gone_is_forgotten() {
    let s = Appearance::new(1).snapshot();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Label).tone(Tone::Strong))
        .unwrap();
    for i in 0..20 {
        t.set_label(2, &format!("Text {i}")).unwrap();
        t.layout(301, 160, 1, &s).unwrap();
        paint(&t, &s, 1, true);
        let known = t.texts.borrow().known_texts();
        assert!((1..=2).contains(&known[4].len()), "{:?}", known[4]);
    }
}
#[test]
fn a_disabled_button_is_not_hit_and_a_radio_leaves_a_checkbox() {
    let mut t = Tree::new(1, Kind::Row).unwrap();
    let kinds = [Kind::Button, Kind::Checkbox, Kind::Radio, Kind::Radio];
    for (id, kind) in (2..).zip(kinds) {
        t.add(1, Node::new(id, kind).label("x").checked(id == 3))
            .unwrap();
    }
    t.layout(301, 160, 1, &Appearance::new(1).snapshot())
        .unwrap();
    let r = t.bounds(2).unwrap();
    assert_eq!(t.hit(r.x, r.y), Some(2));
    t.enable(2, false).unwrap();
    assert_eq!(t.hit(r.x, r.y), None);
    t.activate(5).unwrap();
    assert_eq!(t.checked(5), Some(true));
    assert_eq!(t.checked(3), Some(true));
}

#[test]
fn a_password_is_never_kept_as_a_text() {
    let s = Appearance::new(1).snapshot();
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Secret).label("Password"))
        .unwrap();
    t.focus(2).unwrap();
    for edit in [
        Edit::Insert("private"),
        Edit::Preedit("test"),
        Edit::Insert("more"),
        Edit::Move(Direction::Left, true),
        Edit::SelectAll,
    ] {
        t.edit(edit).unwrap();
        t.layout(301, 160, 1, &s).unwrap();
        paint(&t, &s, 1, true);
        t.place_caret(2, 30, true, &s).unwrap();
        let texts = t.texts.borrow();
        let known = texts.known_texts().concat();
        let bullets = |text: &str| !text.is_empty() && text.chars().all(|c| c == '•');
        assert!(known.iter().any(|text| bullets(text)));
        for text in known.iter().chain(&texts.drawn) {
            let other = ["Password", "M"].contains(&&**text);
            assert!(other || bullets(text), "{text}");
        }
    }
}

/// Numbers that are the same in every run.
struct Dice(u64);
impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}
const GROUPS: [Kind; 9] = [
    Kind::Column,
    Kind::Row,
    Kind::Scroll,
    Kind::Grid(2),
    Kind::Grid(3),
    Kind::Dialog,
    Kind::MenuBar,
    Kind::Scroll,
    Kind::Split(400),
];
const LEAVES: [Kind; 15] = [
    Kind::Table,
    Kind::Paragraph,
    Kind::Paragraph,
    Kind::Label,
    Kind::Button,
    Kind::Field,
    Kind::Secret,
    Kind::List,
    Kind::Menu,
    Kind::Checkbox,
    Kind::Radio,
    Kind::Progress,
    Kind::Canvas,
    Kind::Status(Status::Warn),
    Kind::MenuItem,
];
const WORDS: [&str; 8] = [
    "",
    "a",
    "Open",
    "Close all",
    "Ärger",
    "سلام",
    "漢字 mixed",
    "see /etc/half-open/a.b",
];
impl Part {
    /// A splitter has room for two.
    fn full(&self) -> bool {
        !self.kind.container() || matches!(self.kind, Kind::Split(_)) && self.parts.len() >= 2
    }
    fn regroup(&mut self, dice: &mut Dice) {
        self.kind = dice.one(&GROUPS);
        if self.parts.len() > 2 && matches!(self.kind, Kind::Split(_)) {
            self.kind = Kind::Column
        }
    }
    fn count(&self) -> usize {
        1 + self.parts.iter().map(Self::count).sum::<usize>()
    }
    /// The `n`th part in drawing order.
    fn nth(&mut self, n: &mut usize) -> Option<&mut Self> {
        if *n == 0 {
            return Some(self);
        }
        *n -= 1;
        self.parts.iter_mut().find_map(|p| p.nth(n))
    }
    fn any(&mut self, dice: &mut Dice) -> &mut Self {
        let mut n = dice.below(self.count());
        self.nth(&mut n).unwrap()
    }
    fn random(dice: &mut Dice, next: &mut Id, depth: usize) -> Self {
        *next += 1;
        let id = *next;
        if depth == 0 || dice.below(3) == 0 {
            let mut p = part(id, dice.one(&LEAVES), dice.one(&WORDS), vec![]);
            p.change_rows(dice);
            return p;
        }
        let count = dice.below(5);
        let parts = (0..count).map(|_| Self::random(dice, next, depth - 1));
        let mut p = part(id, Kind::Column, "", parts.collect());
        p.regroup(dice);
        p
    }
    fn change_rows(&mut self, dice: &mut Dice) {
        let first = dice.below(4) as Id;
        let rows = (0..dice.below(14) as Id).map(|i| (1 + first + i, dice.one(&WORDS).into()));
        self.rows = rows.collect();
    }
    /// Change one thing. The whole window is `self`.
    fn change(&mut self, dice: &mut Dice, next: &mut Id) {
        let what = dice.below(13);
        let whole = self.id;
        let p = self.any(dice);
        match what {
            0 | 1 => p.label = dice.one(&WORDS).into(),
            2 => p.min = (dice.below(90) as u32, dice.below(60) as u32),
            3 => p.padding = dice.below(9) as u16,
            4 => p.grow = dice.below(3) as u8,
            5 | 6 if p.id != whole => p.shown = !p.shown,
            7 => p.change_rows(dice),
            8 if p.kind.container() => p.regroup(dice),
            8 => p.kind = dice.one(&LEAVES),
            12 if p.kind == Kind::Paragraph => p.look = dice.below(10),
            12 => p.follow_end = !p.follow_end,
            9 if !p.full() => p.parts.push(Part::random(dice, next, 2)),
            // Take one out, and maybe put it back elsewhere.
            10 | 11 if !p.parts.is_empty() => {
                let at = dice.below(p.parts.len());
                let taken = p.parts.remove(at);
                let to = self.any(dice);
                if what == 11 && !to.full() {
                    let at = dice.below(to.parts.len() + 1);
                    to.parts.insert(at, taken)
                }
            }
            _ => {}
        }
    }
}
/// The same tree without anything that an earlier layout or paint left behind.
fn forgetful(t: &Tree) -> Tree {
    let mut new = Tree::new(t.root, t.nodes[&t.root].kind).unwrap();
    for (&id, n) in &t.nodes {
        let node = Node {
            label: (&*n.label).into(),
            text: n.text.as_deref().map(Rc::from),
            spans: n.spans.as_deref().map(Rc::from),
            large: n.large,
            min: n.min,
            padding: n.padding,
            checked: n.checked,
            grow: n.grow,
            enabled: n.enabled,
            visible: n.visible,
            parent: n.parent,
            children: n.children.clone(),
            scroll: n.scroll,
            follow_end: n.follow_end,
            at_end: n.at_end,
            loose: n.loose,
            field: n.field.clone(),
            rows: n.rows.iter().map(|(k, l)| (*k, (&**l).into())).collect(),
            chosen: n.chosen,
            highlighted: n.highlighted.clone(),
            table: n.table.as_ref().map(|t| {
                Box::new(crate::table::Table {
                    columns: t.columns.clone(),
                    rows: t.rows.clone(),
                    picked: t.picked.clone(),
                    seen: t.seen.clone(),
                    index: Rc::default(),
                    places: Vec::new(),
                    shown: None,
                    ..**t
                })
            }),
            ..Node::new(id, n.kind)
        };
        if n.kind == Kind::Table {
            new.tables.insert(id);
        }
        new.nodes.insert(id, node);
    }
    new.focus = t.focus;
    new.column = t.column;
    new.drag = t.drag;
    new.modal = t.modal;
    new
}
/// Do to a tree what a person or an app does between two layouts.
fn act(t: &mut Tree, dice: &mut Dice) {
    let ids: Vec<Id> = t.nodes.keys().copied().collect();
    let id = dice.one(&ids);
    let (x, y) = (dice.below(301) as i32, dice.below(160) as i32);
    // Most of these refuse most elements, which is as good a case.
    match dice.below(27) {
        0 | 1 => drop(t.scroll(id, dice.below(200) as i32 - 100)),
        2 => drop(t.show(id, dice.below(2) == 0)),
        3 => drop(t.enable(id, dice.below(2) == 0)),
        4 => drop(t.set_label(id, dice.one(&WORDS))),
        5 => drop(t.modal((dice.below(2) == 0).then_some(id))),
        6 | 7 => {
            t.press(x, y);
            t.release(x, y);
        }
        8 => drop(t.choose(dice.below(2) == 0)),
        9 => drop(t.traverse(dice.below(2) == 0)),
        10 => drop(t.edit(Edit::Insert(dice.one(&WORDS)))),
        11 => drop(t.edit(Edit::SelectAll)),
        12 => drop(t.split(id, dice.below(1_001) as u16)),
        13 => drop(t.remove(id)),
        14 => drop(t.edit(Edit::Move(Direction::Left, dice.below(2) == 0))),
        15 | 16 => {
            let lists = |n: &&Node| n.last_first_row() > 0 && n.clip != EMPTY;
            let list = t.nodes.values().find(lists).map(|n| (n.clip.x, n.clip.y));
            let (x, y) = list.filter(|_| dice.below(2) == 0).unwrap_or((x, y));
            t.wheel(x, y, dice.below(9) as i32 - 4);
        }
        17 | 18 => {
            // Hold a bar or a divider, and maybe go on with it after some layouts.
            let bars: Vec<Rect> = t.nodes.values().map(|n| clip(n.clip, n.bar)).collect();
            if let Some(r) = bars.into_iter().find(|r| *r != EMPTY) {
                t.press(r.x, r.y + dice.below(r.h as usize) as i32)
            }
            t.drag(x, y);
        }
        19 => t.drag(x, y),
        20 => t.reveal(id),
        21 => drop(t.step(dice.one(&[Step::Lines(1), Step::Pages(1), Step::Home, Step::End]))),
        22 => drop(t.step_split(if dice.below(2) == 0 {
            Direction::Left
        } else {
            Direction::Right
        })),
        23 => drop(t.highlight(id, &[1, 3])),
        _ => {
            use crate::table::Pick::{Extend, Only, Toggle};
            let tables = t.tables.iter().copied();
            let tables: Vec<_> = tables.filter(|id| t.active(*id)).collect();
            if !tables.is_empty() {
                let (id, how) = (dice.one(&tables), dice.one(&[Only, Toggle, Extend]));
                let rows = t.nodes[&id].table.as_ref().unwrap();
                let key = match rows.count {
                    0 => 7,
                    all => rows.rows.key(dice.below(all)),
                };
                match dice.below(3) {
                    0 => drop(t.pick(id, key, how)),
                    1 => drop(t.move_lead(id, dice.below(20) as isize - 9, how)),
                    _ => drop(t.reveal_row(id, key)),
                }
            }
        }
    }
}
#[test]
fn what_is_kept_never_shows_something_old() {
    let dice = &mut Dice(0x5eed);
    let mut next = 1;
    let mut appearance = Appearance::new(1);
    let mut env = appearance.snapshot();
    let (mut w, mut h, mut scale) = (301, 160, 1);
    let mut window = part(1, Kind::Column, "", vec![]);
    let mut t = window.build();
    let mut kept = 0;
    let mut dropped = false;
    let mut moved = [0; 3];
    let mut tables = [0; 3];
    let mut labels = 0;
    for step in 0..3_000 {
        // Now and then another window, so that all shapes come by.
        if step % 100 == 0 {
            let parts = (0..4).map(|_| Part::random(dice, &mut next, 3)).collect();
            window = part(1, dice.one(&[Kind::Column, Kind::Scroll]), "", parts);
            dropped = false;
        }
        let what = if step % 100 == 0 { 0 } else { dice.below(9) };
        let mut fresh = match what {
            0..=3 => {
                for _ in 0..=dice.below(3) {
                    window.change(dice, &mut next)
                }
                let mut fresh = window.build();
                fresh.retain_controls(&t);
                t = window.rebuild(&mut t);
                fresh
            }
            4..=6 => {
                for _ in 0..=dice.below(3) {
                    act(&mut t, dice)
                }
                t.needs_layout = true;
                forgetful(&t)
            }
            // The next window is refused, sometimes after a layout, and the old one goes on.
            8 => {
                let mut next_window = window.clone();
                next_window.change(dice, &mut next);
                let mut refused = next_window.rebuild(&mut t);
                if dice.below(2) == 0 {
                    refused.layout(w, h, scale, &env).unwrap()
                }
                dropped = true;
                t.needs_layout = true;
                forgetful(&t)
            }
            _ => {
                match dice.below(3) {
                    0 => (w, h) = (100 + dice.below(202) as u32, 40 + dice.below(121) as u32),
                    1 => scale = 3 - scale,
                    _ => {
                        let changes = ["", "font=17", "mono=20", "spacing=8", "locale=ar"];
                        let revision = env.revision + 1;
                        appearance.update(1, revision, dice.one(&changes)).unwrap();
                        env = appearance.snapshot();
                    }
                }
                forgetful(&t)
            }
        };
        t.layout(w, h, scale, &env).unwrap();
        fresh.layout(w, h, scale, &env).unwrap();
        // What stayed in place is drawn again too, as something may have moved off it.
        let damage = t.take_damage();
        assert!(
            what == 7 || damage == Some(Rect::new(0, 0, w, h)),
            "step {step}"
        );
        kept += fresh.take_work().arranged - t.take_work().arranged;
        assert_eq!(places(&t), places(&fresh), "step {step}");
        for (id, n) in &t.nodes {
            let f = &fresh.nodes[id];
            assert!(n.preferred == f.preferred, "step {step}");
            assert_eq!(n.scroll, f.scroll, "step {step}");
            assert_eq!((n.bar, n.overflow), (f.bar, f.overflow), "step {step}");
            assert_eq!(n.line_height, f.line_height, "step {step}");
            assert_eq!(n.text_place(), f.text_place(), "step {step}");
            labels += u32::from(n.has_chips() && n.scroll > 0 && n.clip != EMPTY);
            if let (Some(t), Some(f)) = (&n.table, &f.table) {
                let rows = |t: &crate::table::Table| -> Vec<_> {
                    let shown = t.shown.as_ref().unwrap().iter();
                    let row = |row: &crate::table::Shown| (row.at, row.key, row.cells.clone());
                    shown.map(row).collect()
                };
                assert_eq!((&t.places, rows(t)), (&f.places, rows(f)), "step {step}");
                assert_eq!(t.picked, f.picked, "step {step}");
                tables[0] += u32::from(n.scroll > 0);
                tables[1] += u32::from(!t.picked.keys.is_empty());
                tables[2] += u32::from(rows(t).len() > 1);
            }
        }
        assert!(
            paint(&t, &env, scale, true) == paint(&fresh, &env, scale, true),
            "step {step}"
        );
        assert_eq!(t.drawn(), fresh.drawn(), "step {step}");
        for _ in 0..5 {
            let (x, y) = (dice.below(301) as i32, dice.below(160) as i32);
            assert_eq!(t.hit(x, y), fresh.hit(x, y), "step {step}");
        }
        // It knows no text that it would not know when made anew. A line keeps the size of its
        // text, so sizes are compared for the texts without one.
        let known = |t: &Tree| {
            let mut known = t.texts.borrow().known_texts();
            for face in known.chunks_mut(2) {
                let (sizes, lines) = face.split_at_mut(1);
                sizes[0].retain(|text| !lines[0].contains(text))
            }
            known
        };
        let (known, expected) = (known(&t), known(&fresh));
        if dropped {
            // What the refused window took along is missing until it is needed.
            for (known, expected) in known.iter().zip(&expected) {
                assert!(known.iter().all(|t| expected.contains(t)), "step {step}")
            }
        } else {
            assert_eq!(known, expected, "step {step}");
        }
        let mixed = |t: &Tree| t.texts.borrow().known_mixed();
        assert_eq!(mixed(&t), mixed(&fresh), "step {step}");
        assert_eq!(t.focused(), fresh.focused(), "step {step}");
        moved[0] += u32::from(t.nodes.values().any(|n| n.loose));
        moved[1] += u32::from(t.nodes.values().any(|n| n.overflow > 0 && n.scroll > 0));
        moved[2] += u32::from(t.dragging().is_some());
    }
    // The comparison is worth something only if much was kept.
    assert!(kept > 10_000, "{kept}");
    assert!(moved.iter().all(|&steps| steps > 30), "{moved:?}");
    assert!(tables.iter().all(|&steps| steps > 30), "{tables:?}");
    assert!(labels > 30, "{labels}");
}
