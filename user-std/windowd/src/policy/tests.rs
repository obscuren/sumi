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
