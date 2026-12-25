//! What comes together in one turn, before the clients hear of it.
use super::*;

/// The client's handler puts an accepted shape into the layer before it takes
/// another message, so the answers to these have it.
#[test]
fn an_accepted_shape_survives_what_follows_it() {
    for room in [0, 400] {
        for other in 0..4 {
            let mut w = World::empty();
            w.open(1, frame(300, 200, 500, 400));
            w.room(room);
            w.grab(1, (40, 14));
            let mut g = w.copies[&1];
            (g.bare, g.mask) = (true, Default::default());
            let g = w.d.placement_with(1, Some(g)).unwrap_or(g);
            w.tell(1, g);
            assert!(w.geometry(1).bare && g.bare);
            match other {
                0 => w.events(&[(REL, 0, 50), UP], false),
                1 => {
                    w.events(&[UP], false);
                    for on in [true, false] {
                        let g = w.d.request_fullscreen(&w.l, 1, on).unwrap();
                        w.tell(1, g);
                    }
                }
                2 => {
                    w.d.reserve_top(&w.l, 700);
                }
                _ => {}
            }
            // Once: nothing comes again later.
            for _ in 0..3 {
                assert_eq!(w.copies[&1].bare, w.geometry(1).bare);
                w.turn();
                assert!(w.geometry(1).bare, "{room} {other}");
                assert_eq!(w.copies[&1], w.geometry(1), "{room} {other}");
            }
        }
    }
}
/// The lower edge stays where it is, but not under a bar that came meanwhile.
#[test]
fn the_upper_edge_goes_on_when_the_bar_comes() {
    for (y, h, dy, now) in [
        (700, 380, -50, 650),
        (700, 380, 60, 760),
        (900, 180, -300, 600),
        // Too low for the least height, so it goes up.
        (948, 132, 0, 918),
    ] {
        let mut w = World::empty();
        w.bar(false);
        w.open(1, frame(300, y, 500, h));
        w.grab(1, (250, 2));
        w.bar(true);
        assert!(matches!(w.d.grab, Grab::Frame { .. }));
        w.events(&[(REL, 1, dy)], false);
        let (_, top, _, high) = w.place(1);
        assert_eq!((top, top + high), (now, 1050), "{y} {h} {dy}");
        w.events(&[UP], false);
        w.turn();
        assert_eq!(w.place(1), (300, top, 500, high));
    }
    // Above the bar it is as it was.
    let mut w = World::empty();
    w.open(1, frame(300, 200, 500, 400));
    w.upper_edge(1, -50);
    assert_eq!(w.place(1), (300, 150, 500, 450));
}
/// The bar leaves 132 pixels, and that is just enough for the least window.
#[test]
fn the_upper_edge_moves_on_a_low_screen() {
    for height in [162, 163, 170, 300] {
        for room in [0, 40] {
            for dy in [-200, -3, 0, 3, 200] {
                let mut w = World::empty();
                w.bar(false);
                (w.l.width, w.l.height, w.l.stride) = (640, height, 640);
                w.room(room);
                w.open(1, frame(100, height - 132, 300, 132));
                w.room(room);
                w.grab(1, (150, 2));
                w.bar(true);
                w.events(&[(REL, 1, dy)], false);
                let c = w.geometry(1).content;
                assert!(c.h >= 100 && c.y >= 28 && c.y + c.h <= height);
            }
        }
    }
}
