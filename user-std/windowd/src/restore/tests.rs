use super::*;
fn key(user: u32, role: u64) -> Key {
    Key {
        user,
        installation: [1; 32],
        role,
    }
}
fn example() -> Saved {
    Saved {
        output: 9,
        normal: Bounds {
            x: -900,
            y: 0,
            w: 640,
            h: 400,
        },
        mode: SNAP_RIGHT,
        prior: NORMAL,
        desktop: 4,
        minimized: false,
    }
}
fn outputs() -> [Output; 2] {
    [
        Output {
            id: 9,
            bounds: Bounds {
                x: -1024,
                y: 0,
                w: 960,
                h: 580,
            },
            scale: 2,
            insets: [0; 4],
        },
        Output {
            id: 7,
            bounds: Bounds {
                x: 0,
                y: 0,
                w: 801,
                h: 600,
            },
            scale: 1,
            insets: [0, 28, 0, 20],
        },
    ]
}
#[test]
fn restoration_selects_one_scale_and_reflows_on_removal() {
    let all = outputs();
    let map = Layout::new(7, &all).unwrap();
    let p = example().restore(&map, 4).unwrap();
    assert_eq!(p.output.id, 9);
    assert_eq!(p.output.scale, 2);
    assert_eq!(
        p.effective,
        Bounds {
            x: -544,
            y: 0,
            w: 480,
            h: 580
        }
    );
    let one = Layout::new(7, &all[1..]).unwrap();
    let r = example().restore(&one, 2).unwrap();
    assert_eq!(r.output.id, 7);
    assert_eq!(r.output.scale, 1);
    assert_eq!(
        r.normal,
        Bounds {
            x: 0,
            y: 28,
            w: 640,
            h: 400
        }
    );
    assert_eq!(
        r.effective,
        Bounds {
            x: 400,
            y: 28,
            w: 401,
            h: 552
        }
    );
    assert_eq!(r.desktop, 2);
}
#[test]
fn cache_is_bounded_and_never_uses_a_title_or_pid() {
    let mut db = Cache::default();
    let a = key(1, 1);
    db.remember(a, example());
    assert_eq!(db.get(a), Some(example()));
    assert!(db.get(key(2, 1)).is_none());
    assert!(db.get(key(1, 2)).is_none());
    assert!(
        db.get(Key {
            installation: [3; 32],
            ..a
        })
        .is_none()
    );
    for role in 2..=(MAX_RECORDS as u64 + 1) {
        db.remember(key(1, role), example());
    }
    assert!(db.get(a).is_none());
    db.remember(
        key(1, 2),
        Saved {
            desktop: 1,
            ..example()
        },
    );
    assert_eq!(db.get(key(1, 2)).unwrap().desktop, 1);
    db.revoke(1, [1; 32]);
    assert!(db.get(key(1, 2)).is_none());
}
#[test]
fn fail_closed_on_invalid_or_transient_geometry() {
    let outputs = outputs();
    let l = Layout::new(7, &outputs).unwrap();
    for r in [
        Saved {
            desktop: 0,
            ..example()
        },
        Saved {
            mode: 255,
            ..example()
        },
        Saved {
            prior: FULLSCREEN,
            ..example()
        },
        Saved {
            normal: Bounds {
                w: u32::MAX,
                ..example().normal
            },
            ..example()
        },
    ] {
        assert!(r.restore(&l, 4).is_none());
    }
    assert!(example().restore(&l, 0).is_none());
}

#[test]
fn saved_window_reflows_on_a_smaller_seat_with_the_same_output_id() {
    use crate::{Desk, state::Image};
    let old = AttachedDesktop {
        generation: 1,
        width: 1920,
        height: 1200,
        stride: 1920,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    let mut desk = Desk::default();
    let mut geometry = Geometry::new((old.width, old.height), 800, 600).unwrap();
    geometry.policy = true;
    geometry.content.x = 1104;
    geometry.content.y = 588;
    desk.publish(
        &old,
        Image {
            surface: 9,
            commit: 1,
            geometry,
        },
        "Edit",
        vec![0; 800 * 600],
    )
    .unwrap();
    let saved = desk.saved(9).unwrap();
    assert_eq!(
        saved.seat(&old).unwrap().geometry(geometry, false).unwrap(),
        geometry
    );

    let new = AttachedDesktop {
        generation: 2,
        width: 1280,
        height: 800,
        stride: 1280,
        ..old
    };
    let mut fresh = Geometry::new((new.width, new.height), 480, 300).unwrap();
    fresh.policy = true;
    let placed = saved.seat(&new).unwrap();
    assert_eq!(placed.output.id, saved.output);
    assert_eq!(
        placed.geometry(fresh, false).unwrap().outer(),
        Rect {
            x: 472,
            y: 168,
            w: 808,
            h: 632
        }
    );
    let snapped = Saved {
        mode: SNAP_RIGHT,
        ..saved
    }
    .seat(&new)
    .unwrap();
    assert_eq!(
        snapped.geometry(fresh, false).unwrap().outer(),
        Rect {
            x: 640,
            y: 0,
            w: 640,
            h: 800
        }
    );
    assert_eq!(snapped.geometry(fresh, true), placed.geometry(fresh, false));
}
