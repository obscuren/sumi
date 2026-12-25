use super::{interaction::map_with_policy, *};
use crate::{
    budget,
    observe::{Asker, Owner, Standing},
    state::{Geometry, Image},
};
use sumi_proto::{
    ACCESS_DENIED, NOT_FOUND, Stamp, UNAVAILABLE,
    input::KEY,
    screen::mods,
    window::{
        CreateChild, DIALOG, FULLSCREEN, MAX_TITLE_BYTES, POPUP,
        admission::{Binding, Component},
        listing::{self, Row},
    },
};
const PERSON: u32 = 3;
const OTHER: u32 = 4;

fn own(d: &mut Desk, id: u64, uid: u32) {
    d.owners.insert(
        id,
        Owner {
            app: id + 100,
            pid: id + 200,
            uid,
        },
    );
}
fn add(d: &mut Desk, l: &AttachedDesktop, geometry: Geometry, id: u64, title: &str) {
    let c = geometry.content;
    d.publish(
        l,
        Image {
            surface: id,
            commit: 1,
            geometry,
        },
        title,
        vec![0; (c.w * c.h) as usize],
    )
    .unwrap();
    settle(d);
}
fn window(d: &mut Desk, l: &AttachedDesktop, id: u64) {
    let mut g = Geometry::new((l.width, l.height), 480, 300).unwrap();
    g.policy = true;
    add(d, l, g, id, &format!("Window {id}"));
    own(d, id, PERSON);
}
/// Windows 9 to 12 of one person, opened in this order.
fn desk() -> (Desk, AttachedDesktop) {
    let (mut d, l) = map_with_policy(true);
    own(&mut d, 9, PERSON);
    for id in 10..=12 {
        window(&mut d, &l, id);
    }
    (d, l)
}
fn chord(d: &mut Desk, l: &AttachedDesktop, key: u16, shift: bool) {
    let mut b = batch(1, &[(KEY, key, 1), (KEY, key, 0)]);
    b.input.events[0].mods = mods::SUPER | if shift { mods::SHIFT } else { 0 };
    d.input(l, &b);
}
const DESKTOP_1: u16 = 0x1e;
const DESKTOP_2: u16 = 0x1f;
const MINIMISE: u16 = 0x10;

fn ids(d: &Desk, but: u64) -> Vec<u64> {
    d.listing(PERSON, but).iter().map(|r| r.launch).collect()
}
/// Id, minimised, here.
fn places(d: &Desk) -> Vec<(u64, bool, bool)> {
    d.listing(PERSON, 0)
        .iter()
        .map(|r| (r.launch, r.minimized, r.here))
        .collect()
}

#[test]
fn the_front_window_comes_first() {
    let (mut d, l) = desk();
    assert_eq!(ids(&d, 0), [12, 11, 10, 9]);
    assert!(d.raise(10));
    assert_eq!(ids(&d, 0), [10, 12, 11, 9]);
    assert_eq!(
        d.listing(PERSON, 0)[0],
        Row {
            launch: 10,
            title: "Window 10".into(),
            minimized: false,
            here: true,
        }
    );
    // Without the asker, the window that was in front before it.
    assert_eq!(ids(&d, 10), [12, 11, 9]);

    // Minimised, then sent to desktop 2, then on desktop 2 and minimised.
    chord(&mut d, &l, MINIMISE, false);
    assert!(d.focused(12));
    chord(&mut d, &l, DESKTOP_2, true);
    assert!(d.focused(11));
    assert_eq!(
        places(&d),
        [
            (11, false, true),
            (9, false, true),
            (12, false, false),
            (10, true, true),
        ]
    );
    chord(&mut d, &l, DESKTOP_2, false);
    assert_eq!(
        places(&d),
        [
            (12, false, true),
            (11, false, false),
            (9, false, false),
            (10, true, false),
        ]
    );
    chord(&mut d, &l, MINIMISE, false);
    assert_eq!(d.front(), None);
    assert_eq!(
        places(&d),
        [
            (11, false, false),
            (9, false, false),
            // The last one chosen first; to minimise a window is no choice.
            (10, true, false),
            (12, true, true),
        ]
    );
    chord(&mut d, &l, DESKTOP_1, false);
    assert!(places(&d).contains(&(12, true, false)));
}

#[test]
fn what_a_full_screen_covers_is_still_here() {
    let (mut d, l) = desk();
    d.request_fullscreen(&l, 12, true).unwrap();
    let front = d.scene.unwrap().layers.top().unwrap().image;
    assert_eq!((front.surface, front.geometry.mode), (12, FULLSCREEN));
    assert!(!d.visible(9));
    assert_eq!(places(&d), [12, 11, 10, 9].map(|id| (id, false, true)));
}

#[test]
fn the_askers_own_window_is_left_out() {
    let (mut d, l) = desk();
    assert_eq!(ids(&d, 12), [11, 10, 9]);
    assert_eq!(ids(&d, 10), [12, 11, 9]);
    // In every place it can be in.
    chord(&mut d, &l, MINIMISE, false);
    assert_eq!(ids(&d, 12), [11, 10, 9]);
    chord(&mut d, &l, DESKTOP_2, true);
    assert_eq!(ids(&d, 11), [10, 9, 12]);
    // A second window of the same process is not the one that asks.
    d.owners.get_mut(&9).unwrap().pid = 212;
    assert!(ids(&d, 12).contains(&9));
    // It may have no window yet.
    assert_eq!(ids(&d, 99).len(), 4);
}

#[test]
fn another_users_windows_are_left_out() {
    let (mut d, l) = desk();
    own(&mut d, 12, OTHER);
    own(&mut d, 10, 0);
    assert_eq!(ids(&d, 0), [11, 9]);
    assert_eq!(d.listing(OTHER, 0).len(), 1);
    // No user id sees more than its own.
    assert_eq!(d.listing(0, 0).len(), 1);
    assert!(d.listing(77, 0).is_empty());
    // Out of sight too.
    chord(&mut d, &l, MINIMISE, false);
    chord(&mut d, &l, DESKTOP_2, false);
    assert_eq!(ids(&d, 0), [11, 9]);
    // One without a known owner is nobody's.
    d.owners.remove(&11);
    assert_eq!(ids(&d, 0), [9]);
}

#[test]
fn only_programs_windows_are_listed() {
    let (mut d, l) = desk();
    let out = (l.width, l.height);
    // The panel, the tray, the launcher and its like, even of the same person.
    for (id, c, h) in [
        (20, Component::Panel, 30),
        (21, Component::Tray, 30),
        (22, Component::Launcher, 100),
    ] {
        add(
            &mut d,
            &l,
            budget::initial(c, out, (160, h)).unwrap(),
            id,
            "shell",
        );
        own(&mut d, id, PERSON);
    }
    assert!(d.focused(22));
    assert_eq!(ids(&d, 0), [12, 11, 10, 9]);
    d.remove_surface(22);
    // An extension's place on the desktop.
    let mut g = Geometry::new(out, 160, 100).unwrap();
    g.policy = true;
    g.role = sumi_proto::window::desktop::OVERLAY;
    g.bare = true;
    add(&mut d, &l, g, 23, "overlay");
    own(&mut d, 23, PERSON);
    // A dialog and a menu of a window.
    for (parent, role) in [(12, DIALOG), (11, POPUP)] {
        d.raise(parent);
        let at = d
            .scene
            .unwrap()
            .layers
            .iter()
            .find(|w| w.image.surface == parent)
            .unwrap()
            .image;
        let q = CreateChild {
            parent,
            role,
            modal: false,
            x: 4,
            y: 4,
            width: 240,
            height: 160,
            title: "child".into(),
        };
        let (id, g) = crate::family::attach(parent, at.geometry, 1, &q, out).unwrap();
        add(&mut d, &l, g, id, "child");
        own(&mut d, id, PERSON);
        assert!(d.focused(id));
    }
    assert_eq!(ids(&d, 0), [11, 12, 10, 9]);
    assert!(
        d.listing(PERSON, 0)
            .iter()
            .all(|r| r.title.starts_with("Window"))
    );
}

#[test]
fn a_suspended_desk_lists_nothing() {
    let (mut d, _) = desk();
    let good = lease();
    assert_eq!(ask(&d, Some(good)).unwrap().len(), 3);
    // The windows are still there, but the person sees something else.
    d.state(state(2, false)).unwrap();
    assert!(d.scene.is_some());
    assert!(d.listing(PERSON, 0).is_empty());
    assert_eq!(ask(&d, Some(good)), Err(UNAVAILABLE));
    d.state(state(3, true)).unwrap();
    assert_eq!(ask(&d, Some(good)).unwrap().len(), 3);
    // Before the seat has said anything.
    d.current = None;
    assert!(d.listing(PERSON, 0).is_empty());
    assert_eq!(ask(&d, Some(good)), Err(UNAVAILABLE));
    assert_eq!(ask(&Desk::default(), Some(good)), Err(UNAVAILABLE));
}

const BROKER: Stamp = Stamp {
    pid: 40,
    app: 41,
    uid: PERSON,
    gid: 0,
    ngroups: 0,
    groups: [0; sumi_abi::MAX_GROUPS],
};
const FRONT: Standing = Standing {
    focused: true,
    mapped: true,
    lost: false,
};
/// The lease of window 12, the front one.
fn lease() -> Asker {
    Asker {
        binding: Binding {
            generation: 1,
            launch: 12,
            pid: 212,
            app: 112,
            uid: PERSON,
        },
        live: true,
        window: Some(FRONT),
        scoped: true,
        component: false,
        direct: false,
    }
}
fn ask(d: &Desk, lease: Option<Asker>) -> Result<Vec<Row>, Status> {
    d.answer_list(Some(&BROKER), &BROKER, lease)
}

#[test]
fn a_component_or_direct_lease_is_refused() {
    let (d, _) = desk();
    let good = lease();
    let rows = ask(&d, Some(good)).unwrap();
    assert_eq!(rows, d.listing(PERSON, 12));
    for bad in [
        Asker {
            component: true,
            ..good
        },
        Asker {
            direct: true,
            ..good
        },
        // Reserved, but not bound to a process or not opened to it yet.
        Asker {
            binding: Binding {
                pid: 0,
                ..good.binding
            },
            ..good
        },
        Asker {
            scoped: false,
            ..good
        },
    ] {
        assert_eq!(ask(&d, Some(bad)), Err(ACCESS_DENIED));
    }
    for gone in [
        None,
        Some(Asker {
            live: false,
            ..good
        }),
    ] {
        assert_eq!(ask(&d, gone), Err(NOT_FOUND));
    }
    // Another person's lease gets that person's windows, here none.
    let binding = Binding {
        uid: OTHER,
        ..good.binding
    };
    assert_eq!(ask(&d, Some(Asker { binding, ..good })), Ok(vec![]));
}

#[test]
fn a_stranger_on_the_admission_path_is_refused() {
    let (d, _) = desk();
    let good = Some(lease());
    // Every part of the stamp counts, not the user alone.
    for from in [
        Stamp { pid: 50, ..BROKER },
        Stamp { app: 50, ..BROKER },
        Stamp { uid: 0, ..BROKER },
        Stamp { gid: 5, ..BROKER },
        Stamp {
            ngroups: 1,
            ..BROKER
        },
        // The program whose lease it is.
        Stamp {
            pid: 212,
            app: 112,
            ..BROKER
        },
    ] {
        assert_eq!(
            d.answer_list(Some(&BROKER), &from, good),
            Err(ACCESS_DENIED)
        );
        // Nor does it learn whether there is such a lease.
        assert_eq!(
            d.answer_list(Some(&BROKER), &from, None),
            Err(ACCESS_DENIED)
        );
    }
    // Not opened through the broker's node.
    assert_eq!(d.answer_list(None, &BROKER, good), Err(ACCESS_DENIED));
}

#[test]
fn an_asker_behind_another_window_is_told_not_now() {
    let (d, _) = desk();
    let good = lease();
    for launch in [9, 10, 11] {
        let binding = Binding {
            launch,
            ..good.binding
        };
        // Even if its client still believes that it is in front.
        assert_eq!(ask(&d, Some(Asker { binding, ..good })), Err(UNAVAILABLE));
    }
    // In front for the desk, but not for the client yet, not on the screen
    // yet, or with input that it has lost.
    for standing in [
        Standing {
            focused: false,
            ..FRONT
        },
        Standing {
            mapped: false,
            ..FRONT
        },
        Standing {
            lost: true,
            ..FRONT
        },
    ] {
        let window = Some(standing);
        assert_eq!(ask(&d, Some(Asker { window, ..good })), Err(UNAVAILABLE));
    }
    // It has made no window.
    let none = Asker {
        window: None,
        ..good
    };
    assert_eq!(ask(&d, Some(none)), Err(UNAVAILABLE));
}

#[test]
fn an_asker_that_loses_the_front_gets_no_second_list() {
    let good = Some(lease());
    let (mut d, l) = desk();
    assert_eq!(ask(&d, good).unwrap().len(), 3);
    assert!(d.raise(11));
    assert_eq!(ask(&d, good), Err(UNAVAILABLE));
    assert!(d.raise(12));
    assert_eq!(ask(&d, good).unwrap()[0].launch, 11);
    // Nothing else is in front either.
    chord(&mut d, &l, DESKTOP_2, false);
    assert_eq!(d.front(), None);
    assert_eq!(ask(&d, good), Err(UNAVAILABLE));
    chord(&mut d, &l, DESKTOP_1, false);
    assert!(ask(&d, good).is_ok());
    d.scene.as_mut().unwrap().focused = false;
    assert_eq!(ask(&d, good), Err(UNAVAILABLE));
    assert!(d.raise(12));
    chord(&mut d, &l, MINIMISE, false);
    assert_eq!(ask(&d, good), Err(UNAVAILABLE));

    // The launcher over it.
    let (mut d, l) = desk();
    let out = (l.width, l.height);
    let g = budget::initial(Component::Launcher, out, (160, 100)).unwrap();
    add(&mut d, &l, g, 22, "shell");
    assert_eq!(ask(&d, good), Err(UNAVAILABLE));
    d.remove_surface(22);
    assert!(d.raise(12));
    assert!(ask(&d, good).is_ok());
}

#[test]
fn each_refusal_reaches_the_broker_with_its_status() {
    let (mut d, _) = desk();
    let good = lease();
    let over_the_wire = |r: Result<Vec<Row>, Status>| {
        let mut h = sumi_proto::Header::new(listing::LIST);
        h.txid = 7;
        let mut b = Vec::new();
        match r {
            Ok(rows) => listing::encode(&h, &rows, &mut b).unwrap(),
            // As `Reply::status` does.
            Err(e) => {
                b.resize(sumi_proto::HEADER_LEN, 0);
                h.reply(e).encode(&mut b).unwrap();
            }
        }
        listing::decode(&b)
    };
    let direct = Some(Asker {
        direct: true,
        ..good
    });
    assert_eq!(over_the_wire(ask(&d, Some(good))).unwrap().len(), 3);
    assert_eq!(over_the_wire(ask(&d, direct)), Err(ACCESS_DENIED));
    assert_eq!(over_the_wire(ask(&d, None)), Err(NOT_FOUND));
    d.raise(11);
    assert_eq!(over_the_wire(ask(&d, Some(good))), Err(UNAVAILABLE));
    d.raise(12);
    d.state(state(2, false)).unwrap();
    assert_eq!(over_the_wire(ask(&d, Some(good))), Err(UNAVAILABLE));
    // Who may never ask is not told what the screen shows.
    assert_eq!(over_the_wire(ask(&d, direct)), Err(ACCESS_DENIED));
    let stranger = Stamp { pid: 50, ..BROKER };
    assert_eq!(
        over_the_wire(d.answer_list(Some(&BROKER), &stranger, Some(good))),
        Err(ACCESS_DENIED)
    );
}

/// The text from `from` to the first `to` after it, each space or line break
/// as one space.
pub(super) fn part(text: &str, from: &str, to: &str) -> String {
    let (_, rest) = text.split_once(from).expect(from);
    let (part, _) = rest.split_once(to).expect(to);
    part.split_whitespace().collect::<Vec<_>>().join(" ")
}
pub(super) fn holds(text: &str, statements: &[&str]) {
    let mut rest = text;
    for s in statements {
        // In this order.
        (_, rest) = rest.split_once(s).unwrap_or_else(|| panic!("{s}"));
    }
}

/// The hub and the client are built for Sumi only, so their text is held
/// here, whole statements in their order. This goes when a guest check asks for
/// a list, and is refused one, through `appd` (Task 18 of the assistant plan).
#[test]
fn the_hub_tells_of_the_lease_what_it_holds() {
    let hub = include_str!("../program/hub/scope.rs");
    holds(
        &part(hub, "impl Handler for Dispatch<'_> {", "\n}"),
        &[
            "if let Ok(h) = Header::decode(b) && h.ordinal == listing::LIST { \
             for &end in handles { let _ = handle_close(end); } \
             return (h.txid != 0).then(|| { self.list(conn, h, b, info) \
             .unwrap_or_else(|e| Reply::status(&h, e)) }); }",
            "self.hub.request(conn, b, info, handles)",
        ],
    );
    let list = part(hub, "fn list(", "\n    fn ");
    holds(
        &list,
        &[
            "if h.txid == 0 || h.status != OK || h.flags != 0 || info.handles != 0 { \
             return Err(BAD_MESSAGE); }",
            "let binding = Binding::decode(b)?;",
            ".find(|s| s.owner == conn && s.binding == binding) .map(|s| Asker { \
             binding: s.binding, \
             live: s.client.is_some(), \
             window: s.client.as_ref().and_then(|c| c.standing()), \
             scoped: s.scope.is_some(), \
             component: s.component.is_some(), \
             direct: s.direct, });",
            ".answer_list(self.hub.brokers.get(&conn), &info.stamp, lease)?;",
            "listing::encode(&h.reply(OK), &rows, &mut reply.bytes)?; Ok(reply)",
        ],
    );
    // No way round `answer_list`.
    assert!(!list.contains("listing("));
}

/// `Client::answer` writes the line about a press for the clipboard. `Client::exchange` does the
/// same without it.
#[test]
fn the_hub_answers_an_exchange_with_its_line_in_the_log() {
    let hub = include_str!("../program/hub/scope.rs");
    let asked = part(hub, "if h.ordinal == EXCHANGE {", "\n            }");
    let answer = "return c.answer(self.desk, binding.launch, Evidence::decode(b)?);";
    assert_eq!(asked.trim(), answer);
    assert!(!hub.contains(".exchange("));
}

/// The keys of a paste, a click and Return have no text, so they come as `WindowInput`. A program
/// that acts only on `OrderedInput` misses them. The tests of `suzuri` and `kami` rely on this.
#[test]
fn only_a_batch_with_text_goes_with_it() {
    use sumi_proto::{input::BUTTON, window::LocalInput};
    let mut keyboard = crate::keyboard::Keyboard::default();
    keyboard.set_text(true);
    for (kind, code, mods, text) in [
        (KEY, 0x19, mods::SUPER, false),
        (KEY, 6, mods::SUPER, false),
        (KEY, 6, mods::CTRL, false),
        (BUTTON, 3, 0, false),
        (KEY, 0x28, 0, false),
        (KEY, 5, 0, true),
    ] {
        let press = LocalInput {
            time_ns: 1,
            kind,
            code,
            value: 1,
            mods,
            position: None,
        };
        assert_eq!(!keyboard.edits(&[press]).is_empty(), text, "{kind} {code}")
    }
    holds(
        &part(
            include_str!("../client.rs"),
            "Action::Input(events) => {",
            "\n                }",
        ),
        &[
            "s.keyboard.edits(&events),",
            "if self.features & FEATURE_ORDERED != 0 && !edits.is_empty() { s.event(|b| { OrderedInput {",
            "} else { s.event(|b| WindowInput { epoch, events }.encode(b))?;",
            "if let Some(g) = gesture { s.event(|b| g.encode(b))?; }",
        ],
    );
}

/// The list, `exchange` and the gesture for a consent ask the same question.
/// What it answers is in `an_asker_behind_another_window_is_told_not_now` and
/// `an_asker_that_loses_the_front_gets_no_second_list`.
#[test]
fn a_consent_gesture_needs_the_active_window_too() {
    let client = include_str!("../client.rs");
    let refuses =
        "if !desk.active(s.state.id, s.standing()) { return Err(sumi_proto::UNAVAILABLE); }";
    holds(
        &part(client, "pub fn exchange(", "\n    }"),
        &[
            refuses,
            "if q.purpose == sumi_proto::window::admission::Purpose::Active { return Ok(()); }",
            "s.keyboard.exchange(q, now)?;",
        ],
    );
    // The one for the log only passes on what `exchange` says.
    holds(
        &part(client, "pub fn answer(", "\n    }"),
        &["let answer = self.exchange(desk, launch, q);", "} answer"],
    );
    holds(
        &part(client, "pub fn consume_permission(", "\n    }"),
        &[refuses, "s.keyboard.consume("],
    );
    holds(
        &part(
            client,
            "fn standing(&self) -> crate::observe::Standing {",
            "\n    }",
        ),
        &["{ focused: self.focused, mapped: self.mapped, lost: self.lost, }"],
    );
    holds(
        &part(client, "pub fn standing(&self)", "\n    }"),
        &["self.live.as_ref().map(Live::standing)"],
    );
}

#[test]
fn a_kept_title_goes_out_whole() {
    let (mut d, l) = desk();
    let g = Geometry::new((l.width, l.height), 480, 300).unwrap();
    // What `windowd` makes of a title with a line break and one byte too many.
    let title = crate::caption::clean(format!("\n{}", "\u{e9}".repeat(63)));
    assert_eq!(title, format!("\u{fffd}{}", "\u{e9}".repeat(62)));
    add(&mut d, &l, g, 13, &title);
    own(&mut d, 13, PERSON);
    let rows = d.listing(PERSON, 0);
    assert_eq!(rows[0].title, title);
    assert!(rows[0].title.len() <= MAX_TITLE_BYTES);
    let mut b = Vec::new();
    let h = sumi_proto::Header::new(listing::LIST);
    listing::encode(&h, &rows, &mut b).unwrap();
    assert_eq!(listing::decode(&b), Ok(rows));
}

#[test]
fn a_list_is_never_longer_than_its_message() {
    use sumi_proto::window::desktop::WINDOWS;
    let (mut d, l) = desk();
    for id in 13..=20 {
        window(&mut d, &l, id);
    }
    assert_eq!(ids(&d, 0), [20, 19, 18, 17, 16, 15, 14, 13]);
    assert_eq!(ids(&d, 0).len(), WINDOWS);
}
