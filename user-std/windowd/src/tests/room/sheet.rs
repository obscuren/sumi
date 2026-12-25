//! The sheet at a desktop full of windows. Its owner asks as a client does,
//! and what it is told is kept like that of the others.
use super::*;
use crate::{policy::Room, spaces::Asked};
use sumi_proto::{
    BAD_MESSAGE, BUSY, NO_SPACE, UNAVAILABLE, UNSUPPORTED,
    app::consent,
    input::KEY,
    window::desktop::{
        BACKGROUND, SHEET,
        sheet::{CLOSED, CONVERSATION, LEAST, RUNNER, WINDOW},
    },
};
pub(super) const ID: u64 = 500;
const TITLE: &str = "The sheet";
/// Its window, before it has ever been one.
const FIRST: (u32, u32, u32, u32) = (300, 200, 500, 400);

pub(super) fn place() -> Grants {
    Grants::scoped(0, true)
}
fn role(position: u32, height: u32) -> Role {
    Role {
        generation: 7,
        role: SHEET,
        x: position,
        y: height,
    }
}
impl World {
    /// A program with the place of the sheet and no picture yet.
    pub(super) fn owner(&mut self) {
        let (x, y, w, h) = FIRST;
        self.copies.insert(ID, frame(x, y, w, h));
    }
    fn asked(&self, id: u64) -> Asked {
        Asked {
            id,
            geometry: self.copies[&id],
            before: None,
            busy: false,
            saved: None,
        }
    }
    pub(super) fn try_go(&mut self, position: u32, height: u32) -> Result<(), Status> {
        let by = self.asked(ID);
        let q = role(position, height);
        let g = self.d.ask_role(&self.l, place(), 7, &q, by)?;
        self.tell(ID, g);
        self.turn();
        Ok(())
    }
    pub(super) fn go(&mut self, position: u32, height: u32) {
        self.try_go(position, height).unwrap();
    }
    /// A picture as the owner draws it, with the title that it has by now.
    pub(super) fn sheet_picture(&mut self, commit: u64) {
        let geometry = self.copies[&ID];
        let image = Image {
            surface: ID,
            commit,
            geometry,
        };
        let c = geometry.content;
        let pixels = vec![commit as u32; (c.w * c.h) as usize];
        self.d.publish(&self.l, image, TITLE, pixels).unwrap();
        self.turn();
    }
    /// With a closed sheet that has its first picture.
    pub(super) fn with_sheet() -> Self {
        let mut w = Self::new();
        w.owner();
        w.go(CLOSED, 60);
        w.sheet_picture(1);
        w.resizes.clear();
        w
    }
    /// What there is of the other windows.
    pub(super) fn others(&self) -> Vec<(u64, Geometry, Option<Saved>)> {
        let others = self.copies.keys().filter(|id| **id != ID);
        others
            .map(|&id| (id, self.geometry(id), self.d.saved(id)))
            .collect()
    }
    pub(super) fn at(&self) -> (u32, u32) {
        self.d.sheet_at(ID).unwrap()
    }
    /// The layers from the lowest to the highest.
    fn stack(&self) -> Vec<u64> {
        let s = self.d.scene.as_ref().unwrap();
        s.layers.iter().map(|l| l.image.surface).collect()
    }
    pub(super) fn above(&self, upper: u64, lower: u64) -> bool {
        let stack = self.stack();
        let at = |id| stack.iter().position(|i| *i == id).unwrap();
        at(upper) > at(lower)
    }
    fn press(&mut self, code: u16, mods: u16) {
        let mut b = batch(1, &[(KEY, code, 1), (KEY, code, 0)]);
        for e in &mut b.input.events {
            e.mods = mods;
        }
        for (id, r) in self.d.input(&self.l, &b) {
            if let Some(g) = r.geometry {
                self.tell(id, g);
            }
        }
        self.turn();
    }
    fn pixels(&self, id: u64) -> u32 {
        self.d.store[&id].pixels[0]
    }
}

#[test]
fn only_its_place_gives_the_sheet() {
    let every = Grants {
        fields: u8::MAX,
        operations: u16::MAX,
        target: None,
        roles: u16::MAX,
        pick: true,
        hotkey: Some((0x2c, mods::SUPER)),
        sheet: false,
    };
    let mut without = vec![
        Grants::default(),
        Grants::scoped(0, false),
        Grants::scoped(consent::ALL, false),
        Grants::scoped(u16::MAX, false),
        every,
    ];
    without.extend(Component::ALL.map(budget::grants));
    for rights in without {
        assert!(!rights.sheet && !rights.role(SHEET));
        for position in [CLOSED, RUNNER, CONVERSATION, WINDOW] {
            // Before its first picture, after it, and with one on its way.
            for (id, busy) in [(ID, false), (1, true), (1, false), (4, true)] {
                let mut w = World::new();
                w.owner();
                let before = w.all_known();
                let by = Asked {
                    busy,
                    ..w.asked(id)
                };
                let asked = w.d.ask_role(&w.l, rights, 7, &role(position, 300), by);
                assert_eq!(asked, Err(UNAVAILABLE));
                w.turn();
                assert_eq!((w.d.top(), w.all_known()), (0, before));
                assert_eq!(w.d.sheet_at(id), None);
            }
        }
    }
    // Its place gives the sheet, and bringing windows forward. No scope takes
    // that away, and none adds the sheet.
    for mask in [0, consent::GEOMETRY, consent::ALL] {
        let mut g = Grants::scoped(mask, true);
        assert!(g.sheet && g.role(SHEET));
        assert_eq!(g.operations, 1 << ACTIVATE | 1 << SWITCH);
        assert_eq!(g.role(OVERLAY), mask & consent::OVERLAY != 0);
        assert_eq!(g.role(BACKGROUND), mask & consent::BACKGROUND != 0);
        assert_eq!(g.fields, if mask == 0 { 0 } else { GEOMETRY });
        g.restrict(Grants::scoped(0, true));
        assert_eq!(g, place());
        g.restrict(Grants::scoped(consent::ALL, false));
        assert!(!g.sheet);
    }
    // Nor to a program that lets nobody else place its window.
    let mut w = World::new();
    w.owner();
    w.copies.get_mut(&ID).unwrap().policy = false;
    assert_eq!(w.try_go(RUNNER, 60), Err(UNAVAILABLE));
    // Not another session's either.
    let mut w = World::new();
    w.owner();
    let by = w.asked(ID);
    let old = Role {
        generation: 6,
        ..role(RUNNER, 60)
    };
    assert_eq!(w.d.ask_role(&w.l, place(), 7, &old, by), Err(UNAVAILABLE));
    // The surface of a component stays what it is.
    let mut g = budget::initial(Component::Launcher, (1920, 1080), (256, 40)).unwrap();
    g.role = SHEET;
    for c in Component::ALL {
        assert_eq!(budget::check(c, g), Err(NO_SPACE));
    }
    // And its holder gets no other role by it.
    for other in [BACKGROUND, OVERLAY, PANEL, TRAY] {
        let q = Role {
            role: other,
            ..role(0, 60)
        };
        let by = w.asked(ID);
        assert_eq!(w.d.ask_role(&w.l, place(), 7, &q, by), Err(UNAVAILABLE));
    }
}
impl World {
    /// `all`, but for clients without a picture.
    fn all_known(&self) -> Vec<(u64, Geometry, Option<Saved>)> {
        let scene = self.d.scene.as_ref().unwrap();
        let ids = self.copies.keys().copied();
        ids.filter_map(|id| {
            let g = self.d.spaces.layer(scene, id)?.image.geometry;
            Some((id, g, self.d.saved(id)))
        })
        .collect()
    }
}
#[test]
fn other_roles_are_asked_for_as_before() {
    let mut w = World::new();
    let rights = Grants::scoped(consent::OVERLAY, false);
    let q = Role {
        role: OVERLAY,
        ..role(5, 5)
    };
    w.copies.insert(20, frame(100, 100, 300, 200));
    let busy = Asked {
        busy: true,
        ..w.asked(20)
    };
    assert_eq!(w.d.ask_role(&w.l, rights, 7, &q, busy), Err(BUSY));
    let free = w.asked(20);
    let g = w.d.ask_role(&w.l, rights, 7, &q, free).unwrap();
    assert_eq!((g.role, g.content.x, g.content.y), (OVERLAY, 5, 5));
}
/// What was refused leaves nothing, so another surface can have the place.
#[test]
fn a_refused_first_request_takes_no_place() {
    let mut w = World::new();
    w.owner();
    assert_eq!(w.try_go(RUNNER, LEAST - 1), Err(BAD_MESSAGE));
    w.copies.insert(20, frame(100, 100, 300, 200));
    let by = w.asked(20);
    let asked = w.d.ask_role(&w.l, place(), 7, &role(RUNNER, 60), by);
    assert!(asked.is_ok());
}
/// Before its first picture, a client draws as if it had the keys if it will.
#[test]
fn only_an_open_sheet_expects_the_keys() {
    let mut w = World::new();
    w.owner();
    for (position, keys) in [
        (CLOSED, false),
        (RUNNER, true),
        (CLOSED, false),
        (WINDOW, true),
    ] {
        w.go(position, if position == WINDOW { 0 } else { 60 });
        assert_eq!(w.d.sheet_keys(ID), keys, "{position}");
    }
}
/// A program can ask for fullscreen and then for a role, before its first picture.
#[test]
fn only_the_sheet_takes_the_place_before_fullscreen() {
    let mut w = World::empty();
    w.owner();
    let before = w.copies[&ID];
    let full = w.d.initial_fullscreen(&w.l, before).unwrap();
    let by = || Asked {
        id: ID,
        geometry: full,
        before: Some(before),
        busy: false,
        saved: None,
    };
    let rights = Grants::scoped(consent::OVERLAY, true);
    let q = Role {
        role: OVERLAY,
        ..role(5, 5)
    };
    // As without the sheet: a fullscreen window becomes no overlay.
    assert_eq!(w.d.ask_role(&w.l, rights, 7, &q, by()), Err(UNAVAILABLE));
    let g = w.d.ask_role(&w.l, rights, 7, &role(CLOSED, 60), by());
    w.copies.insert(ID, g.unwrap());
    w.sheet_picture(1);
    w.go(WINDOW, 0);
    let window = w.geometry(ID);
    assert_eq!((window.mode, window.role), (NORMAL, 0));
    let size = (window.content.w, window.content.h);
    assert_eq!(size, (before.content.w, before.content.h));
}
#[test]
fn a_second_surface_is_no_sheet() {
    let mut w = World::with_sheet();
    w.copies.insert(20, frame(100, 100, 300, 200));
    let by = w.asked(20);
    let asked = w.d.ask_role(&w.l, place(), 7, &role(RUNNER, 60), by);
    assert_eq!(asked, Err(BUSY));
    // The first is unharmed, and its place is free after it.
    w.go(RUNNER, 60);
    w.d.remove_surface(ID);
    w.copies.remove(&ID);
    w.turn();
    let by = w.asked(20);
    let g =
        w.d.ask_role(&w.l, place(), 7, &role(RUNNER, 60), by)
            .unwrap();
    assert_eq!(g.role, SHEET);
}
#[test]
fn it_comes_down_and_the_windows_make_room() {
    let mut w = World::with_sheet();
    let before = w.others();
    for n in 0..10 {
        for (position, height) in [(RUNNER, 60 + n), (CONVERSATION, 400 + 7 * n)] {
            w.go(position, height);
            assert_eq!(w.at(), (position, height));
            assert_eq!(w.place(ID), (0, 0, 1920, height));
            assert_eq!(w.copies[&ID], w.geometry(ID));
            assert_eq!(w.d.top(), height);
            assert_eq!(w.place(4), (0, height, 1920, 1050 - height));
            assert!(w.d.focused(ID) && w.d.visible(ID));
            w.sheet_picture(2 + n as u64);
            for id in [1, 2, 3, 4, 5, 10] {
                assert!(w.place(id).1 >= height);
                w.picture(id);
            }
        }
        w.go(CLOSED, 0);
        assert_eq!((w.at(), w.d.top()), ((CLOSED, 0), 0));
        assert!(!w.d.visible(ID) && !w.d.on_desktop(ID));
        assert_eq!(w.others(), before);
    }
    for (id, g, _) in w.others() {
        assert_eq!(w.copies[&id], g);
    }
}
#[test]
fn it_is_open_before_its_first_picture_and_takes_no_room() {
    let mut w = World::new();
    let before = w.all();
    w.owner();
    w.go(RUNNER, 60);
    assert_eq!((w.d.top(), w.d.sheet_at(ID)), (0, None));
    assert_ne!(w.d.front(), Some(ID));
    assert!(w.d.sheet_keys(ID));
    w.copies.remove(&ID);
    assert_eq!(w.all(), before);
    // With the picture, all at once.
    w.owner();
    w.go(RUNNER, 60);
    w.sheet_picture(1);
    assert_eq!((w.d.top(), w.at()), (60, (RUNNER, 60)));
    assert!(w.d.focused(ID));
    // A program that ends before that gives the place back.
    let mut w = World::new();
    w.owner();
    w.go(RUNNER, 60);
    w.d.remove_surface(ID);
    w.owner();
    w.copies.insert(20, frame(100, 100, 300, 200));
    let by = w.asked(20);
    assert!(
        w.d.ask_role(&w.l, place(), 7, &role(CLOSED, 60), by)
            .is_ok()
    );
}
#[test]
fn the_bar_is_never_covered() {
    let mut w = World::with_sheet();
    let most = 1080 - BAR - Room::DESKTOP;
    for height in [LEAST, 60, most - 1, most, most + 1, 1050, 1080, u32::MAX] {
        for position in [RUNNER, CONVERSATION] {
            w.go(position, height);
            let (_, y, _, h) = w.place(ID);
            assert_eq!((y, h), (0, height.min(most)));
            let bar = w.geometry(PANEL_ID).outer();
            assert_eq!((bar.y, bar.h), (1050, BAR));
            assert!(w.d.visible(PANEL_ID));
        }
    }
    // The bar restarts meanwhile, and comes back lower than the sheet was.
    w.bar(false);
    assert_eq!(w.place(ID).3, 1080 - Room::DESKTOP);
    w.bar(true);
    assert_eq!((w.place(ID).3, w.at().1), (most, most));
    assert_eq!(w.copies[&ID], w.geometry(ID));
}
#[test]
fn a_height_that_is_too_large_is_cut_and_told() {
    let mut w = World::with_sheet();
    let mut told = crate::sheet::Told::default();
    let mut tell = |w: &World, now| {
        told.see(w.d.sheet_at(ID));
        told.take(now, || true)
    };
    assert_eq!(tell(&w, 0), Some((CLOSED, 0)));
    w.go(CONVERSATION, 5000);
    assert_eq!(tell(&w, 1 << 30), Some((CONVERSATION, 845)));
    assert_eq!(w.copies[&ID].content.h, 845);
    // As much as there is, also when the bar goes.
    w.bar(false);
    assert_eq!(tell(&w, 2 << 30), Some((CONVERSATION, 875)));
    // Closed, a picture for the next time is cut in the same way.
    w.bar(true);
    w.go(CLOSED, 5000);
    assert_eq!(w.copies[&ID].content.h, 845);
    // One that is too low is a mistake, and changes nothing.
    let before = (w.others(), w.at(), w.copies[&ID]);
    for position in [CLOSED, RUNNER, CONVERSATION] {
        assert_eq!(w.try_go(position, LEAST - 1), Err(BAD_MESSAGE));
        assert_eq!((w.others(), w.at(), w.copies[&ID]), before);
    }
    w.go(RUNNER, LEAST);
    w.sheet_picture(9);
    assert_eq!(w.place(ID).3, LEAST);
}
#[test]
fn a_small_screen_has_no_room_for_it() {
    let mut w = World::empty();
    w.bar(false);
    (w.l.width, w.l.height, w.l.stride) = (640, Room::DESKTOP + LEAST + BAR - 1, 640);
    w.bar(true);
    w.copies.insert(
        ID,
        Geometry {
            policy: true,
            ..Geometry::new((640, 268), 300, 150).unwrap()
        },
    );
    assert_eq!(w.try_go(RUNNER, 60), Err(NO_SPACE));
    w.go(CLOSED, 60);
    w.sheet_picture(1);
    assert_eq!(w.try_go(RUNNER, 60), Err(NO_SPACE));
    assert_eq!((w.at(), w.d.top()), ((CLOSED, 0), 0));
    // Without the bar there is, and when the bar comes back it closes.
    w.bar(false);
    w.go(RUNNER, 100);
    assert_eq!(w.at(), (RUNNER, 63));
    w.bar(true);
    assert_eq!((w.at(), w.d.top()), ((CLOSED, 0), 0));
    assert!(!w.d.on_desktop(ID));
}
#[test]
fn it_turns_into_a_window_and_back() {
    for position in [RUNNER, CONVERSATION, CLOSED] {
        let mut w = World::new();
        w.owner();
        w.go(position, 400);
        w.sheet_picture(1);
        assert_eq!(w.d.saved(ID), None);
        // The first time it has the size that its program chose.
        w.go(WINDOW, 1);
        let g = w.geometry(ID);
        assert_eq!((g.role, g.bare, g.mode), (0, false, NORMAL));
        assert_eq!(w.place(ID), FIRST);
        assert_eq!((w.d.top(), w.at()), (0, (WINDOW, 0)));
        assert!(w.d.focused(ID) && w.d.visible(ID));
        w.sheet_picture(2);
        // It is a window like others.
        w.title(ID, (33, 44));
        w.lower_edge(ID, 55);
        let moved = (333, 244, 500, 455);
        assert_eq!(w.place(ID), moved);
        for state in [NORMAL, MAXIMIZED, SNAP_RIGHT, FULLSCREEN] {
            w.set(ID, state);
            let window = w.geometry(ID);
            let saved = w.d.saved(ID).unwrap();
            let kept = saved.normal;
            assert_eq!((kept.x, kept.y, kept.w, kept.h), (333, 244, 500, 455));
            assert_eq!(saved.mode, state);
            for (position, height) in [(position, 300), (CLOSED, 0), (CONVERSATION, 600)] {
                w.go(position, height);
                let g = w.geometry(ID);
                assert_eq!((g.role, g.bare, g.mode), (SHEET, true, NORMAL));
                // What is saved is the window, whatever it is now.
                assert_eq!(w.d.saved(ID), Some(saved));
                w.sheet_picture(3);
                assert_eq!(w.d.saved(ID), Some(saved));
            }
            w.go(WINDOW, 0);
            assert_eq!(w.geometry(ID), window, "{state}");
            assert_eq!(w.copies[&ID], window);
            assert_eq!(w.d.saved(ID), Some(saved));
            assert_eq!(w.d.store[&ID].title, TITLE);
            assert!(w.d.focused(ID));
        }
        // And out of full screen to what it was before.
        w.d.request_fullscreen(&w.l, ID, false).unwrap();
        assert_eq!(w.geometry(ID).mode, SNAP_RIGHT);
        w.set(ID, NORMAL);
        assert_eq!(w.place(ID), moved);
    }
}
/// The same with room that somebody else has taken, for the numbers of a window
/// that is shown smaller than it is.
#[test]
fn its_window_form_is_that_of_the_full_desktop() {
    for mode in [NORMAL, MAXIMIZED] {
        let mut w = World::with_sheet();
        w.go(WINDOW, 0);
        w.set(ID, mode);
        let (window, saved) = (w.geometry(ID), w.d.saved(ID));
        w.room(700);
        assert!(w.place(ID).1 >= 700);
        w.go(CLOSED, 0);
        assert_eq!(w.d.saved(ID), saved);
        w.go(WINDOW, 0);
        assert_eq!(w.geometry(ID), window);
        assert_eq!(w.d.saved(ID), saved);
    }
}
#[test]
fn its_first_window_form_does_not_hide_another() {
    let mut w = World::new();
    w.open(20, frame(300, 200, 500, 400));
    w.owner();
    w.go(CLOSED, 60);
    w.sheet_picture(1);
    w.go(WINDOW, 0);
    assert_eq!(w.place(ID), (332, 232, 500, 400));
    // Later it goes back to where it was, whoever is there now.
    w.go(CLOSED, 0);
    w.rect(20, (332, 232, 500, 400)).unwrap();
    w.go(WINDOW, 0);
    assert_eq!(w.place(ID), (332, 232, 500, 400));
}
#[test]
fn the_window_form_comes_to_the_present_desktop() {
    let mut w = World::with_sheet();
    w.go(WINDOW, 0);
    let child = w.child(ID, DIALOG, (50, 150));
    w.picture(child);
    w.set(ID, MINIMIZED);
    w.go(CLOSED, 0);
    w.desktop(2);
    w.go(WINDOW, 0);
    assert!(w.d.visible(ID) && w.d.visible(child));
    let saved = w.d.saved(ID).unwrap();
    assert_eq!((saved.desktop, saved.minimized), (2, false));
    w.desktop(1);
    assert!(!w.d.on_desktop(ID) && !w.d.on_desktop(child));
}
#[test]
fn a_saved_place_is_its_window_form() {
    let saved = Saved {
        output: 1,
        normal: crate::policy::Bounds {
            x: 77,
            y: 88,
            w: 666,
            h: 555,
        },
        mode: SNAP_LEFT,
        prior: MAXIMIZED,
        desktop: 3,
        minimized: true,
    };
    let mut w = World::new();
    w.owner();
    let p = saved.seat(&w.l).unwrap();
    // As its client has it before the first picture.
    let g = p.geometry(w.copies[&ID], false).unwrap();
    w.copies.insert(ID, g);
    let by = Asked {
        saved: Some(p),
        ..w.asked(ID)
    };
    let g =
        w.d.ask_role(&w.l, place(), 7, &role(CLOSED, 60), by)
            .unwrap();
    assert_eq!((g.role, g.mode, g.content.h), (SHEET, NORMAL, 60));
    w.tell(ID, g);
    // It may change its mind before it draws.
    let mut early = World::new();
    early.owner();
    early
        .copies
        .insert(ID, p.geometry(early.copies[&ID], false).unwrap());
    let by = Asked {
        saved: Some(p),
        ..early.asked(ID)
    };
    let g = early
        .d
        .ask_role(&early.l, place(), 7, &role(CLOSED, 60), by);
    early.tell(ID, g.unwrap());
    for position in [WINDOW, RUNNER, WINDOW] {
        early.go(position, 0);
    }
    early.sheet_picture(1);
    w.sheet_picture(1);
    w.go(WINDOW, 0);
    for mut w in [w, early] {
        let now = w.d.saved(ID).unwrap();
        w.go(RUNNER, 60);
        for n in [2, 1] {
            // As a sheet too, and on the desktop where it would come back.
            w.desktop(n);
            assert_eq!(w.d.saved(ID), Some(Saved { desktop: n, ..now }));
        }
        w.go(WINDOW, 0);
        assert_eq!(w.place(ID), (0, 0, 960, 1050));
        assert_eq!(
            (now.normal, now.mode, now.prior),
            (saved.normal, SNAP_LEFT, MAXIMIZED)
        );
        assert_eq!((now.desktop, now.minimized), (1, false));
    }
}
#[test]
fn a_closed_sheet_may_draw() {
    let mut w = World::with_sheet();
    assert!(w.d.sheet_closed(ID));
    let before = (w.others(), w.d.front(), w.stack());
    for n in 2..5 {
        // Out of sight, and yet no reason to refuse its picture.
        assert!(!w.d.visible(ID) && !w.d.hides(ID));
        w.sheet_picture(n);
        assert_eq!(w.pixels(ID), n as u32);
        assert_eq!((w.others(), w.d.front(), w.stack()), before);
    }
    // That one is there when it opens.
    w.go(RUNNER, 0);
    assert_eq!((w.pixels(ID), w.place(ID).3), (4, 60));
    let shown = w.d.scene.unwrap().layers;
    let layer = shown.iter().find(|l| l.image.surface == ID).unwrap();
    assert_eq!((layer.image.commit, layer.source), (4, (1920, 60)));
    // For the others it is as it was.
    assert!(!w.d.sheet_closed(ID) && !w.d.sheet_closed(1));
    assert!(w.d.hides(6), "minimised");
    w.set(4, FULLSCREEN);
    assert!(w.d.hides(1), "covered");
    assert!(!w.d.hides(4));
}
#[test]
fn a_picture_that_nobody_sees_ends_after_a_moment() {
    let mut unseen = crate::sheet::Unseen::default();
    assert!(!unseen.over(false, 5));
    assert_eq!(unseen.deadline(), None);
    assert!(!unseen.over(true, 100));
    let at = unseen.deadline().unwrap();
    assert_eq!(at, 100 + 16_000_000);
    assert!(!unseen.over(true, at - 1));
    assert!(unseen.over(true, at));
    assert_eq!(unseen.deadline(), None);
    // One that a frame ended after all is none.
    assert!(!unseen.over(true, at + 1));
    assert!(!unseen.over(false, at + 2));
    assert_eq!(unseen.deadline(), None);
}
#[test]
fn a_closed_sheet_never_has_the_keys() {
    let mut w = World::with_sheet();
    assert!(!w.d.sheet_keys(ID));
    let mut seed = 0x5eed;
    for n in 0..600 {
        match random(&mut seed, 12) {
            0 => w.press(0x2b, mods::SUPER),
            1 => w.press(0x10, mods::SUPER),
            2 => w.press(0x1e + random(&mut seed, 4) as u16, mods::SUPER),
            3 => w.press(0x4f, mods::SUPER | mods::SHIFT),
            4 => w.press(0x52, mods::SUPER),
            5 => {
                let id = 1 + u64::from(random(&mut seed, 10));
                w.ask(id, ACTIVATE, 0);
            }
            6 => w.go(CLOSED, 0),
            7 => w.sheet_picture(n + 2),
            // Open for a moment, and closed again.
            8 => {
                w.go(RUNNER, 60);
                assert!(w.d.focused(ID));
                w.go(CLOSED, 0);
            }
            9 => {
                w.go(WINDOW, 0);
                assert!(w.d.focused(ID));
                w.go(CLOSED, 0);
            }
            10 => assert!(!w.d.raise(ID)),
            _ => {
                let s = w.d.scene.as_mut().unwrap();
                (s.x, s.y) = (random(&mut seed, 1920), random(&mut seed, 1080));
                w.events(&[DOWN, UP], false);
                w.turn();
            }
        }
        assert_ne!(w.d.front(), Some(ID));
        assert!(!w.d.focused(ID) && !w.d.sheet_keys(ID));
        assert!(!w.d.on_desktop(ID), "covers nothing");
        assert_eq!(w.d.window_at(900, 20).filter(|id| *id == ID), None);
        assert_eq!(w.at(), (CLOSED, 0));
        if w.d.menu_open() {
            w.press(0x29, 0);
        }
    }
}
#[test]
fn closing_gives_the_keys_to_the_window_in_front() {
    let mut w = World::with_sheet();
    w.ask(1, ACTIVATE, 0);
    w.go(RUNNER, 60);
    assert!(w.d.focused(ID) && !w.d.focused(1));
    w.go(CLOSED, 0);
    assert!(w.d.focused(1));
    // While another has them, neither opening further nor closing takes them.
    w.go(RUNNER, 60);
    w.ask(3, ACTIVATE, 0);
    w.go(CONVERSATION, 300);
    assert!(w.d.focused(3) && !w.d.sheet_keys(ID));
    w.go(CLOSED, 0);
    assert!(w.d.focused(3));
    // A click on the empty desk took them from everybody.
    w.desktop(4);
    w.go(RUNNER, 60);
    let s = w.d.scene.as_mut().unwrap();
    (s.x, s.y) = (900, 700);
    w.events(&[DOWN, UP], false);
    assert!(!w.d.focused(ID));
    w.go(CONVERSATION, 300);
    assert!(!w.d.focused(ID));
    // And closing gives them to nobody then, also if the sheet is in front.
    w.desktop(1);
    assert_eq!(w.d.front(), Some(ID));
    w.d.scene.as_mut().unwrap().focused = false;
    w.go(CLOSED, 0);
    assert!(w.d.front().is_some() && !w.d.scene.as_ref().unwrap().focused);
    w.go(RUNNER, 60);
    w.ask(3, ACTIVATE, 0);
    w.d.scene.as_mut().unwrap().focused = false;
    w.go(CLOSED, 0);
    assert!(w.d.front() == Some(3) && !w.d.focused(3));
}
#[test]
fn a_menu_opens_above_the_sheet() {
    let mut w = World::with_sheet();
    w.go(CONVERSATION, 400);
    let menu = w.child(ID, POPUP, (350, 200));
    w.picture(menu);
    // It hangs over the edge of the sheet and is whole.
    assert_eq!(w.place(menu), (20, 350, 240, 200));
    assert!(w.above(menu, ID) && w.d.focused(menu));
    for id in [1, 2, 3, 4, 5, 10] {
        assert!(w.above(ID, id) && w.above(menu, id));
    }
    // The height may change under it: it stays where it is.
    for height in [500, 60, 845, 400] {
        w.go(CONVERSATION, height);
        assert!(!w.d.take_dismissed(menu), "{height}");
        assert_eq!(w.place(menu), (20, 350, 240, 200));
        assert!(w.above(menu, ID) && w.d.focused(menu));
    }
    w.bar(false);
    w.bar(true);
    assert!(!w.d.take_dismissed(menu));
    // It goes when the sheet closes.
    w.go(CLOSED, 0);
    assert!(!w.d.on_desktop(menu) && w.d.take_dismissed(menu));
    w.d.remove_surface(menu);
    w.copies.remove(&menu);
    // One that the program asked for before the height changed stays as well.
    w.go(RUNNER, 60);
    let menu = w.child(ID, POPUP, (50, 200));
    w.go(CONVERSATION, 400);
    w.picture(menu);
    assert!(!w.d.take_dismissed(menu) && w.d.focused(menu));
    // It belongs to the form that it was opened from.
    w.go(WINDOW, 0);
    assert!(w.d.take_dismissed(menu));
    w.d.remove_surface(menu);
    w.copies.remove(&menu);
    for position in [CLOSED, CONVERSATION] {
        w.go(WINDOW, 0);
        let menu = w.child(ID, POPUP, (50, 200));
        w.picture(menu);
        assert!(!w.d.take_dismissed(menu));
        w.go(position, 0);
        assert!(w.d.take_dismissed(menu), "{position}");
        w.d.remove_surface(menu);
        w.copies.remove(&menu);
    }
    // And one that was asked for in another form and is drawn in this.
    w.go(WINDOW, 0);
    let menu = w.child(ID, POPUP, (50, 200));
    w.go(CONVERSATION, 0);
    w.picture(menu);
    assert!(w.d.take_dismissed(menu));
}
#[test]
fn a_menu_of_a_window_goes_when_the_sheet_moves() {
    let mut w = World::with_sheet();
    w.go(RUNNER, 60);
    let menu = w.child(1, POPUP, (50, 200));
    w.picture(menu);
    assert!(!w.d.take_dismissed(menu));
    w.go(CONVERSATION, 300);
    assert!(w.d.take_dismissed(menu));
}
#[test]
fn its_dialog_is_above_it_and_inside_the_screen() {
    let mut w = World::with_sheet();
    w.go(CONVERSATION, 400);
    for y in [0, 350, 5000] {
        let dialog = w.child(ID, DIALOG, (y, 200));
        w.picture(dialog);
        let place = w.place(dialog);
        assert!(w.above(dialog, ID) && w.d.focused(dialog) && w.d.visible(dialog));
        assert_eq!(place, (16, y.clamp(28, 876) - 28, 248, 232));
        // It stays there while the sheet moves, and hides with it.
        w.go(RUNNER, 60);
        assert_eq!(w.place(dialog), place);
        assert!(w.above(dialog, ID) && w.d.focused(dialog));
        w.go(CLOSED, 0);
        assert!(!w.d.on_desktop(dialog) && !w.d.take_dismissed(dialog));
        w.desktop(2);
        w.go(CONVERSATION, 400);
        assert_eq!(w.place(dialog), place);
        assert!(w.above(dialog, ID) && w.d.focused(dialog));
        w.desktop(1);
        assert!(w.d.on_desktop(dialog));
        w.d.remove_surface(dialog);
        w.copies.remove(&dialog);
    }
}
/// Its program cannot know yet that the sheet has closed.
#[test]
fn a_child_that_is_drawn_too_late_waits_or_goes() {
    let mut w = World::with_sheet();
    w.go(CONVERSATION, 400);
    let early = w.child(ID, DIALOG, (350, 200));
    w.picture(early);
    let place = w.place(early);
    w.d.remove_surface(early);
    w.copies.remove(&early);
    // Asked for while it was open, or just after. Nobody sees it, and it takes
    // no keys. It comes with the sheet.
    for before in [true, false] {
        w.go(CONVERSATION, 400);
        let open = w.copies[&ID];
        let mut dialog = 0;
        if before {
            dialog = w.child(ID, DIALOG, (350, 200));
        }
        w.go(CLOSED, 0);
        if !before {
            let closed = w.copies.insert(ID, open).unwrap();
            dialog = w.child(ID, DIALOG, (350, 200));
            w.copies.insert(ID, closed);
        }
        let front = w.d.front();
        w.picture(dialog);
        assert!(!w.d.on_desktop(dialog) && !w.d.take_dismissed(dialog));
        assert!(w.d.front() == front && w.d.focused(front.unwrap()));
        w.go(CONVERSATION, 400);
        assert!(w.above(dialog, ID) && w.d.focused(dialog));
        assert_eq!(
            (w.place(dialog), w.copies[&dialog]),
            (place, w.geometry(dialog))
        );
        w.d.remove_surface(dialog);
        w.copies.remove(&dialog);
        // A menu goes, as one does that was there.
        let mut menu = 0;
        if before {
            menu = w.child(ID, POPUP, (50, 200));
        }
        w.go(CLOSED, 0);
        if !before {
            menu = w.child(ID, POPUP, (50, 200));
        }
        w.picture(menu);
        assert!(!w.d.on_desktop(menu) && w.d.take_dismissed(menu));
        w.d.remove_surface(menu);
        w.copies.remove(&menu);
    }
}
#[test]
fn closing_ends_what_the_person_does_in_it() {
    use sumi_proto::window::admission::{Evidence, Purpose};
    // Text that is being dragged out of it.
    let mut w = World::with_sheet();
    w.go(CONVERSATION, 400);
    let s = w.d.scene.as_mut().unwrap();
    (s.x, s.y) = (900, 200);
    w.events(&[DOWN], false);
    let drag = Evidence {
        purpose: Purpose::Drag,
        epoch: 1,
        serial: 4,
    };
    w.d.drag_start(ID, 88, drag, 9).unwrap();
    w.go(RUNNER, 60);
    assert!(w.d.drag.is_some());
    w.go(CLOSED, 0);
    assert!(w.d.drag.is_none());
    // A pointer that a window keeps for itself is free when the sheet opens,
    // and the other way round.
    w.ask(1, ACTIVATE, 0);
    w.d.constrain(1, RELATIVE).unwrap();
    w.go(RUNNER, 60);
    assert_eq!(w.d.pointer.mode, FREE_POINTER);
    w.d.constrain(ID, RELATIVE).unwrap();
    w.go(CLOSED, 0);
    assert_eq!(w.d.pointer.mode, FREE_POINTER);
    // One that another window has is not the sheet's.
    w.go(RUNNER, 60);
    w.ask(1, ACTIVATE, 0);
    w.d.constrain(1, RELATIVE).unwrap();
    w.go(CLOSED, 0);
    assert_eq!(w.d.pointer.mode, RELATIVE);
}
#[test]
fn a_screen_without_windows_has_no_sheet() {
    for (width, height) in [
        (167, 1080),
        (sumi_proto::window::MAX_WIDTH + 1, 1080),
        (1920, 131),
        (1920, sumi_proto::window::MAX_HEIGHT + 1),
    ] {
        let mut w = World::empty();
        w.owner();
        (w.l.width, w.l.height) = (width, height);
        assert_eq!(w.try_go(RUNNER, 60), Err(UNSUPPORTED), "{width} {height}");
    }
}
#[test]
fn only_a_dialog_that_is_too_high_lies_over_it() {
    let mut w = World::with_sheet();
    w.ask(1, ACTIVATE, 0);
    let dialog = w.child(1, DIALOG, (50, 300));
    w.picture(dialog);
    w.go(CONVERSATION, 500);
    assert!(w.place(dialog).1 >= 500 && w.above(ID, dialog));
    // Now 205 pixels are left, and it needs 332.
    w.go(CONVERSATION, 845);
    assert!(w.place(dialog).1 < 845);
    assert!(w.above(dialog, ID) && w.d.visible(dialog));
    // At once, not only in the next turn: a frame can come before that.
    let l = w.l.clone();
    w.d.move_sheet(&l, CONVERSATION, 500).unwrap();
    assert!(w.above(ID, dialog));
    w.d.move_sheet(&l, CONVERSATION, 845).unwrap();
    assert!(w.above(dialog, ID));
    // The sheet has the keys all the same.
    assert!(w.d.focused(ID));
    // A window that cannot make room lies below it, with its dialogs.
    let mut g = frame(100, 50, 400, 300);
    g.policy = false;
    w.open(20, g);
    let dialog = w.child(20, DIALOG, (50, 150));
    w.picture(dialog);
    assert!(w.above(ID, 20) && w.above(ID, dialog));
}
#[test]
fn it_lies_over_a_fullscreen_window() {
    let mut w = World::with_sheet();
    w.set(4, FULLSCREEN);
    assert!(!w.d.visible(PANEL_ID));
    w.go(RUNNER, 60);
    assert!(w.above(ID, 4) && w.d.visible(ID));
    assert_eq!(w.place(4), (0, 0, 1920, 1080));
}
#[test]
fn it_stays_open_on_every_desktop() {
    let mut w = World::with_sheet();
    w.go(CONVERSATION, 400);
    for n in [2, 3, 4, 1] {
        w.desktop(n);
        assert!(w.d.visible(ID) && w.at() == (CONVERSATION, 400));
        let s = w.d.scene.as_ref().unwrap();
        for l in s.layers.iter().filter(|l| l.image.surface != ID) {
            let g = l.image.geometry;
            assert!(g.outer().y >= 400 || g.mode == FULLSCREEN);
        }
    }
}
/// Without the list of windows, and Super+Tab.
#[test]
fn it_is_listed_only_as_a_window() {
    let mut w = World::with_sheet();
    let listed = |w: &World| {
        let all = w.d.enumerate(grants(), GEOMETRY);
        all.iter().any(|i| i.id == ID)
    };
    for position in [CLOSED, RUNNER, CONVERSATION] {
        w.go(position, 0);
        assert!(!listed(&w));
        let q = Manage {
            generation: 7,
            operation: SET_STATE,
            value: MAXIMIZED,
            target: ID,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        assert_eq!(w.try_ask(q), Err(UNAVAILABLE));
        assert_eq!(w.at().0, position);
    }
    w.go(WINDOW, 0);
    assert!(listed(&w));
}
#[test]
fn no_command_for_windows_moves_the_open_sheet() {
    let mut w = World::with_sheet();
    w.desktop(4);
    w.go(CONVERSATION, 400);
    let sheet = (w.geometry(ID), w.at());
    let shift = mods::SUPER | mods::SHIFT;
    for (code, mods) in [
        (0x50, mods::SUPER),
        (0x4f, mods::SUPER),
        (0x52, mods::SUPER),
        (0x51, mods::SUPER),
        (9, shift),
        (0x10, mods::SUPER),
        (0x1f, shift),
        (0x29, mods::SUPER),
    ] {
        w.press(code, mods);
        assert_eq!((w.geometry(ID), w.at()), sheet, "{code:x}");
        assert!(w.d.focused(ID) && w.d.visible(ID) && !w.d.menu_open());
        assert_eq!(w.d.desktop(), 4);
    }
    // Super and a button move or resize a window.
    for button in [1, 2] {
        let s = w.d.scene.as_mut().unwrap();
        (s.x, s.y) = (900, 200);
        let down = (BUTTON, button, 1);
        w.events(&[down], true);
        assert!(matches!(w.d.grab, Grab::Client(_)));
        w.events(&[(REL, 0, 90), (REL, 1, 90)], true);
        w.events(&[(BUTTON, button, 0)], true);
        w.turn();
        assert_eq!((w.geometry(ID), w.at()), sheet);
    }
    let l = w.l.clone();
    let full = w.d.request_fullscreen(&l, ID, true);
    assert_eq!(full, Err(UNSUPPORTED));
    // And they end nothing that the person does in it.
    w.events(&[DOWN], false);
    w.press(9, shift);
    w.press(0x10, mods::SUPER);
    assert!(matches!(w.d.grab, Grab::Client(1)));
    w.events(&[UP], false);
    assert_eq!((w.geometry(ID), w.at()), sheet);
    // Its dialog does not take it along either.
    let dialog = w.child(ID, DIALOG, (50, 150));
    w.picture(dialog);
    for (code, mods) in [(0x10, mods::SUPER), (0x1f, shift), (0x29, mods::SUPER)] {
        w.press(code, mods);
        assert!(w.d.visible(ID) && w.d.focused(dialog) && !w.d.menu_open());
    }
    w.desktop(1);
    assert!(w.d.visible(ID) && w.d.visible(dialog));
}
#[test]
fn a_late_picture_does_not_move_it() {
    let mut w = World::with_sheet();
    let closed = w.copies[&ID];
    w.go(CONVERSATION, 400);
    let open = w.copies[&ID];
    // Drawn for the closed sheet, and there only now.
    w.publish(ID, closed);
    w.turn();
    assert_eq!((w.geometry(ID), w.at()), (open, (CONVERSATION, 400)));
    w.go(WINDOW, 0);
    let window = w.geometry(ID);
    w.publish(ID, open);
    w.turn();
    assert_eq!(w.geometry(ID), window);
    w.go(CLOSED, 60);
    w.publish(ID, window);
    w.turn();
    assert_eq!(w.geometry(ID), closed);
    assert!(!w.d.on_desktop(ID));
}
/// The person may be in the middle of something. Its owner may ask all the
/// same, and what was begun ends as when a new window comes.
#[test]
fn it_opens_at_any_time() {
    let mut w = World::with_sheet();
    w.grab(1, (40, 14));
    w.go(RUNNER, 60);
    assert!(matches!(w.d.grab, Grab::None));
    let menu = |w: &mut World| {
        w.ask(1, ACTIVATE, 0);
        w.press(0x29, mods::SUPER);
        assert!(w.d.menu_open());
    };
    w.go(CLOSED, 0);
    menu(&mut w);
    w.go(RUNNER, 60);
    assert!(!w.d.menu_open() && w.d.focused(ID));
    // A key that is down belongs to the window that had it.
    w.go(CLOSED, 0);
    show_all(&mut w.d);
    w.events(&[(KEY, 4, 1)], false);
    assert_ne!(w.d.held, [0; 4]);
    w.go(RUNNER, 60);
    assert_eq!(w.d.held, [0; 4]);
    // And one that is down in the sheet does not reach the next window.
    show_all(&mut w.d);
    let s = w.d.scene.as_mut().unwrap();
    (s.x, s.y) = (900, 20);
    w.events(&[(KEY, 4, 1), DOWN], false);
    assert!(matches!(w.d.grab, Grab::Client(1)) && w.d.held != [0; 4]);
    w.go(CLOSED, 0);
    assert_eq!(w.d.held, [0; 4]);
    assert!(matches!(w.d.grab, Grab::None));
    // A drag in the sheet goes on while its height changes.
    w.go(RUNNER, 60);
    let s = w.d.scene.as_mut().unwrap();
    (s.x, s.y) = (900, 20);
    w.events(&[DOWN], false);
    assert!(matches!(w.d.grab, Grab::Client(1)));
    w.go(CONVERSATION, 300);
    assert!(matches!(w.d.grab, Grab::Client(1)));
    // A button that is down in a window is not down in the sheet.
    w.go(CLOSED, 0);
    w.grab(1, (100, 100));
    assert!(matches!(w.d.grab, Grab::Client(1)));
    w.go(RUNNER, 60);
    assert!(matches!(w.d.grab, Grab::None));
    // Only a screen that somebody else has is no time for it.
    w.d.state(state(2, false)).unwrap();
    let before = (w.others(), w.at());
    assert_eq!(w.try_go(CLOSED, 0), Err(UNAVAILABLE));
    assert_eq!((w.others(), w.at()), before);
    // Nor one that nobody could read a picture back from.
    let mut w = World::with_sheet();
    w.d.suspended = true;
    assert_eq!(w.try_go(RUNNER, 60), Err(UNAVAILABLE));
}
#[test]
fn the_room_goes_when_the_owner_dies() {
    {
        for (position, menu) in [(RUNNER, false), (CONVERSATION, true), (CLOSED, false)] {
            let mut w = World::with_sheet();
            let before = w.others();
            w.go(position, 500);
            let menu = menu.then(|| w.child(ID, POPUP, (50, 200)));
            if let Some(menu) = menu {
                w.picture(menu);
            }
            // What the hub does with a client that is gone, and then one turn.
            for id in menu.into_iter().chain([ID]) {
                w.d.retire_surface(id, 9);
                w.copies.remove(&id);
            }
            w.turn();
            assert_eq!((w.d.top(), w.others()), (0, before));
            assert_eq!(w.d.sheet_at(ID), None);
            assert!(w.d.front().is_some_and(|id| w.d.focused(id)));
            // The next one finds the place free.
            w.owner();
            w.go(RUNNER, 60);
            w.sheet_picture(1);
            assert_eq!(w.d.top(), 60);
        }
    }
}
/// `windowd` moves the sheet by itself too: by a key, a drag or the lock.
#[test]
fn a_move_by_windowd_reaches_the_owner() {
    let mut w = World::empty();
    let l = w.l.clone();
    assert_eq!(w.d.move_sheet(&l, RUNNER, 60), Err(UNAVAILABLE));
    let mut w = World::with_sheet();
    for (position, height) in [(RUNNER, 60), (CONVERSATION, 300), (WINDOW, 0), (CLOSED, 0)] {
        let g = w.d.move_sheet(&l, position, height).unwrap();
        w.turn();
        assert_eq!((w.copies[&ID], w.geometry(ID)), (g, g));
        assert_eq!(w.at(), (position, height));
    }
    // The height is kept for the next time.
    w.d.move_sheet(&l, RUNNER, 0).unwrap();
    assert_eq!(w.at(), (RUNNER, 300));
}
/// Painted by damage it is the same picture as painted whole.
#[test]
fn what_it_uncovers_is_painted() {
    let mut w = World::with_sheet();
    let size = (w.l.stride * w.l.height) as usize;
    let mut kept = vec![0; size];
    for (n, (position, height)) in [
        (RUNNER, 60),
        (CONVERSATION, 500),
        (RUNNER, 60),
        (CLOSED, 0),
        (WINDOW, 0),
        (CONVERSATION, 400),
        (CLOSED, 0),
    ]
    .into_iter()
    .enumerate()
    {
        w.go(position, height);
        w.sheet_picture(10 + n as u64);
        let frame = w.d.paint(&w.l, &mut kept).unwrap().unwrap();
        ack(&mut w.d, frame, true);
        let mut whole = vec![0; size];
        let scene = w.d.scene.unwrap();
        let all = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        scene.draw::<false>(
            &w.l,
            &mut whole,
            all,
            &w.d.store,
            #[cfg(feature = "desktop-tests")]
            &[],
        );
        assert!(kept == whole, "{position}");
        // The bar as it always is.
        assert!(whole[1050 * 1920..].iter().all(|p| *p == 0));
    }
}
/// The client of a sheet may still think that it is a window.
#[test]
fn the_sheet_has_no_shape_of_its_own() {
    let mut w = World::with_sheet();
    assert!(w.d.is_sheet(ID) && !w.d.is_sheet(1) && !w.d.is_sheet(77));
    w.go(RUNNER, 60);
    assert!(w.d.is_sheet(ID));
    // The shape that it gets as a window comes back with the window.
    w.go(WINDOW, 0);
    assert!(!w.d.is_sheet(ID));
    let whole = w.copies[&ID];
    let mut round = whole;
    round.mask = crate::state::Mask::tray(whole.content.w, whole.content.h, 8);
    assert_ne!(round.mask, whole.mask);
    let round = w.d.placement_with(ID, Some(round)).unwrap_or(round);
    w.tell(ID, round);
    // The second time its form as a window is known from the start.
    for _ in 0..2 {
        w.go(RUNNER, 60);
        assert_eq!(w.geometry(ID).mask, Default::default());
        w.go(WINDOW, 0);
        assert_eq!(w.geometry(ID), round);
    }
    let whole = w.d.placement_with(ID, Some(whole)).unwrap_or(whole);
    w.tell(ID, whole);
    let mut g = w.copies[&ID];
    g.bare = true;
    let g = w.d.placement_with(ID, Some(g)).unwrap_or(g);
    w.tell(ID, g);
    w.go(RUNNER, 60);
    w.go(WINDOW, 0);
    assert_eq!(w.geometry(ID), g);
}
#[test]
fn a_shape_from_before_the_first_picture_is_kept() {
    let mut w = World::new();
    w.owner();
    w.go(CLOSED, 60);
    w.go(WINDOW, 0);
    w.copies.get_mut(&ID).unwrap().bare = true;
    let g = w.copies[&ID];
    w.go(RUNNER, 60);
    w.sheet_picture(1);
    w.go(WINDOW, 0);
    assert_eq!(w.geometry(ID).bare, g.bare);
    assert_eq!(w.geometry(ID).content, g.content);
}
#[test]
fn only_a_new_window_form_looks_for_a_free_place() {
    let mut w = World::new();
    assert!(w.d.looks_for_place(77));
    w.owner();
    // Fullscreen before the first picture is no place to come back to.
    let mut full = w.asked(ID);
    full.geometry.mode = FULLSCREEN;
    let asked = w.d.ask_role(&w.l, place(), 7, &role(CLOSED, 60), full);
    assert_eq!(asked, Err(UNAVAILABLE));
    w.go(CLOSED, 60);
    assert!(w.d.looks_for_place(ID));
    w.sheet_picture(1);
    w.go(WINDOW, 0);
    w.go(CLOSED, 0);
    assert!(!w.d.looks_for_place(ID));
}
/// A second start of a program brings its window to the front. The sheet moves
/// only by its own requests.
#[test]
fn a_second_start_does_not_move_it() {
    let mut w = World::with_sheet();
    for position in [CLOSED, RUNNER] {
        w.go(position, 60);
        let before = (w.others(), w.at(), w.geometry(ID), w.d.front());
        let l = w.l.clone();
        assert!(w.d.reopen_bound(&l, 7, ID).is_err());
        w.turn();
        assert_eq!((w.others(), w.at(), w.geometry(ID), w.d.front()), before);
    }
    w.go(WINDOW, 0);
    w.ask(1, ACTIVATE, 0);
    let l = w.l.clone();
    w.d.reopen_bound(&l, 7, ID).unwrap();
    assert!(w.d.focused(ID));
}
/// It draws its first picture for the full desktop, as it knows no other size yet. In the same turn it
/// gets a smaller one, before a frame can be painted. So `Client::configure` drops that picture and
/// `FrameDone` comes with the next one. A program that draws only once never gets it.
#[test]
fn a_new_window_gets_its_smaller_size_before_a_frame_has_its_picture() {
    // As on the screen of `kokoro-check`, which waits for this size.
    let first = Geometry::new((1280, 770), 330, 230).unwrap();
    let new = |open: bool| {
        let mut w = World::on(1280, 800);
        w.owner();
        w.go(CLOSED, 65);
        w.sheet_picture(1);
        if open {
            w.go(RUNNER, 65);
            w.sheet_picture(2);
        }
        w.resizes.clear();
        let mut g = first;
        g.policy = true;
        w.d.cascade(&w.l, &mut g);
        w.copies.insert(1, g);
        w.publish(1, g);
        w.d.reflow(&w.l);
        w
    };
    // What the client hears in the turn of its first picture. Nothing was painted yet.
    assert_eq!(new(false).d.placement(1), None);
    let mut w = new(true);
    let g = w.d.placement(1).unwrap();
    assert_eq!((g.content.w, g.content.h), (330, 208));
    assert!(w.d.contribution(1, 1).is_none());
    // Only once. With the picture for that size nothing changes any more.
    w.tell(1, g);
    w.picture(1);
    assert_eq!(w.d.placement(1), None);
    assert_eq!(w.resizes, [(1, 330, 208, NORMAL)]);
}
