use super::*;
use crate::{
    Gone::{self, *},
    budget,
    interaction::{Action, Routing},
    observe::Grants,
    state::{Geometry, Image},
};
use sumi_proto::{
    input::{BUTTON, KEY},
    screen::{Rect, mods::SUPER},
    window::{
        MOTION,
        admission::Component,
        desktop::{ACTIVATE, Hotkey, Manage, chooser::*},
    },
};

/// The window that Super+Tab leaves, the covered one it goes to, and the
/// shell's switcher.
const OLD: u64 = 20;
const NEW: u64 = 9;
const SWITCHER: u64 = 10;
const SUPER_KEY: u16 = 0xe3;
const LIMIT: u64 = 2_000_000_000;
/// The time of the events that `batch` makes.
const T: u64 = 7;

/// One key event as a window got it.
type Got = (u64, u16, i32);

fn publish(d: &mut Desk, l: &AttachedDesktop, id: u64, content: Rect) {
    let mut geometry = Geometry::new((l.width, l.height), content.w, content.h).unwrap();
    geometry.policy = true;
    geometry.content = content;
    d.publish(
        l,
        Image {
            surface: id,
            commit: 1,
            geometry,
        },
        "Window",
        vec![0; (content.w * content.h) as usize],
    )
    .unwrap();
}
/// OLD covers NEW, and both are on screen. `Super+Tab` is the switcher's.
fn desk() -> (Desk, AttachedDesktop) {
    let (mut d, l) = super::interaction::map_with_policy(true);
    let big = Rect {
        x: 40,
        y: 40,
        w: 800,
        h: 600,
    };
    publish(&mut d, &l, OLD, big);
    bind_switcher(&mut d);
    present(&mut d, &l);
    assert!(d.focused(OLD) && !d.visible(NEW));
    (d, l)
}
fn bind_switcher(d: &mut Desk) {
    let tab = Hotkey {
        generation: 1,
        key: TAB,
        mods: SUPER,
        action: BEGIN,
    };
    d.bind_key(SWITCHER, budget::grants(Component::Switcher), &tab)
        .unwrap();
}
fn present(d: &mut Desk, l: &AttachedDesktop) {
    let mut pixels = vec![0; (l.stride * l.height) as usize];
    if let Some(f) = d.paint(l, &mut pixels).unwrap() {
        ack(d, f, true);
    }
}
fn keys_of(routes: impl IntoIterator<Item = (u64, Routing)>) -> Vec<Got> {
    let mut got = Vec::new();
    for (id, r) in routes {
        for a in r.actions {
            if let Action::Input(events) = a {
                assert!(events.len() <= sumi_proto::screen::MAX_INPUTS);
                got.extend(
                    events
                        .iter()
                        .filter(|e| e.kind == KEY)
                        .map(|e| (id, e.code, e.value)),
                );
            }
        }
    }
    got
}
fn at(epoch: u64, time_ns: u64, keys: &[(u16, i32, u16)]) -> SeatInput {
    let events = keys
        .iter()
        .map(|&(k, v, _)| (KEY, k, v))
        .collect::<Vec<_>>();
    let mut b = batch(epoch, &events);
    for (e, (_, _, m)) in b.input.events.iter_mut().zip(keys) {
        e.mods = *m;
        e.time_ns = time_ns;
    }
    b
}
/// What windows get at once. As in the server's loop, keys that waited
/// follow after the clients have heard of their focus.
fn feed(d: &mut Desk, l: &AttachedDesktop, keys: &[(u16, i32, u16)]) -> Vec<Got> {
    let epoch = d.current.as_ref().unwrap().epoch;
    let mut got = keys_of(d.seat_input(l, &at(epoch, T, keys)));
    got.extend(keys_of(d.take_kept(T)));
    got
}
fn tap(key: u16) -> [(u16, i32, u16); 2] {
    [(key, 1, 0), (key, 0, 0)]
}
/// Super+Tab, and Super up: the switcher is told to activate its choice.
fn choose(d: &mut Desk, l: &AttachedDesktop) {
    let got = feed(
        d,
        l,
        &[
            (SUPER_KEY, 1, SUPER),
            (TAB, 1, SUPER),
            (TAB, 0, SUPER),
            (SUPER_KEY, 0, 0),
        ],
    );
    assert!(got.iter().all(|&(_, k, _)| k == SUPER_KEY), "{got:?}");
}
fn activate(target: u64) -> Manage {
    Manage {
        generation: 1,
        operation: ACTIVATE,
        target,
        value: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }
}
fn answer(d: &mut Desk, l: &AttachedDesktop, target: u64) -> Result<(), Status> {
    let rights = budget::grants(Component::Switcher);
    d.manage_by(SWITCHER, l, rights, 1, &activate(target), Ok(()))
}

#[test]
fn keys_after_super_tab_reach_the_new_window_once_and_in_order() {
    let (mut d, l) = desk();
    // `e` comes in the batch that ends the choice, `x` before the switcher
    // has answered.
    let got = feed(
        &mut d,
        &l,
        &[
            (SUPER_KEY, 1, SUPER),
            (TAB, 1, SUPER),
            (TAB, 0, SUPER),
            (SUPER_KEY, 0, 0),
            (8, 1, 0),
            (8, 0, 0),
        ],
    );
    assert_eq!(got, [(OLD, SUPER_KEY, 1), (OLD, SUPER_KEY, 0)]);
    assert_eq!(feed(&mut d, &l, &tap(27)), []);
    answer(&mut d, &l, NEW).unwrap();
    assert!(d.focused(NEW));
    // Active, but no frame has shown it yet.
    assert_eq!(feed(&mut d, &l, &tap(12)), []);
    let mut pixels = vec![0; (l.stride * l.height) as usize];
    let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(feed(&mut d, &l, &[(23, 1, 0)]), []);
    ack(&mut d, frame, true);
    // The next key arrives before the loop has handed over the kept ones.
    assert_eq!(
        feed(&mut d, &l, &[(23, 0, 0), (40, 1, 0)]),
        [
            (NEW, 8, 1),
            (NEW, 8, 0),
            (NEW, 27, 1),
            (NEW, 27, 0),
            (NEW, 12, 1),
            (NEW, 12, 0),
            (NEW, 23, 1),
            (NEW, 23, 0),
            (NEW, 40, 1)
        ]
    );
    assert!(d.take_kept(T).is_none());
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert_eq!(feed(&mut d, &l, &[(40, 0, 0)]), [(NEW, 40, 0)]);
}

#[test]
fn a_new_window_that_is_already_in_view_takes_the_keys_with_the_answer() {
    let (mut d, l) = desk();
    let aside = Rect {
        x: 860,
        y: 40,
        w: 160,
        h: 100,
    };
    publish(&mut d, &l, 30, aside);
    present(&mut d, &l);
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    answer(&mut d, &l, OLD).unwrap();
    assert_eq!(keys_of(d.take_kept(T)), [(OLD, 8, 1), (OLD, 8, 0)]);
}

#[test]
fn at_most_sixty_four_keys_wait() {
    for extra in [false, true] {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        let mut want = Vec::new();
        for i in 0..64 {
            assert_eq!(feed(&mut d, &l, &tap(4 + i % 26)), []);
            want.extend([(NEW, 4 + i % 26, 1), (NEW, 4 + i % 26, 0)]);
        }
        if extra {
            assert_eq!(feed(&mut d, &l, &[(40, 1, 0)]), []);
            want.clear();
        }
        answer(&mut d, &l, NEW).unwrap();
        // Text with a hole in it is worse than none: they are all dropped,
        // and so is what follows until the window takes input.
        if extra {
            assert_eq!(feed(&mut d, &l, &tap(5)), []);
        }
        present(&mut d, &l);
        assert_eq!(keys_of(d.take_kept(T)), want);
        if extra {
            assert_eq!(feed(&mut d, &l, &[(40, 0, 0)]), []);
        }
        assert_eq!(feed(&mut d, &l, &[(6, 1, 0)]), [(NEW, 6, 1)]);
    }
}

#[test]
fn keys_wait_at_most_two_seconds() {
    for answered in [false, true] {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
        assert_eq!(d.kept_deadline(), T + LIMIT);
        if answered {
            answer(&mut d, &l, NEW).unwrap();
            // The time runs from the choice.
            assert_eq!(d.kept_deadline(), T + LIMIT);
        }
        assert!(d.take_kept(T + LIMIT - 1).is_none());
        assert_eq!(d.kept_deadline(), T + LIMIT);
        assert!(d.take_kept(T + LIMIT).is_none());
        assert_eq!(d.kept_deadline(), u64::MAX);
        if !answered {
            // A switcher that does not answer cannot hold the keyboard.
            assert_eq!(feed(&mut d, &l, &[(8, 0, 0)]), []);
            assert_eq!(feed(&mut d, &l, &[(27, 1, 0)]), [(OLD, 27, 1)]);
            answer(&mut d, &l, NEW).unwrap();
        }
        present(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &[(12, 1, 0)]), [(NEW, 12, 1)]);
    }
    // An event that is itself too late ends the wait, without the timer.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    assert_eq!(
        keys_of(d.seat_input(&l, &at(1, T + LIMIT, &[(27, 1, 0)]))),
        [(OLD, 27, 1)]
    );
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert!(d.take_kept(T + 1).is_none());
}

#[test]
fn a_failed_switch_drops_the_keys() {
    // The server refuses the activation.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
    assert!(answer(&mut d, &l, 77).is_err());
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert_eq!(feed(&mut d, &l, &[(8, 2, 0), (8, 0, 0)]), []);
    assert_eq!(feed(&mut d, &l, &[(27, 1, 0)]), [(OLD, 27, 1)]);

    // The switcher dies, or gives its shortcut back.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
    d.remove_surface(SWITCHER);
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert_eq!(feed(&mut d, &l, &[(8, 0, 0), (27, 1, 0)]), [(OLD, 27, 1)]);

    // The new window goes away before it is shown.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
    d.remove_surface(NEW);
    assert!(d.focused(OLD));
    assert!(d.take_kept(T).is_none());
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert_eq!(feed(&mut d, &l, &[(8, 0, 0), (27, 1, 0)]), [(OLD, 27, 1)]);

    // Another window takes the focus first.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
    let small = Rect {
        x: 860,
        y: 40,
        w: 160,
        h: 100,
    };
    publish(&mut d, &l, 30, small);
    present(&mut d, &l);
    assert!(d.focused(30));
    assert_eq!(feed(&mut d, &l, &[(8, 0, 0)]), []);
    assert_eq!(d.kept_deadline(), u64::MAX);
    d.raise(NEW);
    present(&mut d, &l);
    assert!(d.take_kept(T).is_none());
}

/// D7, D7a and D7e: dispd starts a new epoch for the lock screen, an admin
/// box, a console and another session. Nothing typed before it is given out
/// after it, and nothing typed for the protected screen is kept at all.
#[test]
fn no_key_crosses_a_lock_an_admin_box_or_a_session() {
    for answered in [false, true] {
        for blocked in [false, true] {
            let (mut d, l) = desk();
            choose(&mut d, &l);
            assert_eq!(feed(&mut d, &l, &tap(8)), []);
            if answered {
                answer(&mut d, &l, NEW).unwrap();
                assert_eq!(feed(&mut d, &l, &tap(27)), []);
            }
            let mut epoch = 1;
            if blocked {
                epoch += 1;
                d.state(state(epoch, false)).unwrap();
                assert_eq!(d.kept_deadline(), u64::MAX);
                // Typed under the box, whichever epoch it claims.
                for e in [1, epoch] {
                    assert!(d.seat_input(&l, &at(e, T, &tap(30))).is_empty());
                }
                assert!(d.take_kept(T).is_none());
                // The switcher's late answer is refused as well.
                assert!(answer(&mut d, &l, NEW).is_err());
            }
            epoch += 1;
            d.state(state(epoch, true)).unwrap();
            assert_eq!(d.kept_deadline(), u64::MAX);
            assert!(d.seat_input(&l, &at(1, T, &tap(31))).is_empty());
            answer(&mut d, &l, NEW).unwrap();
            present(&mut d, &l);
            assert!(d.focused(NEW) && d.visible(NEW));
            assert!(d.take_kept(T).is_none());
            // The desk works as before in the new epoch.
            assert_eq!(feed(&mut d, &l, &[(12, 1, 0)]), [(NEW, 12, 1)]);
            assert_eq!(feed(&mut d, &l, &[(8, 0, 0), (30, 0, 0)]), []);
        }
    }
}

#[test]
fn releases_and_repeats_stay_with_the_window_that_saw_the_press() {
    // `a` is down in the old window when the switch starts.
    let (mut d, l) = desk();
    assert_eq!(feed(&mut d, &l, &[(4, 1, 0)]), [(OLD, 4, 1)]);
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(4, 2, 0)]), []);
    assert_eq!(feed(&mut d, &l, &[(4, 0, 0)]), [(OLD, 4, 0)]);
    // `e` stays down until after the switch, `x` repeats while it waits.
    assert_eq!(
        feed(&mut d, &l, &[(8, 1, 0), (27, 1, 0), (27, 2, 0), (27, 0, 0)]),
        []
    );
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(
        keys_of(d.take_kept(T)),
        [(NEW, 8, 1), (NEW, 27, 1), (NEW, 27, 2), (NEW, 27, 0)]
    );
    assert_eq!(
        feed(&mut d, &l, &[(8, 2, 0), (8, 0, 0), (8, 0, 0)]),
        [(NEW, 8, 2), (NEW, 8, 0)]
    );

    // A key held in the old window over the whole switch: the focus reset
    // releases it there, and the new window never hears of it.
    let (mut d, l) = desk();
    assert_eq!(feed(&mut d, &l, &[(4, 1, 0)]), [(OLD, 4, 1)]);
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &[(4, 2, 0)]), []);
    present(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(4, 2, 0), (4, 0, 0)]), []);
}

#[test]
fn a_window_menu_does_not_leave_a_waiting_key_down() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    // The menu takes the release of `e`, and closes before the frame.
    let got = feed(
        &mut d,
        &l,
        &[
            (8, 1, 0),
            (0x29, 1, SUPER),
            (0x29, 0, 0),
            (8, 0, 0),
            (0x29, 1, 0),
            (0x29, 0, 0),
        ],
    );
    assert_eq!(got, []);
    assert!(!d.menu_open());
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
}

#[test]
fn shortcuts_work_while_keys_wait() {
    let (mut d, l) = desk();
    let extension = Hotkey {
        generation: 1,
        key: 23,
        mods: SUPER | sumi_proto::screen::mods::SHIFT,
        action: 5,
    };
    let rights = Grants {
        hotkey: Some((extension.key, extension.mods)),
        ..Default::default()
    };
    d.bind_key(40, rights, &extension).unwrap();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    let shortcuts = |d: &mut Desk, keys: &[(u16, i32, u16)]| {
        d.seat_input(&l, &at(1, T, keys))
            .into_iter()
            .flat_map(|(id, r)| r.actions.into_iter().map(move |a| (id, a)))
            .filter_map(|(id, a)| match a {
                Action::Shortcut(code) => Some((id, code)),
                Action::Input(_) => panic!("a shortcut reached {id}"),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shortcuts(&mut d, &[(23, 1, extension.mods), (23, 0, 0)]),
        [(40, 5)]
    );
    answer(&mut d, &l, NEW).unwrap();
    // Maximise the new window. The keys still wait for it.
    assert!(shortcuts(&mut d, &[(0x52, 1, SUPER), (0x52, 0, 0)]).is_empty());
    let top = d.scene.unwrap().layers.top().unwrap().image;
    assert_eq!(
        (top.surface, top.geometry.mode),
        (NEW, sumi_proto::window::MAXIMIZED)
    );
    // The switcher can start again.
    assert_eq!(
        shortcuts(&mut d, &[(TAB, 1, SUPER), (TAB, 0, SUPER)]),
        [(SWITCHER, BEGIN)]
    );
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
}

#[test]
fn a_second_switch_never_passes_the_keys_of_the_first() {
    // Answered, not shown: the keys were for the first choice.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(27)), []);
    answer(&mut d, &l, OLD).unwrap();
    assert_eq!(keys_of(d.take_kept(T)), [(OLD, 27, 1), (OLD, 27, 0)]);

    // Two choices before the first answer: the last answer names the window.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(27)), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert!(d.take_kept(T).is_none());
    assert_eq!(feed(&mut d, &l, &tap(12)), []);
    answer(&mut d, &l, OLD).unwrap();
    present(&mut d, &l);
    assert_eq!(
        keys_of(d.take_kept(T)),
        [(OLD, 27, 1), (OLD, 27, 0), (OLD, 12, 1), (OLD, 12, 0)]
    );
}

#[test]
fn other_keyboard_switches_keep_the_keys_as_well() {
    // Super+M minimises the front window, Super+Shift+2 sends it away. Both
    // give the focus to the covered window.
    for (key, m) in [
        (0x10, SUPER),
        (0x1f, SUPER | sumi_proto::screen::mods::SHIFT),
    ] {
        let (mut d, l) = desk();
        assert_eq!(
            feed(
                &mut d,
                &l,
                &[(key, 1, m), (key, 0, 0), (8, 1, 0), (8, 0, 0)]
            ),
            []
        );
        assert!(d.focused(NEW));
        assert_eq!(d.kept_deadline(), T + LIMIT);
        present(&mut d, &l);
        assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
    }
    // Super+2 and back, each shown before the next. Keys typed on the empty
    // desktop belong to no window.
    let (mut d, l) = desk();
    assert_eq!(
        feed(&mut d, &l, &[(0x1f, 1, SUPER), (0x1f, 0, 0), (8, 1, 0)]),
        []
    );
    present(&mut d, &l);
    assert_eq!(
        feed(&mut d, &l, &[(0x1e, 1, SUPER), (0x1e, 0, 0), (27, 1, 0)]),
        []
    );
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(OLD, 27, 1)]);
}

#[test]
fn a_switch_without_the_keyboard_keeps_nothing() {
    // The bar activates a window for a click.
    let (mut d, l) = desk();
    let rights = budget::grants(Component::Panel);
    d.manage_by(BAR, &l, rights, 1, &activate(NEW), Ok(()))
        .unwrap();
    assert!(d.focused(NEW));
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    assert_eq!(d.kept_deadline(), u64::MAX);
    present(&mut d, &l);
    assert!(d.take_kept(T).is_none());

    // A click while keys wait is dropped as before, never delivered late.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
    let clicks = d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    assert!(
        clicks
            .iter()
            .all(|(_, r)| r.actions.iter().all(|a| !matches!(a, Action::Input(_))))
    );
}

#[test]
fn super_tab_without_a_window_does_not_hold_the_keyboard() {
    let (mut d, l) = desk();
    d.remove_surface(OLD);
    d.remove_surface(NEW);
    choose(&mut d, &l);
    assert_eq!(d.kept_deadline(), u64::MAX);
    let first = Rect {
        x: 40,
        y: 40,
        w: 200,
        h: 100,
    };
    publish(&mut d, &l, 30, first);
    present(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(30, 8, 1)]);
}

/// The person's last choice wins. OLD covers NEW, and 30 is in front beside
/// them, so a click can reach both.
const SIDE: u64 = 30;
const LAUNCHER: u64 = 12;
fn three() -> (Desk, AttachedDesktop) {
    let (mut d, l) = desk();
    let side = Rect {
        x: 860,
        y: 40,
        w: 160,
        h: 100,
    };
    publish(&mut d, &l, SIDE, side);
    present(&mut d, &l);
    assert!(d.focused(SIDE) && d.visible(OLD) && !d.visible(NEW));
    (d, l)
}
fn point(d: &mut Desk, x: u32, y: u32) {
    let s = d.scene.as_mut().unwrap();
    (s.x, s.y) = (x, y);
}
/// A click, and a key after it in the same batch.
fn click_and_type(d: &mut Desk, l: &AttachedDesktop, key: u16) -> Vec<Got> {
    let events = [(BUTTON, 1, 1), (BUTTON, 1, 0), (KEY, key, 1)];
    let mut got = keys_of(d.seat_input(l, &batch(1, &events)));
    got.extend(keys_of(d.take_kept(T)));
    got
}
fn bind_launcher(d: &mut Desk) {
    let space = Hotkey {
        generation: 1,
        key: SPACE,
        mods: SUPER,
        action: BEGIN,
    };
    d.bind_key(LAUNCHER, budget::grants(Component::Launcher), &space)
        .unwrap();
}

#[test]
fn a_click_after_the_choice_takes_the_keys() {
    let (mut d, l) = three();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(27)), []);
    point(&mut d, 940, 80);
    assert_eq!(click_and_type(&mut d, &l, 8), [(SIDE, 8, 1)]);
    // The late answer to the older choice changes nothing.
    assert!(answer(&mut d, &l, NEW).is_err());
    assert!(d.focused(SIDE));
    assert!(d.take_kept(T).is_none());
    assert_eq!(feed(&mut d, &l, &[(8, 0, 0)]), [(SIDE, 8, 0)]);
    // The next choice waits for its own answer, and is answered.
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(12)), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 12, 1), (NEW, 12, 0)]);
}

const BAR: u64 = 11;
fn publish_bar(d: &mut Desk, l: &AttachedDesktop) {
    let bar = Rect {
        x: 0,
        y: l.height - 30,
        w: l.width,
        h: 30,
    };
    let mut geometry = Geometry::new((l.width, l.height), 160, 100).unwrap();
    geometry.policy = true;
    geometry.bare = true;
    geometry.role = sumi_proto::window::desktop::PANEL;
    geometry.content = bar;
    let image = Image {
        surface: BAR,
        commit: 1,
        geometry,
    };
    d.publish(l, image, "Bar", vec![0; (bar.w * bar.h) as usize])
        .unwrap();
}

#[test]
fn a_click_on_the_bar_after_the_choice_takes_the_keys() {
    let (mut d, l) = three();
    publish_bar(&mut d, &l);
    present(&mut d, &l);
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(27)), []);
    point(&mut d, 500, l.height - 10);
    // As without a switch: the window in front has the keys until the bar
    // asks for another one.
    assert_eq!(click_and_type(&mut d, &l, 8), [(SIDE, 8, 1)]);
    let rights = budget::grants(Component::Panel);
    d.manage_by(11, &l, rights, 1, &activate(OLD), Ok(()))
        .unwrap();
    assert_eq!(feed(&mut d, &l, &[(12, 1, 0)]), [(OLD, 12, 1)]);
    assert!(answer(&mut d, &l, NEW).is_err());
    assert!(d.focused(OLD));
}
fn show_launcher(d: &mut Desk, l: &AttachedDesktop) {
    let geometry = budget::initial(Component::Launcher, (l.width, l.height), (448, 304)).unwrap();
    let image = Image {
        surface: LAUNCHER,
        commit: 1,
        geometry,
    };
    d.publish(l, image, "Launcher", vec![0; 448 * 304]).unwrap();
    present(d, l);
}

#[test]
fn text_for_the_launcher_never_reaches_a_window() {
    for by_bar in [false, true] {
        let (mut d, l) = three();
        bind_launcher(&mut d);
        choose(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &tap(27)), []);
        if by_bar {
            d.request_launcher(T).unwrap();
        } else {
            let start = [(SPACE, 1, SUPER), (SPACE, 0, SUPER)];
            assert_eq!(feed(&mut d, &l, &start), []);
        }
        assert_eq!(d.kept_deadline(), u64::MAX);
        show_launcher(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(LAUNCHER, 8, 1)]);
        assert!(answer(&mut d, &l, NEW).is_err());
        assert!(d.focused(LAUNCHER));
        assert_eq!(
            feed(&mut d, &l, &[(8, 0, 0), (12, 1, 0)]),
            [(LAUNCHER, 8, 0), (LAUNCHER, 12, 1)]
        );
    }
    // Super+Enter asks the launcher for a terminal. That is a later choice.
    let (mut d, l) = three();
    bind_launcher(&mut d);
    choose(&mut d, &l);
    feed(&mut d, &l, &[(0x28, 1, SUPER), (0x28, 0, 0)]);
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert!(answer(&mut d, &l, NEW).is_err());
}

#[test]
fn a_shortcut_after_the_choice_does_not_lose_the_count_of_answers() {
    use sumi_proto::screen::mods::SHIFT;
    let ways: [&[(u16, u16)]; 4] = [
        &[(0x10, SUPER)],
        &[(0x1f, SUPER), (0x1e, SUPER)],
        // The desktop that is in front already is a choice too.
        &[(0x1e, SUPER)],
        &[(0x1f, SUPER | SHIFT)],
    ];
    for way in ways {
        let (mut d, l) = three();
        choose(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &tap(27)), []);
        for &(key, m) in way {
            assert_eq!(feed(&mut d, &l, &[(key, 1, m), (key, 0, 0)]), []);
        }
        choose(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
        assert!(answer(&mut d, &l, OLD).is_err());
        present(&mut d, &l);
        assert!(d.take_kept(T).is_none(), "{way:?}");
        assert_eq!(feed(&mut d, &l, &[(8, 0, 0)]), [], "{way:?}");
        answer(&mut d, &l, NEW).unwrap();
        present(&mut d, &l);
        assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
    }
}

#[test]
fn an_answer_from_before_a_new_epoch_is_not_for_a_later_choice() {
    for blocked in [false, true] {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        let mut epoch = 1;
        if blocked {
            epoch += 1;
            d.state(state(epoch, false)).unwrap();
        }
        epoch += 1;
        d.state(state(epoch, true)).unwrap();
        present(&mut d, &l);
        choose(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &tap(8)), []);
        answer(&mut d, &l, OLD).unwrap();
        assert!(d.take_kept(T).is_none());
        answer(&mut d, &l, NEW).unwrap();
        present(&mut d, &l);
        assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
    }
}

#[test]
fn a_refused_request_is_an_answer() {
    for status in [sumi_proto::BUSY, sumi_proto::UNAVAILABLE] {
        let (mut d, l) = desk();
        let rights = budget::grants(Component::Switcher);
        choose(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &tap(8)), []);
        assert_eq!(
            d.manage_by(SWITCHER, &l, rights, 1, &activate(NEW), Err(status)),
            Err(status)
        );
        assert!(d.focused(OLD));
        assert_eq!(d.kept_deadline(), u64::MAX);
        assert_eq!(feed(&mut d, &l, &[(27, 1, 0)]), [(OLD, 27, 1)]);
        // The next choice needs one answer, not two.
        choose(&mut d, &l);
        assert_eq!(feed(&mut d, &l, &tap(12)), []);
        answer(&mut d, &l, NEW).unwrap();
        present(&mut d, &l);
        assert_eq!(keys_of(d.take_kept(T)), [(NEW, 12, 1), (NEW, 12, 0)]);
    }
}

#[test]
fn a_window_that_maps_during_the_choice_gets_its_keys() {
    let (mut d, l) = desk();
    d.remove_surface(OLD);
    d.remove_surface(NEW);
    feed(&mut d, &l, &[(SUPER_KEY, 1, SUPER), (TAB, 1, SUPER)]);
    let first = Rect {
        x: 40,
        y: 40,
        w: 200,
        h: 100,
    };
    publish(&mut d, &l, SIDE, first);
    present(&mut d, &l);
    // The switcher's list was empty at the start, so it will not answer.
    feed(&mut d, &l, &[(TAB, 0, SUPER), (SUPER_KEY, 0, 0)]);
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(SIDE, 8, 1)]);
}

#[test]
fn only_the_switchers_activation_is_an_answer() {
    use sumi_proto::window::desktop::SWITCH;
    let (mut d, l) = three();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
    // Another client, without a click of the person.
    let rights = budget::grants(Component::Panel);
    d.manage_by(11, &l, rights, 1, &activate(OLD), Ok(()))
        .unwrap();
    assert!(d.take_kept(T).is_none());
    // Another request of the switcher.
    let request = Manage {
        operation: SWITCH,
        value: 1,
        ..activate(0)
    };
    let rights = Grants {
        operations: u16::MAX,
        ..budget::grants(Component::Switcher)
    };
    d.manage_by(SWITCHER, &l, rights, 1, &request, Ok(()))
        .unwrap();
    assert!(d.take_kept(T).is_none());
    assert_eq!(feed(&mut d, &l, &[(8, 0, 0)]), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
}

#[test]
fn choosing_the_window_in_front_keeps_order_and_releases() {
    let (mut d, l) = desk();
    // `a` is down in the window before the choice, and after it.
    assert_eq!(feed(&mut d, &l, &[(4, 1, 0)]), [(OLD, 4, 1)]);
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0), (27, 1, 0), (27, 0, 0)]), []);
    answer(&mut d, &l, OLD).unwrap();
    assert_eq!(
        feed(&mut d, &l, &[]),
        [(OLD, 8, 1), (OLD, 27, 1), (OLD, 27, 0)]
    );
    // The focus never moved, so no reset tells the window of these.
    assert_eq!(
        feed(&mut d, &l, &[(8, 0, 0), (4, 0, 0)]),
        [(OLD, 8, 0), (OLD, 4, 0)]
    );
    // Escape: there is no switch, and nothing waits.
    let (mut d, l) = desk();
    let cancel = [
        (SUPER_KEY, 1, SUPER),
        (TAB, 1, SUPER),
        (TAB, 0, SUPER),
        (0x29, 1, SUPER),
        (0x29, 0, SUPER),
        (SUPER_KEY, 0, 0),
        (8, 1, 0),
    ];
    assert_eq!(
        feed(&mut d, &l, &cancel),
        [(OLD, SUPER_KEY, 1), (OLD, SUPER_KEY, 0), (OLD, 8, 1)]
    );
    assert_eq!(d.kept_deadline(), u64::MAX);
}

#[test]
fn a_choice_without_an_answer_is_forgotten_after_two_seconds() {
    for (late, forgotten) in [(LIMIT - 1, false), (LIMIT, true)] {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        let again = [
            (TAB, 1, SUPER),
            (TAB, 0, SUPER),
            (SUPER_KEY, 0, 0),
            (8, 1, 0),
        ];
        assert_eq!(
            keys_of(d.seat_input(&l, &at(1, T + late, &again))),
            [],
            "{late}"
        );
        answer(&mut d, &l, NEW).unwrap();
        present(&mut d, &l);
        let got = keys_of(d.take_kept(T + late));
        assert_eq!(!got.is_empty(), forgotten);
        if !forgotten {
            answer(&mut d, &l, OLD).unwrap();
            present(&mut d, &l);
            assert_eq!(keys_of(d.take_kept(T + late)), [(OLD, 8, 1)]);
        }
    }
}

#[test]
fn a_key_right_after_the_focus_moved_goes_to_the_window_in_front() {
    // A click raises 30 while the keys wait for NEW.
    let (mut d, l) = three();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &[(27, 1, 0)]), []);
    point(&mut d, 940, 80);
    assert_eq!(click_and_type(&mut d, &l, 8), [(SIDE, 8, 1)]);
    // The focus moves without a click, and the key comes before the loop
    // has looked at the waiting keys.
    let (mut d, l) = three();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &[(27, 1, 0)]), []);
    assert!(d.raise(SIDE));
    assert_eq!(
        keys_of(d.seat_input(&l, &at(1, T, &[(8, 1, 0)]))),
        [(SIDE, 8, 1)]
    );
}

#[test]
fn a_window_that_closes_by_itself_leaves_its_neighbour_no_keys() {
    let (mut d, l) = three();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    d.remove_surface(SIDE);
    assert!(d.focused(OLD));
    // That was no choice of the person: the keys still wait for the answer.
    assert_eq!(feed(&mut d, &l, &tap(27)), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(
        keys_of(d.take_kept(T)),
        [(NEW, 8, 1), (NEW, 8, 0), (NEW, 27, 1), (NEW, 27, 0)]
    );
}

#[test]
fn a_shortcut_to_a_desktop_without_a_window_ends_the_wait() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    assert!(d.kept_deadline() != u64::MAX);
    d.seat_input(&l, &at(1, T, &[(0x1f, 1, SUPER), (0x1f, 0, 0)]));
    assert_eq!(d.kept_deadline(), u64::MAX);
}

#[test]
fn a_shortcut_that_picks_no_window_does_not_end_the_wait() {
    let (mut d, l) = three();
    // A window minimised with the mouse, before the choice, must not count.
    // Tab goes up last here, after Super.
    point(&mut d, 973, 27);
    d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    assert!(d.focused(OLD));
    present(&mut d, &l);
    let late_tab = [
        (SUPER_KEY, 1, SUPER),
        (TAB, 1, SUPER),
        (SUPER_KEY, 0, 0),
        (8, 1, 0),
        (TAB, 0, 0),
        (8, 0, 0),
    ];
    let got = feed(&mut d, &l, &late_tab);
    assert_eq!(got, [(OLD, SUPER_KEY, 1), (OLD, SUPER_KEY, 0)]);
    // Maximise acts on the window in front. The choice still stands.
    assert_eq!(feed(&mut d, &l, &[(0x52, 1, SUPER), (0x52, 0, 0)]), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
}

#[test]
fn the_desktop_in_front_picked_again_keeps_the_keys_for_its_window() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    assert_eq!(feed(&mut d, &l, &[(0x1e, 1, SUPER), (0x1e, 0, 0)]), []);
    assert!(d.focused(NEW));
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
}

#[test]
fn a_switcher_that_goes_owes_no_answer() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    d.remove_surface(SWITCHER);
    bind_switcher(&mut d);
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
}

#[test]
fn moving_the_window_away_from_its_menu_overrules_the_choice() {
    let (mut d, l) = three();
    choose(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(0x29, 1, SUPER), (0x29, 0, 0)]), []);
    assert!(d.menu_open());
    // "Move to the next workspace" leaves OLD in front.
    assert_eq!(feed(&mut d, &l, &tap(0x1a)), []);
    assert!(!d.menu_open() && d.focused(OLD));
    assert!(answer(&mut d, &l, NEW).is_err());
    assert!(d.focused(OLD));
}

/// The answers have no number, so this is as far as the count can go.
#[test]
fn a_very_late_answer_is_taken_for_the_next_choice() {
    let (mut d, l) = three();
    choose(&mut d, &l);
    let again = [(TAB, 1, SUPER), (TAB, 0, SUPER), (SUPER_KEY, 0, 0)];
    d.seat_input(&l, &at(1, T + LIMIT, &again));
    point(&mut d, 100, 100);
    d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    assert!(d.focused(OLD));
    assert!(answer(&mut d, &l, SIDE).is_err());
    answer(&mut d, &l, NEW).unwrap();
    assert!(d.focused(NEW));
}

/// A frame that was on its way when the person came back to NEW shows it
/// covered, although it has the focus and saw a press.
fn covered_by_a_late_frame() -> (Desk, AttachedDesktop) {
    let (mut d, l) = desk();
    let late = frame_on_its_way(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(NEW, 8, 1)]);
    ack(&mut d, late, true);
    assert!(d.focused(NEW));
    (d, l)
}
/// NEW is in front and on screen. This frame, not shown yet, covers it.
fn frame_on_its_way(d: &mut Desk, l: &AttachedDesktop) -> SeatDamage {
    d.raise(NEW);
    present(d, l);
    d.raise(OLD);
    let mut pixels = vec![0; (l.stride * l.height) as usize];
    let late = d.paint(l, &mut pixels).unwrap().unwrap();
    d.raise(NEW);
    assert!(d.focused(NEW));
    late
}
fn press_in_new(d: &mut Desk, l: &AttachedDesktop) {
    let c = d
        .scene
        .unwrap()
        .layers
        .top()
        .unwrap()
        .image
        .geometry
        .content;
    point(d, c.x + 5, c.y + 5);
    let routes = d.seat_input(l, &batch(1, &[(BUTTON, 1, 1)]));
    assert_eq!(buttons_of(&routes), [(NEW, 1)]);
}
fn buttons_of(routes: &[(u64, Routing)]) -> Vec<(u64, i32)> {
    let mut got = Vec::new();
    for (id, r) in routes {
        for a in &r.actions {
            if let Action::Input(events) = a {
                let events = events.iter().filter(|e| e.kind == BUTTON);
                got.extend(events.map(|e| (*id, e.value)));
            }
        }
    }
    got
}
/// All that any window hears.
fn heard(routes: &[(u64, Routing)]) -> usize {
    routes.iter().map(|(_, r)| r.actions.len()).sum()
}
fn resets(routes: &[(u64, Routing)]) -> Vec<u64> {
    let reset = |r: &Routing| matches!(r.actions.as_slice(), [Action::Focus(true)]);
    routes
        .iter()
        .filter(|(_, r)| reset(r))
        .map(|(id, _)| *id)
        .collect()
}

#[test]
fn a_late_frame_leaves_no_key_down_in_the_window_it_covers() {
    // The release itself, a repeat, or another key is the first to be dropped.
    for keys in [&[(8, 0, 0)][..], &[(8, 2, 0)], &[(27, 1, 0), (27, 0, 0)]] {
        let (mut d, l) = covered_by_a_late_frame();
        let routes = d.seat_input(&l, &at(1, T, keys));
        assert_eq!(resets(&routes), [NEW], "{keys:?}");
        assert_eq!(keys_of(routes), []);
        // It has no key down now, so one reset is enough.
        let routes = d.seat_input(&l, &at(1, T, &[(12, 1, 0), (8, 0, 0)]));
        assert_eq!(resets(&routes), []);
        assert_eq!(keys_of(routes), []);
        present(&mut d, &l);
        assert_eq!(
            feed(&mut d, &l, &[(8, 0, 0), (12, 0, 0), (27, 1, 0)]),
            [(NEW, 27, 1)]
        );
    }
}

#[test]
fn motion_over_the_covered_window_lifts_its_keys_too() {
    let (mut d, l) = covered_by_a_late_frame();
    let routes = d.seat_input(&l, &batch(1, &[(MOTION, 0, 1)]));
    assert_eq!(resets(&routes), [NEW]);
    present(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(8, 0, 0)]), []);
}

#[test]
fn a_late_frame_brings_no_focus_back() {
    // A click on the desk takes the focus, and that is a reset already.
    let (mut d, l) = covered_by_a_late_frame();
    point(&mut d, 1, 1);
    let click = [(BUTTON, 1, 1), (BUTTON, 1, 0)];
    let routes = d.seat_input(&l, &batch(1, &click));
    assert!(!d.focused(NEW));
    let focus: Vec<_> = routes
        .iter()
        .flat_map(|(id, r)| r.actions.iter().map(move |a| (*id, a)))
        .collect();
    assert!(
        matches!(focus.as_slice(), [(NEW, Action::Focus(false))]),
        "{focus:?}"
    );

    // A window that saw no press gets no reset.
    let (mut d, l) = desk();
    d.raise(NEW);
    let routes = d.seat_input(&l, &at(1, T, &tap(8)));
    assert_eq!(resets(&routes), []);
    assert_eq!(keys_of(routes), []);
}

#[test]
fn a_late_frame_leaves_no_button_down_in_the_window_it_covers() {
    let (mut d, l) = desk();
    let late = frame_on_its_way(&mut d, &l);
    press_in_new(&mut d, &l);
    ack(&mut d, late, true);
    let up = batch(1, &[(BUTTON, 1, 0)]);
    let routes = d.seat_input(&l, &up);
    // Only the reset: a release would be a click.
    assert_eq!(resets(&routes), [NEW]);
    assert_eq!(heard(&routes), 1);
    present(&mut d, &l);
    assert_eq!(heard(&d.seat_input(&l, &up)), 0);
    press_in_new(&mut d, &l);
    assert_eq!(buttons_of(&d.seat_input(&l, &up)), [(NEW, 0)]);
}

/// What happens to a drag from NEW to SIDE.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Late {
    Never,
    BeforeMotion,
    BeforeRelease,
    /// A key is down since before the drag. The frame comes when the button
    /// is up again, and a repeat is the first event to be dropped.
    AfterReleaseWithAKey,
}
#[test]
fn a_late_frame_over_its_source_ends_a_drag_without_a_drop() {
    use crate::drag::Note;
    use sumi_proto::window::admission::{Evidence, Purpose};
    let q = |purpose, epoch| Evidence {
        purpose,
        epoch,
        serial: 4,
    };
    for when in [
        Late::Never,
        Late::BeforeMotion,
        Late::BeforeRelease,
        Late::AfterReleaseWithAKey,
    ] {
        let (mut d, l) = three();
        let late = frame_on_its_way(&mut d, &l);
        if when == Late::AfterReleaseWithAKey {
            assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(NEW, 8, 1)]);
        }
        press_in_new(&mut d, &l);
        d.drag_start(NEW, 88, q(Purpose::Drag, 1), 8).unwrap();
        point(&mut d, 900, 80);
        d.drag_target(SIDE, q(Purpose::Hover, 88), 9).unwrap();
        let motion = batch(1, &[(MOTION, 0, 1)]);
        let up = batch(1, &[(BUTTON, 1, 0)]);
        let ended = match when {
            Late::Never => {
                d.seat_input(&l, &motion);
                d.drag_target(SIDE, q(Purpose::Hover, 88), 9).unwrap();
                assert_eq!(buttons_of(&d.seat_input(&l, &up)), [(NEW, 0)]);
                // It covers the source too late to matter, as no key is down.
                ack(&mut d, late, true);
                let routes = d.seat_input(&l, &motion);
                assert_eq!(resets(&routes), []);
                d.drag_target(SIDE, q(Purpose::Drop, 88), 10).unwrap();
                d.drag_target(SIDE, q(Purpose::Deliver, 88), 11).unwrap();
                continue;
            }
            Late::BeforeMotion => {
                ack(&mut d, late, true);
                let routes = d.seat_input(&l, &motion);
                assert!(d.drag_target(SIDE, q(Purpose::Hover, 88), 9).is_err());
                assert_eq!(heard(&d.seat_input(&l, &up)), 0);
                routes
            }
            Late::BeforeRelease => {
                ack(&mut d, late, true);
                d.seat_input(&l, &up)
            }
            Late::AfterReleaseWithAKey => {
                assert_eq!(buttons_of(&d.seat_input(&l, &up)), [(NEW, 0)]);
                ack(&mut d, late, true);
                d.seat_input(&l, &at(1, T, &[(8, 2, 0)]))
            }
        };
        assert_eq!(resets(&ended), [NEW], "{when:?}");
        assert_eq!(heard(&ended), 1, "{when:?}");
        let logged = d.drag_notes();
        if when == Late::BeforeMotion {
            assert_eq!(logged, [], "no drop");
        } else {
            assert_eq!(logged, [Note::Released(true), Note::Stopped(0)], "{when:?}");
        }
        // Not at once, and not when a frame shows the source again.
        for now in [10, T + LIMIT - 1] {
            assert!(
                d.drag_target(SIDE, q(Purpose::Drop, 88), now).is_err(),
                "{when:?}"
            );
            present(&mut d, &l);
        }
    }
}

#[test]
fn a_late_frame_frees_the_pointer_of_the_window_it_covers() {
    use sumi_proto::window::{FREE_POINTER, RELATIVE};
    let (mut d, l) = desk();
    let late = frame_on_its_way(&mut d, &l);
    d.pointer.peers.insert(NEW);
    d.constrain(NEW, RELATIVE).unwrap();
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(NEW, 8, 1)]);
    ack(&mut d, late, true);
    let move_by = |x| batch(1, &[(MOTION, 0, x)]);
    assert_eq!(resets(&d.seat_input(&l, &move_by(1))), [NEW]);
    // The client takes a reset as the end of its lock, so it is one here.
    assert_eq!(d.pointer.mode, FREE_POINTER);
    present(&mut d, &l);
    let x = d.pointer().0;
    let routes = d.seat_input(&l, &move_by(30));
    assert_eq!(d.pointer().0, x + 30);
    assert!(routes.iter().flat_map(|(_, r)| &r.actions).all(|a| {
        !matches!(a, Action::Input(events)
            if events.iter().any(|e| e.code == sumi_proto::window::RELATIVE_X))
    }));
}

#[test]
fn a_late_frame_over_a_window_leaves_a_press_with_the_bar() {
    let (mut d, l) = desk();
    publish_bar(&mut d, &l);
    let late = frame_on_its_way(&mut d, &l);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(NEW, 8, 1)]);
    point(&mut d, 500, l.height - 10);
    let routes = d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1)]));
    assert_eq!(buttons_of(&routes), [(BAR, 1)]);
    ack(&mut d, late, true);
    let routes = d.seat_input(&l, &at(1, T, &[(8, 0, 0)]));
    assert_eq!(resets(&routes), [NEW]);
    let routes = d.seat_input(&l, &batch(1, &[(BUTTON, 1, 0)]));
    assert_eq!(buttons_of(&routes), [(BAR, 0)]);
}

#[test]
fn the_window_behind_a_closed_launcher_gets_none_of_its_input() {
    let (mut d, l) = three();
    bind_launcher(&mut d);
    let open = |d: &mut Desk| {
        d.request_launcher(T).unwrap();
        show_launcher(d, &l);
    };
    // The client withdraws its surface once it is no longer the chooser.
    let close = |d: &mut Desk| {
        assert!(!d.choosing(LAUNCHER));
        d.detach_role(LAUNCHER);
        assert!(d.focused(SIDE));
        present(d, &l);
    };
    open(&mut d);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(LAUNCHER, 8, 1)]);
    d.seat_input(&l, &at(1, T, &tap(0x29)));
    close(&mut d);
    assert_eq!(feed(&mut d, &l, &[(8, 2, 0), (8, 0, 0)]), []);

    // The launcher's own clicks need no grab. One that comes after Escape,
    // before the surface is gone, takes it like that of any window.
    open(&mut d);
    let c = d
        .scene
        .unwrap()
        .layers
        .top()
        .unwrap()
        .image
        .geometry
        .content;
    point(&mut d, c.x + 5, c.y + 5);
    d.seat_input(&l, &at(1, T, &tap(0x29)));
    let routes = d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1)]));
    assert_eq!(buttons_of(&routes), [(LAUNCHER, 1)]);
    close(&mut d);
    let routes = d.seat_input(&l, &batch(1, &[(BUTTON, 1, 0)]));
    assert_eq!(buttons_of(&routes), []);

    // A window that is not in front takes no key from the one that is.
    assert_eq!(feed(&mut d, &l, &[(12, 1, 0)]), [(SIDE, 12, 1)]);
    d.detach_role(OLD);
    assert_eq!(feed(&mut d, &l, &[(12, 0, 0)]), [(SIDE, 12, 0)]);
}

/// Super+Escape, then C: the window in front is asked to close.
const CLOSE: [(u16, i32, u16); 4] = [(0x29, 1, SUPER), (0x29, 0, SUPER), (6, 1, 0), (6, 0, 0)];
fn ask_to_close(d: &mut Desk, l: &AttachedDesktop, id: u64) {
    let epoch = d.current.as_ref().unwrap().epoch;
    let routes = d.seat_input(l, &at(epoch, T, &CLOSE));
    assert_eq!(closes(&routes), [id]);
    assert_eq!(keys_of(routes), []);
}
fn closes(routes: &[(u64, Routing)]) -> Vec<u64> {
    let close = |a: &Action| matches!(a, Action::Close);
    let asked = routes.iter().filter(|(_, r)| r.actions.iter().any(close));
    asked.map(|(id, _)| *id).collect()
}
/// Nothing typed now is given to NEW, not even once it is on screen.
fn nothing_waits(d: &mut Desk, l: &AttachedDesktop) {
    assert!(d.focused(NEW) && !d.shown_to_user(NEW));
    assert_eq!(feed(d, l, &tap(27)), []);
    assert_eq!(d.kept_deadline(), u64::MAX);
    present(d, l);
    assert!(d.take_kept(T).is_none());
    assert_eq!(feed(d, l, &[(12, 1, 0)]), [(NEW, 12, 1)]);
}

#[test]
fn keys_right_after_a_close_by_keyboard_reach_the_window_behind_in_order() {
    // The row, its letter, and Detach, which takes the window at once.
    for key in [6, 0x28, 0x1b] {
        let (mut d, l) = desk();
        let up = [(0x52, 1, 0), (0x52, 0, 0)];
        assert_eq!(feed(&mut d, &l, &CLOSE[..2]), []);
        if key == 0x28 {
            assert_eq!(feed(&mut d, &l, &up), []);
        }
        assert_eq!(feed(&mut d, &l, &tap(key)), []);
        assert!(d.focused(OLD));
        let why = if key == 0x1b { Dismissed } else { Destroyed };
        d.retire_surface(OLD, why, T);
        assert!(d.focused(NEW));
        assert_eq!(feed(&mut d, &l, &[(8, 1, 0), (8, 0, 0), (27, 1, 0)]), []);
        let mut pixels = vec![0; (l.stride * l.height) as usize];
        let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
        assert_eq!(feed(&mut d, &l, &[(27, 0, 0), (12, 1, 0)]), []);
        ack(&mut d, frame, true);
        assert_eq!(
            feed(&mut d, &l, &[(12, 0, 0), (23, 1, 0)]),
            [
                (NEW, 8, 1),
                (NEW, 8, 0),
                (NEW, 27, 1),
                (NEW, 27, 0),
                (NEW, 12, 1),
                (NEW, 12, 0),
                (NEW, 23, 1)
            ],
            "{key:#x}"
        );
        assert_eq!(d.kept_deadline(), u64::MAX);
    }
}

#[test]
fn keys_for_the_closing_window_never_reach_the_next_one() {
    // While it is in front it gets them. They end the wait: the rest of
    // that text is not for the window behind.
    let (mut d, l) = desk();
    ask_to_close(&mut d, &l, OLD);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(OLD, 8, 1)]);
    d.retire_surface(OLD, Destroyed, T);
    assert_eq!(feed(&mut d, &l, &[(8, 2, 0), (8, 0, 0)]), []);
    nothing_waits(&mut d, &l);

    // Pressed before it went, and read after. A frame may have shown the
    // window behind by then.
    for shown in [false, true] {
        let (mut d, l) = desk();
        ask_to_close(&mut d, &l, OLD);
        d.retire_surface(OLD, Destroyed, T + 5);
        if shown {
            present(&mut d, &l);
        }
        let early = at(1, T + 4, &[(8, 1, 0), (8, 0, 0)]);
        assert_eq!(keys_of(d.seat_input(&l, &early)), []);
        assert_eq!(d.kept_deadline(), u64::MAX);
        present(&mut d, &l);
        assert!(d.take_kept(T + 5).is_none());
        // From the moment it is gone on they are for the next one.
        let (mut d, l) = desk();
        ask_to_close(&mut d, &l, OLD);
        d.retire_surface(OLD, Destroyed, T + 5);
        let after = at(1, T + 5, &[(8, 1, 0)]);
        assert_eq!(keys_of(d.seat_input(&l, &after)), []);
        present(&mut d, &l);
        assert_eq!(keys_of(d.take_kept(T + 5)), [(NEW, 8, 1)]);
    }

    // A key that is down in it over the whole close. Its repeats and its
    // release are no text, so they do not end the wait.
    let (mut d, l) = desk();
    assert_eq!(feed(&mut d, &l, &[(4, 1, 0)]), [(OLD, 4, 1)]);
    ask_to_close(&mut d, &l, OLD);
    d.retire_surface(OLD, Destroyed, T + 1);
    assert_eq!(feed(&mut d, &l, &[(4, 2, 0), (4, 0, 0)]), []);
    let next = at(1, T + 1, &[(8, 1, 0)]);
    assert_eq!(keys_of(d.seat_input(&l, &next)), []);
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T + 1)), [(NEW, 8, 1)]);
}

#[test]
fn a_window_that_goes_by_itself_leaves_no_keys_for_the_next_one() {
    let (mut d, l) = desk();
    d.retire_surface(OLD, Destroyed, T);
    nothing_waits(&mut d, &l);

    // The close went to another window than the one that goes.
    let (mut d, l) = desk();
    ask_to_close(&mut d, &l, OLD);
    let over = Rect {
        x: 40,
        y: 40,
        w: 820,
        h: 620,
    };
    publish(&mut d, &l, SIDE, over);
    present(&mut d, &l);
    d.retire_surface(SIDE, Destroyed, T);
    assert!(d.focused(OLD));
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), []);
    assert_eq!(d.kept_deadline(), u64::MAX);

    // It asked "Save?" in a window of its own, and then went by itself.
    for turn in [false, true] {
        let (mut d, l) = desk();
        ask_to_close(&mut d, &l, OLD);
        publish(&mut d, &l, SIDE, over);
        if turn {
            present(&mut d, &l);
            assert!(d.take_kept(T).is_none());
        }
        d.retire_surface(SIDE, Destroyed, T);
        assert!(d.focused(OLD));
        d.retire_surface(OLD, Destroyed, T);
        nothing_waits(&mut d, &l);
    }

    // Another window had the focus for a while.
    let (mut d, l) = desk();
    ask_to_close(&mut d, &l, OLD);
    publish(&mut d, &l, SIDE, over);
    assert!(d.take_kept(T).is_none());
    d.raise(NEW);
    d.raise(OLD);
    d.retire_surface(OLD, Destroyed, T);
    nothing_waits(&mut d, &l);

    // The next window goes too. Nobody chose the one behind it.
    let (mut d, l) = desk();
    publish(&mut d, &l, SIDE, over);
    present(&mut d, &l);
    ask_to_close(&mut d, &l, SIDE);
    d.retire_surface(SIDE, Destroyed, T);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    d.retire_surface(OLD, Destroyed, T);
    nothing_waits(&mut d, &l);
}

#[test]
fn a_new_epoch_ends_a_close_and_its_keys() {
    for gone_before in [false, true] {
        for blocked in [false, true] {
            let (mut d, l) = desk();
            ask_to_close(&mut d, &l, OLD);
            if gone_before {
                d.retire_surface(OLD, Destroyed, T);
                assert_eq!(feed(&mut d, &l, &tap(8)), []);
                assert_eq!(d.kept_deadline(), T + LIMIT);
            }
            let mut epoch = 1;
            if blocked {
                epoch += 1;
                d.state(state(epoch, false)).unwrap();
                assert!(d.seat_input(&l, &at(epoch, T, &tap(30))).is_empty());
            }
            epoch += 1;
            d.state(state(epoch, true)).unwrap();
            if !gone_before {
                d.retire_surface(OLD, Destroyed, T);
            }
            assert!(d.seat_input(&l, &at(1, T, &tap(31))).is_empty());
            nothing_waits(&mut d, &l);
        }
    }
}

#[test]
fn a_close_counts_for_two_seconds_until_the_next_press() {
    // One limit for the close and the wait: two seconds from the close key.
    for (late, kept) in [(0, true), (LIMIT - 1, true), (LIMIT, false)] {
        // A turn of the server's loop in between changes nothing.
        for turn in [false, true] {
            let (mut d, l) = desk();
            ask_to_close(&mut d, &l, OLD);
            if turn {
                assert!(d.take_kept(T + late).is_none());
            }
            d.retire_surface(OLD, Destroyed, T + late);
            let until = if kept { T + LIMIT } else { u64::MAX };
            assert_eq!(d.kept_deadline(), until, "{late}");
        }
    }
    // Another window that goes in between has nothing to do with it.
    let (mut d, l) = three();
    d.raise(OLD);
    present(&mut d, &l);
    ask_to_close(&mut d, &l, OLD);
    d.retire_surface(SIDE, Destroyed, T);
    assert!(d.focused(OLD));
    d.retire_surface(OLD, Destroyed, T);
    assert_eq!(d.kept_deadline(), T + LIMIT);
    // Then nothing is given out, although the window is on screen.
    let (mut d, l) = desk();
    ask_to_close(&mut d, &l, OLD);
    d.retire_surface(OLD, Destroyed, T);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    present(&mut d, &l);
    assert!(d.take_kept(T + LIMIT).is_none());
    assert_eq!(d.kept_deadline(), u64::MAX);

    // The person goes on in the window, or does something else.
    let ways: [&[(u16, u16, i32, u16)]; 5] = [
        &[(KEY, 8, 1, 0), (KEY, 8, 0, 0)],
        &[(BUTTON, 1, 1, 0), (BUTTON, 1, 0, 0)],
        // The window menu again, and out of it.
        &[
            (KEY, 0x29, 1, SUPER),
            (KEY, 0x29, 0, SUPER),
            (KEY, 0x29, 1, 0),
            (KEY, 0x29, 0, 0),
        ],
        // To another desktop and back.
        &[
            (KEY, 0x1f, 1, SUPER),
            (KEY, 0x1f, 0, 0),
            (KEY, 0x1e, 1, SUPER),
            (KEY, 0x1e, 0, 0),
        ],
        &[(KEY, 0x52, 1, SUPER), (KEY, 0x52, 0, 0)],
    ];
    for way in ways {
        let (mut d, l) = desk();
        ask_to_close(&mut d, &l, OLD);
        let c = d.scene.unwrap().layers.top().unwrap().image;
        let c = c.geometry.content;
        point(&mut d, c.x + 5, c.y + 5);
        let events: Vec<_> = way.iter().map(|&(k, c, v, _)| (k, c, v)).collect();
        let mut b = batch(1, &events);
        for (e, w) in b.input.events.iter_mut().zip(way) {
            e.mods = w.3;
        }
        d.seat_input(&l, &b);
        assert!(d.focused(OLD), "{way:?}");
        d.retire_surface(OLD, Destroyed, T);
        nothing_waits(&mut d, &l);
    }
    // The bar starts the launcher, which the person then leaves.
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    ask_to_close(&mut d, &l, OLD);
    d.request_launcher(T).unwrap();
    d.expire_chooser(u64::MAX);
    d.retire_surface(OLD, Destroyed, T);
    nothing_waits(&mut d, &l);
}

#[test]
fn a_close_that_the_window_never_heard_of_does_not_count() {
    // SIDE has the focus, but no frame has shown it, so Close is dropped.
    let (mut d, l) = desk();
    d.raise(NEW);
    let small = Rect {
        x: 860,
        y: 40,
        w: 160,
        h: 100,
    };
    publish(&mut d, &l, SIDE, small);
    assert!(d.focused(SIDE) && !d.shown_to_user(SIDE));
    assert_eq!(closes(&d.seat_input(&l, &at(1, T, &CLOSE))), []);
    d.retire_surface(SIDE, Destroyed, T);
    nothing_waits(&mut d, &l);
}

#[test]
fn the_keys_after_a_close_have_the_limits_of_a_switch() {
    // At most 64.
    for extra in [false, true] {
        let (mut d, l) = desk();
        ask_to_close(&mut d, &l, OLD);
        d.retire_surface(OLD, Destroyed, T);
        let mut want = Vec::new();
        for i in 0..64 {
            assert_eq!(feed(&mut d, &l, &tap(4 + i % 26)), []);
            want.extend([(NEW, 4 + i % 26, 1), (NEW, 4 + i % 26, 0)]);
        }
        if extra {
            assert_eq!(feed(&mut d, &l, &tap(40)), []);
            want.clear();
        }
        present(&mut d, &l);
        assert_eq!(keys_of(d.take_kept(T)), want);
    }
    // A click, the launcher and another choice drop them.
    let dropped = |act: &dyn Fn(&mut Desk, &AttachedDesktop)| {
        let (mut d, l) = desk();
        bind_launcher(&mut d);
        ask_to_close(&mut d, &l, OLD);
        d.retire_surface(OLD, Destroyed, T);
        assert_eq!(feed(&mut d, &l, &tap(8)), []);
        assert_eq!(d.kept_deadline(), T + LIMIT);
        act(&mut d, &l);
        d.take_kept(T).is_none() && d.kept_deadline() == u64::MAX
    };
    assert!(dropped(&|d, l| {
        d.seat_input(l, &batch(1, &[(BUTTON, 1, 1)]));
    }));
    assert!(dropped(&|d, _| d.request_launcher(T).unwrap()));
    assert!(dropped(&|d, l| {
        d.seat_input(l, &at(1, T, &[(0x1f, 1, SUPER)]));
    }));
    assert!(!dropped(&|_, _| ()));
}

#[test]
fn a_close_in_front_of_a_window_in_view_changes_nothing() {
    // OLD is partly in view behind SIDE, so it takes keys at once.
    let (mut d, l) = three();
    ask_to_close(&mut d, &l, SIDE);
    d.retire_surface(SIDE, Destroyed, T);
    assert!(d.focused(OLD));
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert_eq!(feed(&mut d, &l, &[(8, 1, 0)]), [(OLD, 8, 1)]);
}

#[test]
fn a_close_with_the_pointer_keeps_nothing() {
    // The button in the title bar, and the row of a menu that Super+Escape
    // opened: the last act was a click.
    for menu in [false, true] {
        let (mut d, l) = desk();
        let (x, y) = if menu {
            // Escape is still down, and comes up after the click.
            assert_eq!(feed(&mut d, &l, &CLOSE[..1]), []);
            let b = d.scene.unwrap().menu.unwrap().bounds;
            // The last row.
            (b.x + 5, b.y + b.h - 12)
        } else {
            let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
            let outer = g.outer();
            let close = (outer.x..outer.x + outer.w)
                .find(|&x| g.pick(x, outer.y + 14, false) == crate::state::Hit::Close);
            (close.unwrap() + 2, outer.y + 14)
        };
        point(&mut d, x, y);
        let click = batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]);
        assert_eq!(closes(&d.seat_input(&l, &click)), [OLD], "{menu}");
        assert_eq!(feed(&mut d, &l, &[(0x29, 0, 0)]), []);
        d.retire_surface(OLD, Destroyed, T);
        nothing_waits(&mut d, &l);
    }
    // The bar asks for it.
    let (mut d, l) = desk();
    let rights = Grants {
        operations: u16::MAX,
        ..Default::default()
    };
    let close = Manage {
        operation: sumi_proto::window::desktop::CLOSE,
        ..activate(OLD)
    };
    d.manage(&l, rights, 1, &close).unwrap();
    d.retire_surface(OLD, Destroyed, T);
    nothing_waits(&mut d, &l);
}

#[test]
fn a_close_leaves_the_keys_of_an_open_choice_alone() {
    // The switcher has not answered yet when the window in front goes.
    let (mut d, l) = three();
    choose(&mut d, &l);
    ask_to_close(&mut d, &l, SIDE);
    assert_eq!(feed(&mut d, &l, &[]), []);
    d.retire_surface(SIDE, Destroyed, T);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);

    // A choice after the close: its answer names the window.
    let (mut d, l) = desk();
    ask_to_close(&mut d, &l, OLD);
    choose(&mut d, &l);
    d.retire_surface(OLD, Destroyed, T);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    present(&mut d, &l);
    assert!(d.take_kept(T).is_none());
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
}

#[test]
fn a_close_without_a_window_behind_keeps_nothing() {
    let (mut d, l) = desk();
    d.remove_surface(NEW);
    ask_to_close(&mut d, &l, OLD);
    d.retire_surface(OLD, Destroyed, T);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    assert_eq!(d.kept_deadline(), u64::MAX);
}

#[test]
fn escape_in_a_popup_is_a_close_by_keyboard_too() {
    let (mut d, l) = desk();
    d.remove_surface(OLD);
    let mut geometry = d.scene.unwrap().layers.top().unwrap().image.geometry;
    // As large as its window, frame included.
    geometry.content = geometry.outer();
    geometry.bare = true;
    geometry.relative = Some(crate::family::Relative {
        parent: NEW,
        role: sumi_proto::window::POPUP,
        modal: false,
    });
    let image = Image {
        surface: SIDE,
        commit: 1,
        geometry,
    };
    let size = geometry.content.w * geometry.content.h;
    d.publish(&l, image, "Menu", vec![0; size as usize])
        .unwrap();
    present(&mut d, &l);
    assert!(d.focused(SIDE) && !d.visible(NEW));
    let routes = d.seat_input(&l, &at(1, T, &tap(0x29)));
    let [(SIDE, route)] = routes.as_slice() else {
        panic!("{routes:?}");
    };
    assert!(matches!(route.actions.as_slice(), [Action::Dismiss]));
    d.retire_surface(SIDE, Dismissed, T);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), [(NEW, 8, 1), (NEW, 8, 0)]);
}

#[test]
fn a_crash_right_after_the_close_key_is_no_close() {
    // How the connection ended does not matter once Destroy has come.
    assert_eq!(Gone::of(true, false), Destroyed);
    assert_eq!(Gone::of(true, true), Destroyed);
    assert_eq!(Gone::of(false, true), Dismissed);
    // Without it: a crash, or a program that only exits.
    assert_eq!(Gone::of(false, false), Lost);
    for (why, waits) in [(Destroyed, true), (Dismissed, true), (Lost, false)] {
        for close in [false, true] {
            let (mut d, l) = desk();
            if close {
                ask_to_close(&mut d, &l, OLD);
            }
            d.retire_surface(OLD, why, T + 100_000_000);
            let until = if close && waits { T + LIMIT } else { u64::MAX };
            assert_eq!(d.kept_deadline(), until, "{why:?} {close}");
            if until == u64::MAX {
                nothing_waits(&mut d, &l);
            }
        }
    }
}

#[test]
fn a_dialog_and_its_window_each_go_for_their_own_reason() {
    let over = Rect {
        x: 40,
        y: 40,
        w: 820,
        h: 620,
    };
    // The person closes a dialog. Its program gives it back and then crashes.
    let (mut d, l) = desk();
    publish(&mut d, &l, SIDE, over);
    present(&mut d, &l);
    ask_to_close(&mut d, &l, SIDE);
    d.retire_surface(SIDE, Destroyed, T);
    assert_eq!(feed(&mut d, &l, &tap(8)), []);
    d.retire_surface(OLD, Lost, T);
    nothing_waits(&mut d, &l);
    // It crashes with the dialog open.
    let (mut d, l) = desk();
    publish(&mut d, &l, SIDE, over);
    present(&mut d, &l);
    ask_to_close(&mut d, &l, SIDE);
    d.retire_surface(SIDE, Lost, T);
    assert!(d.focused(OLD) && !d.shown_to_user(OLD));
    assert_eq!(d.kept_deadline(), u64::MAX);
    d.retire_surface(OLD, Lost, T);
    nothing_waits(&mut d, &l);
}

/// The hub and the client are built for Sumi only, so their text is held here.
#[test]
fn the_hub_tells_why_a_surface_goes() {
    use super::listing::{holds, part};
    let hub = include_str!("../program/hub.rs");
    holds(
        &part(hub, "fn retire(", "\n    fn "),
        &[
            // The time comes first: who reads the line may type at once.
            "if let Some(client) = s.client.take() {",
            "let at = sumi_rt::clock_get();",
            "if let Some(aux) = client.child.as_ref() { self.erase.push((aux.id, aux.gone(), at)); }",
            "self.erase.push((s.binding.launch, client.gone(), at));",
            "debug_format(",
        ],
    );
    holds(
        &part(hub, "fn apply(", "\n    pub fn "),
        &["f(child).is_err() { let at = sumi_rt::clock_get(); \
           self.erase.push((child.id, child.gone(), at)); c.child = None;"],
    );
    holds(
        &part(hub, "pub fn step(", "\n    fn "),
        &["for (id, why, at) in self.erase.drain(..) { desk.retire_surface(id, why, at); }"],
    );
    let client = include_str!("../client.rs");
    holds(
        &part(client, "Destroy::OP => {", "\n            }"),
        &["self.closing = true;"],
    );
    holds(
        &part(client, "Action::Dismiss => {", "\n                }"),
        &["s.dismissed = true;", "return Err(Error::PeerClosed);"],
    );
    holds(
        &part(client, "pub fn gone(", "\n    }"),
        &[".map_or(Gone::Lost, |s| Gone::of(s.closing, s.dismissed))"],
    );
}

#[test]
fn a_window_closed_before_it_is_seen_gets_no_waiting_keys() {
    // Two closes in a row, or a switch and a close. No frame has shown NEW, so
    // it does not hear of its own, but the person wants no more of it.
    for key in [6, 0x1b] {
        for (close, switch) in [(true, false), (false, true), (true, true)] {
            let (mut d, l) = desk();
            if close {
                ask_to_close(&mut d, &l, OLD);
                d.retire_surface(OLD, Destroyed, T);
            }
            if switch {
                choose(&mut d, &l);
            }
            // With both, the switcher has not answered when the menu opens.
            if switch && !close {
                answer(&mut d, &l, NEW).unwrap();
            }
            assert_eq!(feed(&mut d, &l, &tap(8)), []);
            assert_eq!(d.kept_deadline(), T + LIMIT);
            assert_eq!(feed(&mut d, &l, &CLOSE[..2]), []);
            // Only the choice ends the wait, not the menu.
            assert_eq!(d.kept_deadline(), T + LIMIT);
            let routes = d.seat_input(&l, &at(1, T, &tap(key)));
            assert!(routes.iter().all(|(_, r)| r.actions.is_empty()));
            if switch && close {
                answer(&mut d, &l, NEW).unwrap();
            }
            nothing_waits(&mut d, &l);
        }
    }
}

#[test]
fn keys_from_the_moment_the_window_goes_wait() {
    // The hub takes the client out at GOES, and says so in the log. It tells
    // the desk at TOLD, after the turns of the other clients. Whoever saw the line
    // types in between.
    const GOES: u64 = T + 5;
    const TOLD: u64 = T + 9;
    for why in [Destroyed, Dismissed] {
        let (mut d, l) = desk();
        ask_to_close(&mut d, &l, OLD);
        d.retire_surface(OLD, why, GOES);
        for (t, key) in [(GOES, 8), (GOES + 2, 27), (TOLD, 12)] {
            assert_eq!(keys_of(d.seat_input(&l, &at(1, t, &tap(key)))), []);
        }
        assert!(d.take_kept(TOLD).is_none());
        present(&mut d, &l);
        let got = keys_of(d.take_kept(TOLD));
        let want = [8, 27, 12].map(|key| [(NEW, key, 1), (NEW, key, 0)]);
        assert_eq!(got, want.concat());

        // Before it, they were for the window that is gone.
        let (mut d, l) = desk();
        ask_to_close(&mut d, &l, OLD);
        d.retire_surface(OLD, why, GOES);
        assert_eq!(keys_of(d.seat_input(&l, &at(1, GOES - 1, &tap(8)))), []);
        nothing_waits(&mut d, &l);
    }
    // It went in time, so the close counts, also if the desk is told late. The
    // wait still ends two seconds after the close key.
    let (mut d, l) = desk();
    ask_to_close(&mut d, &l, OLD);
    d.retire_surface(OLD, Destroyed, T + LIMIT - 1);
    assert_eq!(d.kept_deadline(), T + LIMIT);
    present(&mut d, &l);
    assert!(d.take_kept(T + LIMIT + 1).is_none());
    assert_eq!(d.kept_deadline(), u64::MAX);
}
