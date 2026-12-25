use super::*;
fn rect(x: i32, y: i32, w: u32, h: u32) -> Bounds {
    Bounds { x, y, w, h }
}
fn outputs() -> [Output; 2] {
    [
        Output {
            id: 2,
            bounds: rect(-640, -50, 640, 450),
            scale: 2,
            insets: [0; 4],
        },
        Output {
            id: 1,
            bounds: rect(0, 0, 1001, 700),
            scale: 1,
            insets: [0, 28, 0, 12],
        },
    ]
}
#[test]
fn stable_ties_and_disconnected_outputs() {
    let [left, main] = outputs();
    let both = outputs();
    let map = Layout::new(1, &both).unwrap();
    let b = rect(-120, 0, 240, 240);
    assert_eq!(map.choose(b, 2), left);
    assert_eq!(map.choose(b, 9), main);
    assert_eq!(map.choose(rect(-121, 0, 240, 240), 1), left);
    assert_eq!(map.choose(rect(-8000, 0, 240, 240), 2), main);
    let single = [main];
    let one = Layout::new(1, &single).unwrap();
    let old = rect(-640, -50, 500, 300);
    let o = one.choose(old, 2);
    assert_eq!(o.place(old, NORMAL), rect(0, 28, 500, 300));
    assert_eq!(left.pixels(), (1280, 900));
}
#[test]
fn rejects_ambiguous_or_impossible_layout() {
    let [a, b] = outputs();
    for bad in [
        Output { id: 1, ..a },
        Output { id: 0, ..a },
        Output { scale: 0, ..a },
        Output { scale: 3, ..a },
        Output {
            bounds: rect(-600, 10, 700, 400),
            ..a
        },
        Output {
            bounds: rect(i32::MAX, 0, 640, 300),
            ..a
        },
        Output {
            insets: [u32::MAX, 0, 2, 0],
            ..a
        },
        Output {
            insets: [0, 350, 0, 20],
            ..a
        },
    ] {
        assert!(Layout::new(1, &[b, bad]).is_err());
    }
    assert!(Layout::new(1, &[a]).is_err());
}
#[test]
fn work_area_odd_split_and_fullscreen() {
    let [_, o] = outputs();
    let n = rect(400, 200, 600, 300);
    assert_eq!(o.place(n, SNAP_LEFT), rect(0, 28, 500, 660));
    assert_eq!(o.place(n, SNAP_RIGHT), rect(500, 28, 501, 660));
    assert_eq!(o.place(n, MAXIMIZED), rect(0, 28, 1001, 660));
    assert_eq!(o.place(n, FULLSCREEN), o.bounds);
    assert_eq!(o.place(n, NORMAL), n);
}

/// 1920x1080 with the bar, and as little left for windows as there may be.
fn room() -> Room {
    let room = Room::new((1920, 1080), 2000, 30);
    assert_eq!((room.top, 1050 - room.top), (845, 205));
    room
}
/// xorshift. A fixed seed, so that a failure comes again.
fn random(seed: &mut u64, below: u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 20) as u32 % below
}
/// A window somewhere on the desktop above the bar.
fn some(seed: &mut u64, end: u32) -> Bounds {
    let (w, h) = (168 + random(seed, 1700), 132 + random(seed, end - 131));
    rect(
        random(seed, 1921 - w) as i32,
        random(seed, end - h + 1) as i32,
        w,
        h,
    )
}
#[test]
fn shrink_keeps_x_and_width() {
    let room = Room::new((1920, 1080), 525, 30);
    let shown = room.shrink(rect(301, 200, 777, 600));
    assert_eq!(shown, rect(301, 625, 777, 300));
    // All of the desktop is all of what is left.
    assert_eq!(room.shrink(rect(0, 0, 1920, 1050)), rect(0, 525, 1920, 525));
}
#[test]
fn no_window_gets_lower_than_132() {
    // It moves up instead, and lies inside.
    assert_eq!(
        room().shrink(rect(10, 850, 400, 200)),
        rect(10, 918, 400, 132)
    );
    let mut seed = 7;
    for _ in 0..5000 {
        let room = Room::new((1920, 1080), random(&mut seed, 2000), 30);
        let full = some(&mut seed, 1050);
        let b = room.shrink(full);
        assert!(b.h >= 132 && b.h <= full.h, "{full:?} {b:?}");
        assert!(b.y >= room.top as i32 && b.y as u32 + b.h <= 1050, "{b:?}");
        assert_eq!((b.x, b.w), (full.x, full.w));
    }
    // A bare window may be lower. It does not grow.
    assert_eq!(room().shrink(rect(0, 0, 200, 100)).h, 100);
}
#[test]
fn a_low_bare_window_keeps_its_height_and_the_other_edge() {
    let room = room();
    let full = rect(0, 500, 400, 100);
    let shown = room.shrink(full);
    assert_eq!(shown.h, 100);
    // One edge moves in by a pixel. In the full desktop that is more than one.
    let upper = room.grow(full, shown, rect(0, shown.y + 1, 400, 99));
    assert_eq!(upper, rect(0, 501, 400, 99));
    let lower = room.grow(full, shown, rect(0, shown.y, 400, 99));
    assert_eq!(lower, rect(0, 500, 400, 99));
    // Left lower than the bar allows, it is back above it.
    let below = room.grow(full, shown, rect(0, 1000, 400, 100));
    assert_eq!(below, rect(0, 950, 400, 100));
}
#[test]
fn without_room_nothing_changes() {
    let mut seed = 11;
    for output in [(0, 0), (1920, 1080)] {
        let room = Room::new(output, 0, 30);
        for _ in 0..1000 {
            let (a, b, c) = (
                some(&mut seed, 1080),
                some(&mut seed, 1080),
                some(&mut seed, 1080),
            );
            assert_eq!(room.shrink(a), a);
            assert_eq!(room.grow(a, b, c), c);
        }
    }
    // A desktop that has nothing to spare.
    assert_eq!(Room::new((640, 235), 100, 30).top, 0);
}
#[test]
fn grow_takes_only_what_changed() {
    let mut seed = 13;
    for _ in 0..5000 {
        let room = Room::new((1920, 1080), random(&mut seed, 2000), 30);
        let full = some(&mut seed, 1050);
        let shown = room.shrink(full);
        assert_eq!(room.grow(full, shown, shown), full);
        // To the side and wider.
        let now = Bounds {
            x: 3,
            w: 222,
            ..shown
        };
        let wanted = Bounds {
            x: 3,
            w: 222,
            ..full
        };
        assert_eq!(room.grow(full, shown, now), wanted);
        // A move keeps the height.
        if shown.y as u32 > room.top {
            let now = Bounds {
                y: shown.y - 1,
                ..shown
            };
            let b = room.grow(full, shown, now);
            assert_eq!((b.x, b.w, b.h), (full.x, full.w, full.h));
            assert!(b.y <= full.y);
        }
    }
}
#[test]
fn a_small_move_at_the_limit_is_a_small_move() {
    let full = rect(10, 850, 400, 200);
    let shown = room().shrink(full);
    let up = room().grow(full, shown, rect(10, shown.y - 1, 400, shown.h));
    assert!((838..850).contains(&up.y), "{up:?}");
    assert_eq!(up.h, 200);
    // And back again to the very place.
    assert_eq!(room().grow(full, shown, shown), full);
}
#[test]
fn the_three_points_hold() {
    let room = room();
    let low = |b: Bounds| b.y as u32 + b.h;
    for full in [rect(0, 300, 400, 500), rect(0, 700, 400, 150)] {
        let shown = room.shrink(full);
        let at = |y: u32| room.grow(full, shown, rect(0, y as i32, 400, shown.h));
        assert_eq!(at(room.top).y, 0);
        assert_eq!(at(shown.y as u32).y, full.y);
        // One that is the lowest already has no other place than its own there.
        if low(shown) < 1050 {
            assert_eq!(low(at(1050 - shown.h)), 1050);
        }
        // For an edge the last point is the edge of the desktop.
        let upper = |y: u32| room.grow(full, shown, rect(0, y as i32, 400, low(shown) - y));
        assert_eq!(upper(room.top).y, 0);
        let lower = |y: u32| room.grow(full, shown, rect(0, shown.y, 400, y - shown.y as u32));
        if low(shown) < 1050 {
            assert_eq!(low(lower(1050)), 1050);
        }
    }
}
#[test]
fn a_resize_leaves_the_other_edge() {
    let room = Room::new((1920, 1080), 525, 30);
    let full = rect(0, 200, 400, 600);
    let shown = room.shrink(full);
    assert_eq!(shown, rect(0, 625, 400, 300));
    // The lower edge from 925 to 987, half way to the bar.
    let b = room.grow(full, shown, rect(0, 625, 400, 362));
    assert_eq!((b.y, b.h), (200, 724));
    // The upper edge from 625 to 575, half way to the top.
    let b = room.grow(full, shown, rect(0, 575, 400, 350));
    assert_eq!((b.y, b.h), (100, 700));
}
#[test]
fn grow_stays_inside() {
    let mut seed = 17;
    for _ in 0..20000 {
        let room = Room::new((1920, 1080), 1 + random(&mut seed, 2000), 30);
        let full = some(&mut seed, 1050);
        let shown = room.shrink(full);
        let h = 132 + random(&mut seed, 1050 - room.top - 131);
        let y = room.top + random(&mut seed, 1050 - room.top - h + 1);
        for h in [h, shown.h.min(1050 - y)] {
            let b = room.grow(full, shown, rect(5, y as i32, 300, h));
            assert!(b.y >= 0 && b.h >= 132, "{b:?}");
            assert!(b.y as u32 + b.h <= 1050, "{b:?}");
            assert_eq!((b.x, b.w), (5, 300));
        }
    }
}
