use super::*;
use sumi_gfx::appearance::Appearance;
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
        t.add(MAX_DEPTH as u64, Node::new(64, Kind::Row)),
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
