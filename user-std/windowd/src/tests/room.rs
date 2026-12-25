//! Room at the top. `World` does what the hub does with a desk: each step ends
//! with `reflow`, and a client hears of a new place afterwards.
use super::*;
use crate::{
    budget,
    family::attach,
    observe::Grants,
    restore::Saved,
    state::{Geometry, Image},
};
use std::collections::BTreeMap;
use sumi_proto::{
    input::{BUTTON, REL},
    screen::{Rect, mods},
    window::{
        admission::Component,
        desktop::{
            self, ACTIVATE, GEOMETRY, MINIMIZED, MOVE_TO, Manage, OVERLAY, PANEL, Role, SET_RECT,
            SET_STATE, SWITCH, TRAY,
        },
        *,
    },
};
mod sheet;
mod start;
mod turn;
const BAR: u32 = 30;
const PANEL_ID: u64 = 1000;
const DOWN: (u16, u16, i32) = (BUTTON, 1, 1);
const UP: (u16, u16, i32) = (BUTTON, 1, 0);

struct World {
    d: Desk,
    l: AttachedDesktop,
    /// What each client was told.
    copies: BTreeMap<u64, Geometry>,
    /// Who got a new size, and which.
    resizes: Vec<(u64, u32, u32, u8)>,
    /// Each turn ends with a frame.
    shows: bool,
}
fn grants() -> Grants {
    Grants {
        fields: GEOMETRY,
        operations: u16::MAX,
        ..Default::default()
    }
}
fn frame(x: u32, y: u32, w: u32, h: u32) -> Geometry {
    let mut g = Geometry::new((1920, 1080), w - 8, h - 32).unwrap();
    g.content = Rect {
        x: x + 4,
        y: y + 28,
        w: w - 8,
        h: h - 32,
    };
    g.policy = true;
    g
}
impl World {
    fn empty() -> Self {
        Self::on(1920, 1080)
    }
    /// A desktop of this size with the bar and no window.
    fn on(width: u32, height: u32) -> Self {
        let l = AttachedDesktop {
            width,
            height,
            stride: width,
            ..layout()
        };
        let mut d = Desk::default();
        d.state(state(1, true)).unwrap();
        let mut w = Self {
            d,
            l,
            copies: BTreeMap::new(),
            resizes: vec![],
            shows: true,
        };
        w.bar(true);
        w
    }
    /// Odd sizes on three desktops: maximised, snapped, fullscreen, minimised,
    /// at an edge, and lower than what is left.
    fn new() -> Self {
        let mut w = Self::empty();
        w.open(1, frame(101, 87, 703, 481));
        w.open(2, frame(3, 901, 333, 149));
        w.open(3, frame(777, 0, 801, 1050));
        w.open(4, frame(500, 333, 611, 407));
        w.set(4, MAXIMIZED);
        w.open(5, frame(600, 213, 555, 555));
        w.set(5, SNAP_LEFT);
        w.open(6, frame(900, 450, 411, 133));
        w.set(6, MINIMIZED);
        w.open(7, frame(41, 77, 613, 399));
        w.ask(7, MOVE_TO, 2);
        w.open(8, frame(1003, 503, 311, 547));
        w.set(8, SNAP_RIGHT);
        w.ask(8, MOVE_TO, 2);
        w.open(9, frame(1201, 303, 555, 333));
        w.set(9, FULLSCREEN);
        w.ask(9, MOVE_TO, 3);
        w.open(10, frame(0, 918, 1920, 132));
        w.resizes.clear();
        w
    }
    /// The end of a turn of the hub.
    fn turn(&mut self) {
        self.d.reflow(&self.l);
        let ids: Vec<u64> = self.copies.keys().copied().collect();
        for id in ids {
            if let Some(g) = self.d.placement(id) {
                self.tell(id, g);
            }
        }
        if self.shows {
            settle(&mut self.d);
        }
    }
    fn tell(&mut self, id: u64, g: Geometry) {
        let old = self.copies.insert(id, g).unwrap();
        let c = g.content;
        if (old.content.w, old.content.h, old.mode) != (c.w, c.h, g.mode) {
            self.resizes.push((id, c.w, c.h, g.mode));
        }
    }
    /// As the client draws it: in the size that it was told.
    fn picture(&mut self, id: u64) {
        let g = self.copies[&id];
        self.publish(id, g);
        self.turn();
    }
    fn publish(&mut self, surface: u64, geometry: Geometry) {
        let image = Image {
            surface,
            commit: 1,
            geometry,
        };
        let c = geometry.content;
        self.d
            .publish(&self.l, image, "w", vec![0; (c.w * c.h) as usize])
            .unwrap();
    }
    fn open(&mut self, id: u64, g: Geometry) {
        self.copies.insert(id, g);
        self.picture(id);
    }
    fn child(&mut self, id: u64, role: u8, (y, height): (u32, u32)) -> u64 {
        let q = CreateChild {
            parent: id,
            role,
            modal: false,
            x: 20,
            y,
            width: 240,
            height,
            title: "child".into(),
        };
        let screen = (self.l.width, self.l.height);
        let (child, g) = attach(id, self.copies[&id], 1, &q, screen).unwrap();
        self.d.child_made(child, y);
        self.copies.insert(child, g);
        child
    }
    fn bar(&mut self, on: bool) {
        if on {
            let screen = (self.l.width, self.l.height);
            let g = budget::initial(Component::Panel, screen, (160, BAR)).unwrap();
            self.publish(PANEL_ID, g);
        } else {
            self.d.detach_role(PANEL_ID);
        }
        self.turn();
    }
    fn room(&mut self, height: u32) -> u32 {
        let got = self.d.reserve_top(&self.l, height);
        self.turn();
        got
    }
    fn try_ask(&mut self, q: Manage) -> Result<(), Status> {
        let done = self.d.manage(&self.l, grants(), 7, &q);
        self.turn();
        done
    }
    fn ask(&mut self, id: u64, operation: u8, value: u8) {
        self.try_ask(Manage {
            generation: 7,
            operation,
            value,
            target: id,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        })
        .unwrap();
    }
    fn set(&mut self, id: u64, state: u8) {
        self.ask(id, SET_STATE, state);
    }
    /// Each window comes to the front once, minimised or not.
    fn look_at_all(&mut self) {
        for id in self.copies.keys().copied().collect::<Vec<_>>() {
            if self.geometry(id).relative.is_none() {
                self.ask(id, ACTIVATE, 0);
            }
        }
    }
    fn desktop(&mut self, n: u8) {
        self.ask(0, SWITCH, n);
    }
    fn rect(&mut self, id: u64, (x, y, w, h): (u32, u32, u32, u32)) -> Result<(), Status> {
        self.try_ask(Manage {
            generation: 7,
            operation: SET_RECT,
            value: 0,
            target: id,
            x,
            y,
            w,
            h,
        })
    }
    fn geometry(&self, id: u64) -> Geometry {
        let scene = self.d.scene.as_ref().unwrap();
        self.d.spaces.layer(scene, id).unwrap().image.geometry
    }
    fn place(&self, id: u64) -> (u32, u32, u32, u32) {
        let r = self.geometry(id).outer();
        (r.x, r.y, r.w, r.h)
    }
    /// All that is kept of each window: its place and state now, and its record.
    fn all(&self) -> Vec<(u64, Geometry, Option<Saved>)> {
        self.copies
            .keys()
            .map(|&id| (id, self.geometry(id), self.d.saved(id)))
            .collect()
    }
    fn events(&mut self, events: &[(u16, u16, i32)], system: bool) {
        let mut b = batch(1, events);
        for e in &mut b.input.events {
            e.mods = if system { mods::SUPER } else { 0 };
        }
        for (id, r) in self.d.input(&self.l, &b) {
            if let Some(g) = r.geometry {
                self.tell(id, g);
            }
        }
    }
    /// Takes the window at this point of its frame. The button stays down.
    fn grab(&mut self, id: u64, (x, y): (u32, u32)) {
        self.d.raise(id);
        let r = self.geometry(id).outer();
        let s = self.d.scene.as_mut().unwrap();
        (s.x, s.y) = (r.x + x, r.y + y);
        self.events(&[DOWN], false);
    }
    fn drag(&mut self, id: u64, at: (u32, u32), (dx, dy): (i32, i32)) {
        self.grab(id, at);
        self.events(&[(REL, 0, dx), (REL, 1, dy), UP], false);
        self.turn();
    }
    fn title(&mut self, id: u64, by: (i32, i32)) {
        self.drag(id, (40, 14), by);
    }
    fn lower_edge(&mut self, id: u64, dy: i32) {
        let (_, _, w, h) = self.place(id);
        self.drag(id, (w / 2, h - 2), (0, dy));
    }
    fn upper_edge(&mut self, id: u64, dy: i32) {
        let (_, _, w, _) = self.place(id);
        self.drag(id, (w / 2, 2), (0, dy));
    }
}

/// Its window was minimised, or sent to another desktop, before it was drawn.
#[test]
fn a_dialog_that_is_drawn_too_late_waits_for_its_window() {
    for room in [0, 400] {
        for away in 0..3 {
            let mut w = World::new();
            w.ask(1, ACTIVATE, 0);
            let first = w.child(1, DIALOG, (50, 150));
            w.picture(first);
            let place = w.place(first);
            w.d.remove_surface(first);
            w.copies.remove(&first);
            let dialog = w.child(1, DIALOG, (50, 150));
            if away == 2 {
                w.ask(6, ACTIVATE, 0);
            }
            match away {
                0 => w.set(1, MINIMIZED),
                1 => w.ask(1, MOVE_TO, 2),
                _ => w.desktop(2),
            }
            w.room(room);
            // For the window in front nothing happens.
            let front = w.d.front();
            w.d.pointer.mode = RELATIVE;
            w.picture(dialog);
            assert!(!w.d.on_desktop(dialog) && !w.d.focused(dialog));
            assert_eq!((w.d.front(), w.d.pointer.mode), (front, RELATIVE));
            w.d.pointer.mode = FREE_POINTER;
            // Only its window brings it back, not a look at the desktops.
            w.desktop(2);
            assert_eq!(w.d.on_desktop(dialog), away == 1);
            w.desktop(1);
            assert_eq!(w.d.on_desktop(dialog), away == 2);
            if away == 2 {
                // As far back as its window is.
                let all = |w: &World| -> Vec<u64> {
                    let s = w.d.scene.as_ref().unwrap();
                    s.layers.iter().map(|l| l.image.surface).collect()
                };
                let at = |id| all(&w).iter().position(|i| *i == id).unwrap();
                assert_eq!(at(dialog), at(1) + 1);
                assert!(at(dialog) < at(6));
            }
            w.ask(1, ACTIVATE, 0);
            assert!(w.d.on_desktop(1) && w.d.on_desktop(dialog));
            assert!(w.geometry(dialog).content.y >= room);
            w.room(0);
            assert_eq!(
                (w.place(dialog), w.copies[&dialog]),
                (place, w.geometry(dialog))
            );
        }
    }
}
/// Places, records and messages after a day at a desktop that has a bar. The
/// numbers are from a `windowd` that knew no room at the top.
#[test]
fn without_room_all_is_as_it_was() {
    let mut w = World::new();
    let line = |w: &World| -> Vec<_> {
        let of = |&id| {
            let r = w.d.saved(id).unwrap().normal;
            (id, w.place(id), (r.x, r.y, r.w, r.h))
        };
        w.copies.keys().map(of).collect()
    };
    w.rect(1, (10, 20, 500, 400)).unwrap();
    w.title(1, (33, -90));
    w.lower_edge(1, 77);
    w.upper_edge(3, 111);
    w.set(3, SNAP_RIGHT);
    w.picture(3);
    w.set(4, NORMAL);
    w.title(4, (-600, 77));
    w.set(2, FULLSCREEN);
    w.bar(false);
    w.set(5, NORMAL);
    w.title(5, (0, 900));
    w.bar(true);
    w.ask(6, ACTIVATE, 0);
    w.set(2, FULLSCREEN);
    w.desktop(2);
    w.set(7, MAXIMIZED);
    let mut g = frame(96, 80, 500, 300);
    w.d.cascade(&w.l, &mut g);
    w.open(11, g);
    let saved = w.d.saved(3).unwrap();
    restore(
        &mut w,
        12,
        Saved {
            desktop: 1,
            ..saved
        },
    );
    w.desktop(1);
    let places = [
        (1, (43, 0, 500, 477), (43, 0, 500, 477)),
        (2, (0, 0, 1920, 1080), (3, 901, 333, 149)),
        (3, (960, 0, 960, 1050), (777, 111, 801, 939)),
        (4, (0, 410, 611, 407), (0, 410, 611, 407)),
        (5, (600, 495, 555, 555), (600, 495, 555, 555)),
        (6, (900, 450, 411, 133), (900, 450, 411, 133)),
        (7, (0, 0, 1920, 1050), (41, 77, 613, 399)),
        (8, (960, 0, 960, 1050), (1003, 503, 311, 547)),
        (9, (0, 0, 1920, 1080), (1201, 303, 555, 333)),
        (10, (0, 918, 1920, 132), (0, 918, 1920, 132)),
        (11, (96, 80, 500, 300), (96, 80, 500, 300)),
        (12, (960, 0, 960, 1050), (777, 111, 801, 939)),
    ];
    assert_eq!(line(&w), places);
    let resizes = [
        (1, 492, 368, 1),
        (1, 492, 445, 1),
        (3, 793, 907, 1),
        (3, 952, 1018, 4),
        (4, 603, 375, 1),
        (2, 1920, 1080, 5),
        (3, 952, 1048, 4),
        (5, 952, 1048, 3),
        (5, 547, 523, 1),
        (3, 952, 1018, 4),
        (7, 1912, 1018, 2),
        (12, 952, 1018, 4),
    ];
    assert_eq!(w.resizes, resizes);
}
#[test]
fn ten_openings_change_nothing() {
    let mut w = World::new();
    let before = w.all();
    for n in 0..10 {
        for height in [222 + n, 511 + 13 * n, 845] {
            assert_eq!(w.room(height), height);
            assert_ne!(w.all(), before);
            let (_, y, _, h) = w.place(1);
            assert!(y >= height && y + h <= 1050);
            for id in [1, 2, 3, 4, 5, 10] {
                w.picture(id);
            }
        }
        assert_eq!(w.room(0), 0);
        assert_eq!(w.all(), before);
    }
    // Each client knows the place that it has.
    for id in [1, 2, 3, 4, 5, 10] {
        assert_eq!(w.copies[&id], w.geometry(id));
    }
}
#[test]
fn a_desktop_change_between_opening_and_closing() {
    let mut w = World::new();
    let before = w.all();
    w.room(600);
    w.desktop(2);
    w.room(0);
    w.desktop(3);
    w.desktop(1);
    assert_eq!(w.all(), before);
    // Open on another desktop, closed on the first.
    w.desktop(2);
    w.room(845);
    w.desktop(1);
    assert!(w.place(1).1 >= 845);
    w.room(0);
    w.desktop(2);
    w.desktop(1);
    assert_eq!(w.all(), before);
    // Another height each time.
    for (n, height) in [(2, 300), (3, 500), (1, 700), (2, 0), (3, 845), (1, 0)] {
        w.desktop(n);
        w.room(height);
    }
    for n in [2, 3, 1] {
        w.desktop(n);
    }
    assert_eq!(w.all(), before);
}
#[test]
fn minimised_with_room_and_restored_without() {
    let mut w = World::new();
    w.ask(6, ACTIVATE, 0);
    let before = w.all();
    w.room(700);
    w.set(1, MINIMIZED);
    w.room(0);
    w.ask(1, ACTIVATE, 0);
    // And the reverse.
    w.set(4, MINIMIZED);
    w.set(6, MINIMIZED);
    w.room(400);
    w.ask(4, ACTIVATE, 0);
    w.ask(6, ACTIVATE, 0);
    assert!(w.place(6).1 >= 400);
    assert_eq!(w.place(4), (0, 400, 1920, 650));
    w.room(0);
    assert_eq!(w.all(), before);
}
#[test]
fn the_bar_restarts_meanwhile() {
    let mut w = World::new();
    let before = w.all();
    w.room(845);
    w.bar(false);
    // It asked for 845, and there is as much with and without the bar.
    assert_eq!(w.d.top(), 845);
    assert_eq!(w.place(4), (0, 845, 1920, 235));
    w.bar(true);
    assert_eq!(w.place(4), (0, 845, 1920, 205));
    w.room(0);
    assert_eq!(w.all(), before);
    // Closed without the bar, and with windows elsewhere meanwhile.
    w.room(500);
    w.bar(false);
    w.desktop(2);
    w.room(0);
    w.bar(true);
    w.desktop(1);
    w.desktop(2);
    w.desktop(1);
    assert_eq!(w.all(), before);
    // More room than there is once the bar is back.
    w.bar(false);
    assert_eq!(w.room(2000), 875);
    w.bar(true);
    assert_eq!(w.d.top(), 845);
    w.room(0);
    assert_eq!(w.all(), before);
}
#[test]
fn maximised_and_snapped_windows_fill_what_is_left() {
    let mut w = World::new();
    w.room(601);
    assert_eq!(w.place(4), (0, 601, 1920, 449));
    assert_eq!(w.place(5), (0, 601, 960, 449));
    // One that is made so meanwhile, too.
    w.set(1, SNAP_RIGHT);
    assert_eq!(w.place(1), (960, 601, 960, 449));
    w.room(0);
    assert_eq!(w.place(1), (960, 0, 960, 1050));
}
#[test]
fn back_from_maximised_is_shrunk() {
    let mut w = World::new();
    let (place, record) = (w.place(1), w.d.saved(1));
    w.room(525);
    let shown = w.place(1);
    for mode in [MAXIMIZED, SNAP_LEFT, SNAP_RIGHT, FULLSCREEN] {
        w.set(1, mode);
        w.set(1, NORMAL);
        assert_eq!(w.place(1), shown);
        assert_eq!(w.d.saved(1), record);
    }
    // Maximised before, restored with room.
    w.room(0);
    w.set(1, MAXIMIZED);
    w.room(525);
    w.set(1, NORMAL);
    assert_eq!(w.place(1), shown);
    w.room(0);
    assert_eq!(w.place(1), place);
}
#[test]
fn a_window_moved_meanwhile_keeps_its_move() {
    let mut w = World::new();
    let (_, _, width, height) = w.place(1);
    w.room(525);
    let (x, y, ..) = w.place(1);
    w.title(1, (55, 40));
    assert_eq!((w.place(1).0, w.place(1).1), (x + 55, y + 40));
    w.room(0);
    let (now_x, now_y, w1, h1) = w.place(1);
    assert_eq!((now_x, w1, h1), (156, width, height));
    // The desktop is twice as high now, and so is the move.
    assert!((165..=169).contains(&now_y), "{now_y}");
    // The same with the pointer on a desktop that is left with the room open.
    w.room(525);
    w.title(1, (-10, 0));
    w.desktop(2);
    w.room(0);
    w.desktop(1);
    assert_eq!(w.place(1), (146, now_y, width, height));
}
#[test]
fn a_window_resized_meanwhile_keeps_its_size() {
    let mut w = World::new();
    w.room(525);
    let shown = w.place(1);
    w.lower_edge(1, 50);
    assert_eq!(w.place(1), (shown.0, shown.1, shown.2, shown.3 + 50));
    w.room(0);
    let now = w.place(1);
    assert_eq!((now.0, now.1, now.2), (101, 87, 703));
    assert!((576..=586).contains(&now.3), "{now:?}");
    // The upper edge. The lower one keeps its number.
    w.room(525);
    w.upper_edge(1, 20);
    w.room(0);
    let after = w.place(1);
    assert_eq!(after.1 + after.3, now.1 + now.3);
    assert!((117..=137).contains(&after.1), "{after:?}");
    // From maximised by a request: its numbers are those of what is shown.
    w.room(525);
    w.set(4, MAXIMIZED);
    w.rect(4, (0, 525, 700, 525)).unwrap();
    assert_eq!(w.place(4), (0, 525, 700, 525));
    w.room(0);
    assert_eq!(w.place(4), (0, 0, 700, 1050));
}
#[test]
fn a_moved_window_does_not_tremble() {
    let mut w = World::new();
    w.room(777);
    w.grab(1, (40, 14));
    let (x, y, _, h) = w.place(1);
    for step in 1..60 {
        w.events(&[(REL, 1, 1)], false);
        w.turn();
        assert_eq!(w.place(1).1, (y + step).min(1050 - h));
        assert_eq!(w.place(1).3, h);
    }
    w.events(&[UP], false);
    let left = w.place(1);
    assert_eq!(left.0, x);
    w.picture(1);
    w.desktop(2);
    w.desktop(1);
    w.set(1, MINIMIZED);
    w.ask(1, ACTIVATE, 0);
    assert_eq!(w.place(1), left);
    assert_eq!(w.room(777), 777);
    assert_eq!(w.place(1), left);
}
#[test]
fn a_window_opened_meanwhile_has_the_size_it_asked_for() {
    let mut w = World::empty();
    w.room(845);
    let mut g = frame(96, 80, 500, 300);
    w.d.cascade(&w.l, &mut g);
    w.open(1, g);
    assert_eq!(w.place(1), (96, 861, 500, 132));
    assert_eq!(w.copies[&1], w.geometry(1));
    // The pointer is on its title, as without room.
    assert_eq!(w.d.pointer(), (96 + 250, 861 + 12));
    // The next one goes beside it, although its place is in other numbers.
    let mut g = frame(96, 80, 500, 300);
    w.d.cascade(&w.l, &mut g);
    w.open(2, g);
    w.room(0);
    assert_eq!(w.place(1), (96, 80, 500, 300));
    assert_eq!(w.place(2), (128, 112, 500, 300));
}
/// What `appd` kept of a window, put on the screen as `client.rs` does it.
fn restore(w: &mut World, id: u64, saved: Saved) {
    let p = saved.seat(&w.l).unwrap();
    let g = p.geometry(frame(96, 80, 500, 300), false).unwrap();
    w.copies.insert(id, g);
    w.publish(id, g);
    w.d.restore_membership(id, p);
    w.turn();
}
#[test]
fn a_window_restored_meanwhile_keeps_its_saved_place() {
    let source = World::new();
    for height in [0, 555, 845] {
        for (id, _, saved) in source.all() {
            let mut w = World::empty();
            w.room(height);
            restore(&mut w, id, saved.unwrap());
            assert_eq!(w.d.saved(id), saved, "{id} with {height}");
            w.room(0);
            for n in 1..=3 {
                w.desktop(n);
            }
            assert_eq!(w.d.saved(id), saved, "{id} with {height}");
            assert_eq!(w.geometry(id), source.geometry(id));
        }
    }
}
#[test]
fn a_restored_window_stays_above_the_bar() {
    // Its place is from a desktop without a bar.
    let mut w = World::empty();
    w.bar(false);
    w.open(1, frame(300, 700, 500, 380));
    let saved = w.d.saved(1).unwrap();
    for height in [0, 600] {
        let mut w = World::empty();
        w.room(height);
        restore(&mut w, 1, saved);
        let (_, y, _, h) = w.place(1);
        assert_eq!(y + h, 1050);
        assert_eq!(w.copies[&1], w.geometry(1));
        w.room(0);
        assert_eq!(w.place(1), (300, 670, 500, 380));
        // Restored to another desktop, it is moved once it comes to the front.
        let mut w = World::empty();
        w.room(height);
        restore(
            &mut w,
            1,
            Saved {
                desktop: 2,
                ..saved
            },
        );
        assert_eq!(w.resizes, []);
        w.desktop(2);
        w.room(0);
        assert_eq!(w.place(1), (300, 670, 500, 380));
    }
}
#[test]
fn back_from_maximised_is_above_the_bar() {
    let mut w = World::empty();
    w.bar(false);
    w.open(1, frame(300, 700, 500, 380));
    w.set(1, MAXIMIZED);
    w.bar(true);
    w.set(1, NORMAL);
    assert_eq!(w.place(1), (300, 670, 500, 380));
}
#[test]
fn several_changes_in_one_turn_add_up() {
    let ask = |w: &mut World, operation, value, (x, y, width, h)| {
        let q = Manage {
            generation: 7,
            operation,
            value,
            target: if operation == SWITCH { 0 } else { 1 },
            x,
            y,
            w: width,
            h,
        };
        w.d.manage(&w.l, grants(), 7, &q).unwrap();
    };
    let g = frame(300, 200, 500, 380);
    // A first picture, and two states before the window had a place in the room.
    let mut w = World::empty();
    w.room(600);
    w.copies.insert(1, g);
    w.publish(1, g);
    ask(&mut w, SET_STATE, MAXIMIZED, (0, 0, 0, 0));
    ask(&mut w, SET_STATE, NORMAL, (0, 0, 0, 0));
    w.turn();
    assert!(w.place(1).1 >= 600);
    w.room(0);
    assert_eq!(w.place(1), (300, 200, 500, 380));
    // A window comes to the front in its new place, not one step later.
    let mut w = World::empty();
    w.open(1, g);
    w.desktop(2);
    w.room(600);
    ask(&mut w, SWITCH, 1, (0, 0, 0, 0));
    assert!(w.place(1).1 >= 600);
    // The client is told where the window is, not where it was asked to be.
    let mut w = World::empty();
    w.open(1, g);
    ask(&mut w, SET_RECT, 0, (40, 50, 600, 300));
    w.d.reserve_top(&w.l, 600);
    let shown = w.geometry(1);
    assert!(shown.content.y >= 600);
    assert_eq!(w.d.placement(1), Some(shown));
    assert_eq!(w.d.placement(1), None);
}
#[test]
fn a_late_picture_moves_nothing() {
    let mut w = World::new();
    let old: Vec<_> = w.copies.clone().into_iter().collect();
    w.d.reserve_top(&w.l, 640);
    let shown = w.all();
    for &(id, g) in &old {
        w.publish(id, g);
        // Its content is there, in its old size.
        let scene = w.d.scene.as_ref().unwrap();
        let layer = w.d.spaces.layer(scene, id).unwrap();
        assert_eq!(layer.source, (g.content.w, g.content.h));
    }
    assert_eq!(w.all(), shown);
    w.turn();
    assert_eq!(w.all(), shown);
    // The frame is as the picture was drawn for it.
    let mut g = w.copies[&1];
    let content = g.content;
    g.bare = true;
    w.publish(1, g);
    assert!(w.geometry(1).bare);
    assert_eq!(w.geometry(1).content.w, content.w);
}
#[test]
fn saved_places_are_those_of_the_full_desktop() {
    let mut w = World::new();
    let records = |w: &World| -> Vec<_> { w.copies.keys().map(|&id| w.d.saved(id)).collect() };
    let before = records(&w);
    for height in [1, 500, 845] {
        w.room(height);
        assert_eq!(records(&w), before);
    }
    // Asking does not change the window.
    w.title(1, (5, 5));
    let place = w.geometry(1);
    assert_eq!(w.d.saved(1), w.d.saved(1));
    assert_eq!(w.geometry(1), place);
    let moved = w.d.saved(1).unwrap().normal;
    w.room(0);
    assert_eq!(w.place(1).1, moved.y as u32);
}
#[test]
fn the_desktop_keeps_205_pixels() {
    let mut w = World::new();
    assert_eq!(w.room(u32::MAX), 845);
    assert_eq!(w.place(4), (0, 845, 1920, 205));
    // A desktop that has less than that gives nothing.
    let mut d = Desk::default();
    let l = AttachedDesktop {
        width: 640,
        height: 200,
        stride: 640,
        ..layout()
    };
    assert_eq!(d.reserve_top(&l, 100), 0);
}
#[test]
fn a_fullscreen_window_is_left_alone() {
    let mut w = World::new();
    let before = w.all();
    w.desktop(3);
    let place = w.geometry(9);
    w.resizes.clear();
    w.room(700);
    assert_eq!(w.geometry(9), place);
    assert!(w.resizes.is_empty());
    // Out of it with room, and in again.
    w.d.request_fullscreen(&w.l, 9, false).unwrap();
    assert_eq!(w.geometry(9).mode, NORMAL);
    assert!(w.place(9).1 >= 700);
    w.d.request_fullscreen(&w.l, 9, true).unwrap();
    assert_eq!(w.geometry(9), place);
    w.room(0);
    w.desktop(1);
    assert_eq!(w.all(), before);
}
#[test]
fn a_window_without_the_policy_keeps_its_place() {
    let mut w = World::empty();
    let mut g = frame(100, 50, 400, 300);
    g.policy = false;
    w.open(1, g);
    w.room(600);
    assert_eq!(w.place(1), (100, 50, 400, 300));
    // It can be taken down from there, and does not jump.
    w.title(1, (0, 10));
    assert_eq!(w.place(1), (100, 60, 400, 300));
    w.room(0);
    assert_eq!(w.place(1), (100, 60, 400, 300));
    // Its move is taken as it is, and this one may lie under the bar.
    w.room(600);
    w.title(1, (0, 720));
    w.room(300);
    let kept = w.d.saved(1).unwrap().normal;
    assert_eq!((kept.x, kept.y, kept.w, kept.h), (100, 780, 400, 300));
    w.room(0);
    assert_eq!(w.place(1), (100, 780, 400, 300));
}
#[test]
fn a_hidden_window_gets_no_resize() {
    let mut w = World::new();
    w.room(500);
    let told = |w: &World, id| w.resizes.iter().filter(|r| r.0 == id).count();
    // Minimised, and on other desktops.
    for id in 6..=9 {
        assert_eq!(told(&w, id), 0);
    }
    for id in [1, 3, 4, 5] {
        assert_eq!(told(&w, id), 1);
    }
    w.desktop(2);
    assert_eq!((told(&w, 7), told(&w, 8)), (1, 1));
    w.desktop(1);
    w.room(0);
    assert_eq!((told(&w, 7), told(&w, 8)), (1, 1));
    // One that is restored to where nobody sees it.
    let saved = World::new().d.saved(7).unwrap();
    let mut w = World::empty();
    w.room(500);
    restore(&mut w, 7, saved);
    assert_eq!(w.resizes, []);
}
#[test]
fn a_drag_stops_at_the_room() {
    let mut w = World::new();
    w.room(600);
    let (.., h) = w.place(1);
    w.title(1, (0, -900));
    assert_eq!((w.place(1).1, w.place(1).3), (600, h));
    w.title(1, (0, 100));
    // The upper edge stops, and the lower one stays.
    let low = w.place(1).1 + h;
    w.upper_edge(1, -900);
    assert_eq!((w.place(1).1, w.place(1).3), (600, low - 600));
    // So does a request.
    assert_eq!(w.rect(1, (0, 599, 400, 200)), Err(BAD_MESSAGE));
    w.rect(1, (0, 600, 400, 200)).unwrap();
    assert_eq!(w.place(1), (0, 600, 400, 200));
    assert_eq!(w.copies[&1], w.geometry(1));
}
#[test]
fn a_drag_stops_at_the_bar() {
    for height in [0, 500] {
        let mut w = World::new();
        w.room(height);
        let (.., h) = w.place(1);
        // At each moment, not only at the end of the turn.
        w.grab(1, (40, 14));
        w.events(&[(REL, 1, 2000)], false);
        assert_eq!((w.place(1).1, w.place(1).3), (1050 - h, h));
        // And up again from the point where it was taken.
        w.events(&[(REL, 1, -1080), (REL, 1, 2000), UP], false);
        w.turn();
        assert_eq!((w.place(1).1, w.place(1).3), (1050 - h, h));
        w.title(1, (0, -100));
        let (_, y, ..) = w.place(1);
        w.lower_edge(1, 900);
        assert_eq!((w.place(1).1, w.place(1).3), (y, 1050 - y));
        // With Super and the right button too.
        w.lower_edge(1, -60);
        w.d.scene.as_mut().unwrap().y = y + 60;
        w.events(&[(BUTTON, 2, 1), (REL, 1, 900), (BUTTON, 2, 0)], true);
        assert_eq!((w.place(1).1, w.place(1).3), (y, 1050 - y));
    }
}
#[test]
fn opening_ends_a_frame_drag() {
    let mut w = World::new();
    let before = w.all();
    w.grab(1, (40, 14));
    w.room(500);
    let shown = w.place(1);
    w.events(&[(REL, 1, 30), (REL, 0, 30), UP], false);
    w.turn();
    assert_eq!(w.place(1), shown);
    w.grab(1, (40, 14));
    w.room(0);
    w.events(&[(REL, 1, 30), UP], false);
    w.turn();
    assert_eq!(w.all(), before);
    // The same room again is no change.
    w.grab(1, (40, 14));
    w.room(0);
    w.events(&[(REL, 1, 30), UP], false);
    assert_eq!(w.place(1).1, 87 + 30);
}
#[test]
fn the_bar_ends_a_frame_drag_only_with_room() {
    // It goes, comes back, and gets another height.
    let steps: [fn(&mut World); 3] = [
        |w| w.bar(false),
        |w| w.bar(true),
        |w| {
            let mut g = w.geometry(PANEL_ID);
            g.content.y -= 20;
            g.content.h += 20;
            w.d.apply_shape(PANEL_ID, g);
            w.turn();
        },
    ];
    for height in [0, 500] {
        let mut w = World::new();
        w.room(height);
        for (n, step) in steps.iter().enumerate() {
            w.grab(1, (40, 14));
            step(&mut w);
            let (x, ..) = w.place(1);
            w.events(&[(REL, 0, 30), UP], false);
            w.turn();
            let by = if height == 0 { 30 } else { 0 };
            assert_eq!(w.place(1).0, x + by, "{n} with {height}");
        }
    }
}
#[test]
fn a_dialog_goes_with_its_window_and_back() {
    for role in [DIALOG, HELPER] {
        let mut w = World::empty();
        w.open(1, frame(200, 400, 700, 500));
        let child = w.child(1, role, (50, 150));
        w.picture(child);
        let before = w.all();
        w.room(525);
        let (_, parent, ..) = w.place(1);
        let (x, y, width, h) = w.place(child);
        assert_eq!((x, width, h), (220, 248, 182));
        assert_eq!(y, parent + 50);
        assert_eq!(w.copies[&child], w.geometry(child));
        w.room(0);
        assert_eq!(w.all(), before);
        // Its window is moved, it is not.
        w.room(525);
        w.title(1, (0, 9));
        w.room(0);
        assert_eq!(w.place(child), (220, 450, 248, 182));
        // It is moved itself.
        let (_, parent, ..) = w.place(1);
        w.room(525);
        w.title(child, (7, 11));
        let distance = w.place(child).1 - w.place(1).1;
        w.room(0);
        assert_eq!(w.place(child), (227, parent + distance, 248, 182));
        // Through another desktop, and with a window that fills the desktop.
        let before = w.all();
        w.room(300);
        w.desktop(2);
        w.room(0);
        w.desktop(1);
        assert_eq!(w.all(), before);
        w.set(1, MAXIMIZED);
        let before = w.all();
        w.room(525);
        w.room(0);
        assert_eq!(w.all(), before);
    }
}
#[test]
fn a_dialog_that_is_too_high_ends_at_the_lower_edge() {
    let mut w = World::empty();
    w.open(1, frame(200, 400, 700, 500));
    let child = w.child(1, DIALOG, (50, 300));
    w.picture(child);
    let before = w.all();
    w.room(845);
    // It lies over the room, and keeps its size.
    assert_eq!(w.place(child), (220, 1050 - 332, 248, 332));
    w.room(0);
    assert_eq!(w.all(), before);
    // It gets no further into the room, and is not thrown out of it.
    w.room(845);
    w.title(child, (0, -3));
    assert_eq!(w.place(child).1, 1050 - 332);
    // A small move of it is a small move.
    w.title(child, (0, 3));
    assert_eq!(w.place(child).1, 1050 - 332 + 3);
    w.room(0);
    assert_eq!(w.place(child).1, 450 + 3);
}
#[test]
fn a_dialog_of_a_window_that_was_moved_belongs_to_its_new_place() {
    let mut w = World::empty();
    w.open(1, frame(200, 400, 700, 500));
    w.room(525);
    w.title(1, (0, 30));
    let child = w.child(1, DIALOG, (50, 150));
    w.picture(child);
    assert_eq!(w.place(child).1, w.place(1).1 + 50);
    w.room(0);
    assert!(w.place(1).1 > 430);
    assert_eq!(w.place(child).1, w.place(1).1 + 50);
}
#[test]
fn a_dialog_opened_meanwhile_belongs_to_its_window() {
    // Asked for with one room, and first drawn in another.
    for (asked, drawn) in [(0, 0), (525, 525), (525, 0), (0, 525), (300, 700)] {
        let mut w = World::empty();
        w.open(1, frame(200, 400, 700, 500));
        w.room(asked);
        let child = w.child(1, DIALOG, (50, 150));
        w.room(drawn);
        w.picture(child);
        let (.., h) = w.place(child);
        let wanted = (w.place(1).1 + 50).min(1050 - h);
        assert_eq!(w.place(child).1, wanted, "{asked} {drawn}");
        assert_eq!(w.copies[&child], w.geometry(child));
        w.room(0);
        assert_eq!(w.place(child), (220, 450, 248, 182), "{asked} {drawn}");
    }
}
#[test]
fn a_pop_up_is_dismissed() {
    for role in [POPUP, TOOLTIP] {
        let mut w = World::empty();
        w.open(1, frame(200, 400, 700, 500));
        let child = w.child(1, role, (50, 150));
        w.picture(child);
        assert!(!w.d.take_dismissed(child));
        // The bar alone moves no window.
        w.bar(false);
        w.bar(true);
        assert!(!w.d.take_dismissed(child));
        w.room(400);
        assert!(w.d.take_dismissed(child));
        assert!(!w.d.take_dismissed(1));
        w.d.remove_surface(child);
        w.copies.remove(&child);
        // One in the present room stays until that changes.
        let child = w.child(1, role, (50, 150));
        w.picture(child);
        assert_eq!(w.place(child).1, w.place(1).1 + 28 + 50);
        assert!(!w.d.take_dismissed(child));
        w.room(0);
        assert!(w.d.take_dismissed(child));
        w.d.remove_surface(child);
        w.copies.remove(&child);
        // One that was asked for before the change, and drawn after it.
        let child = w.child(1, role, (50, 150));
        w.room(400);
        w.picture(child);
        assert!(w.d.take_dismissed(child));
        w.d.remove_surface(child);
        w.copies.remove(&child);
        // One that goes in the same turn leaves nothing behind.
        let child = w.child(1, role, (50, 150));
        w.picture(child);
        w.d.reserve_top(&w.l, 200);
        w.d.remove_surface(child);
        assert!(!w.d.take_dismissed(child));
    }
}
#[test]
fn a_dialog_stays_no_pop_up() {
    let mut w = World::empty();
    w.open(1, frame(200, 400, 700, 500));
    let child = w.child(1, DIALOG, (50, 150));
    w.picture(child);
    w.room(400);
    assert!(!w.d.take_dismissed(child));
}
#[test]
fn a_role_still_gets_its_place_from_its_shape() {
    let mut w = World::new();
    let screen = (1920, 1080);
    w.room(300);
    let rights = |c| budget::grants(c);
    let role = |w: &World, c, g: Geometry, role, x, y| {
        let q = Role {
            generation: 7,
            role,
            x,
            y,
        };
        w.d.role(&w.l, rights(c), 7, &q, g).unwrap()
    };
    // The tray moves to the left of the clock and hides its empty columns.
    let tray = budget::initial(Component::Tray, screen, (160, BAR)).unwrap();
    w.open(41, tray);
    let moved = role(&w, Component::Tray, tray, TRAY, 212, 100);
    assert_ne!(moved.content, tray.content);
    w.d.apply_shape(41, moved);
    assert_eq!(w.geometry(41), moved);
    // The panel gets its height, and the windows make place for it.
    let panel = role(
        &w,
        Component::Panel,
        w.geometry(PANEL_ID),
        PANEL,
        0,
        BAR + 20,
    );
    w.d.apply_shape(PANEL_ID, panel);
    w.turn();
    assert_eq!(w.geometry(PANEL_ID), panel);
    assert_eq!(w.place(4), (0, 300, 1920, 730));
    // The launcher fits its height to its rows.
    let launcher = budget::initial(Component::Launcher, screen, (500, 320)).unwrap();
    w.open(42, launcher);
    let fits = role(
        &w,
        Component::Launcher,
        launcher,
        OVERLAY,
        desktop::chooser::FIT_HEIGHT,
        110,
    );
    assert_ne!(fits, launcher);
    w.d.apply_shape(42, fits);
    w.turn();
    assert_eq!(w.geometry(42), fits);
    // Their pictures leave them there.
    w.publish(42, fits);
    assert_eq!(w.geometry(42), fits);
}
#[test]
fn a_new_shape_changes_the_frame_and_no_place() {
    let shape = |bare, whole| SetShape {
        whole,
        bare,
        regions: if whole {
            vec![]
        } else {
            vec![Rect {
                x: 0,
                y: 0,
                w: 90,
                h: 90,
            }]
        },
    };
    for height in [0, 500] {
        let mut w = World::empty();
        w.open(1, frame(200, 400, 700, 500));
        let before = w.geometry(1);
        w.room(height);
        let send = |w: &mut World, q: &SetShape| {
            let mut g = w.copies[&1];
            g.shape(q, (1920, 1080)).unwrap();
            w.copies.insert(1, g);
            w.d.apply_shape(1, g);
            w.turn();
        };
        // Only another outline.
        let shown = w.geometry(1);
        send(&mut w, &shape(false, false));
        assert_eq!(w.geometry(1).content, shown.content);
        assert_ne!(w.geometry(1).mask, shown.mask);
        send(&mut w, &shape(true, true));
        assert!(w.geometry(1).bare);
        assert!(w.geometry(1).content.y >= height);
        assert_eq!(w.copies[&1], w.geometry(1));
        send(&mut w, &shape(false, true));
        w.room(0);
        assert_eq!(w.geometry(1), before);
        // Without a frame at the very top. The frame needs its place back.
        w.rect(1, (200, 0, 700, 500)).unwrap();
        send(&mut w, &shape(true, true));
        w.rect(1, (200, 0, 700, 500)).unwrap();
        w.room(height);
        send(&mut w, &shape(false, true));
        assert!(w.place(1).1 >= height);
        w.room(0);
        assert_eq!(w.place(1), (196, 0, 708, 532));
    }
}

fn send_shape(w: &mut World, bare: bool) -> Option<Geometry> {
    let mut g = w.copies[&1];
    let q = SetShape {
        whole: true,
        bare,
        regions: vec![],
    };
    g.shape(&q, (1920, 1080)).unwrap();
    // As `Client::step` does it.
    let placed = w.d.placement_with(1, Some(g));
    w.copies.insert(1, placed.unwrap_or(g));
    placed
}
#[test]
fn a_shape_reaches_a_parked_window() {
    for (height, minimised) in [(0, false), (0, true), (500, false), (500, true)] {
        let mut w = World::empty();
        w.open(1, frame(200, 400, 700, 500));
        if minimised {
            w.set(1, MINIMIZED);
        } else {
            w.desktop(2);
        }
        send_shape(&mut w, true);
        assert!(!w.d.on_desktop(1));
        w.room(height);
        w.ask(1, ACTIVATE, 0);
        let g = w.geometry(1);
        assert!(g.bare && w.d.on_desktop(1));
        assert_eq!(w.copies[&1], g);
        w.room(0);
        // The content is where it was, and the frame is gone.
        assert_eq!(w.place(1), (204, 428, 692, 468));
    }
}
#[test]
fn a_shape_and_a_new_place_in_one_turn_both_count() {
    // More room between the message of the client and its answer.
    let mut w = World::empty();
    w.open(1, frame(200, 400, 700, 500));
    w.d.reserve_top(&w.l, 500);
    let g = send_shape(&mut w, true).unwrap();
    assert!(g.bare && g.content.y >= 500);
    assert_eq!(g, w.geometry(1));
    // Another place that was asked for.
    let mut w = World::empty();
    w.open(1, frame(200, 400, 700, 500));
    let q = Manage {
        generation: 7,
        operation: SET_RECT,
        value: 0,
        target: 1,
        x: 40,
        y: 50,
        w: 600,
        h: 300,
    };
    w.d.manage(&w.l, grants(), 7, &q).unwrap();
    let g = send_shape(&mut w, true).unwrap();
    assert!(g.bare);
    assert_eq!(w.place(1), (44, 78, 592, 268));
    assert_eq!(g, w.geometry(1));
    // Another state. The shape does not take it back.
    let mut w = World::empty();
    w.open(1, frame(200, 400, 700, 500));
    let q = Manage {
        operation: SET_STATE,
        value: MAXIMIZED,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        ..q
    };
    w.d.manage(&w.l, grants(), 7, &q).unwrap();
    let g = send_shape(&mut w, true).unwrap();
    assert!(g.bare && g.mode == MAXIMIZED);
    assert_eq!(w.place(1), (0, 0, 1920, 1050));
    w.set(1, NORMAL);
    assert_eq!(w.place(1), (204, 428, 692, 468));
}
#[test]
fn a_low_window_with_a_new_frame_stays_above_the_bar() {
    for height in [0, 500] {
        let mut w = World::empty();
        w.open(1, frame(200, 400, 700, 500));
        send_shape(&mut w, true);
        w.rect(1, (200, 650, 700, 400)).unwrap();
        w.room(height);
        send_shape(&mut w, false);
        assert_eq!(w.d.saved(1).unwrap().normal.y, 618);
        w.room(0);
        assert_eq!(w.place(1), (196, 618, 708, 432));
    }
}

fn random(seed: &mut u64, below: u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 20) as u32 % below
}
/// A step that gives no window a new place, on each of these desks. `next` is
/// the number of the next window, or 0 if there shall be no new ones.
fn step(worlds: &mut [World; 2], seed: &mut u64, next: &mut u64) {
    let ids: Vec<u64> = worlds[0].copies.keys().copied().collect();
    let id = ids[random(seed, ids.len() as u32) as usize];
    let n = 1 + random(seed, 3) as u8;
    let what = random(seed, 13);
    let front = worlds[0].d.on_desktop(id);
    let child = worlds[0].geometry(id).relative.is_some();
    let size = (200 + random(seed, 500), 140 + random(seed, 600));
    for w in worlds {
        match what {
            0 | 1 => w.desktop(n),
            2 if front && !child => w.set(id, MINIMIZED),
            3 | 4 if !child => w.ask(id, ACTIVATE, 0),
            5 if !child => w.ask(id, MOVE_TO, n),
            6..=8 if front && !child => w.set(id, NORMAL + random(&mut seed.clone(), 5) as u8),
            9 if front => w.picture(id),
            10 if ids.len() < 14 && *next != 0 => {
                let mut g =
                    Geometry::initial((1920, 1080), size.0, size.1, FEATURE_POLICY).unwrap();
                g.policy = true;
                w.d.cascade(&w.l, &mut g);
                w.open(*next, g);
            }
            11 if ids.len() > 6 && !child => {
                let dialog = w.d.spaces.child(id);
                w.d.remove_surface(id);
                for id in [Some(id), dialog].into_iter().flatten() {
                    w.copies.remove(&id);
                }
            }
            12 if front && !child && *next != 0 && w.d.spaces.child(id).is_none() => {
                let dialog = w.child(id, DIALOG, (size.0 - 200, 100 + size.1 % 200));
                w.picture(dialog);
            }
            _ => {}
        }
    }
    if what == 10 && ids.len() < 14 && *next != 0 {
        *next += 1;
    }
}
#[test]
fn a_walk_with_room_ends_like_the_same_walk_without() {
    for start in 1..=60u64 {
        let mut seed = start.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut worlds = [World::new(), World::new()];
        let mut next = 11;
        for _ in 0..120 {
            step(&mut worlds, &mut seed, &mut next);
            match random(&mut seed, 8) {
                0..=2 => {
                    let height = random(&mut seed, 1000);
                    worlds[1].room(height);
                }
                3 => {
                    worlds[1].room(0);
                }
                4 => {
                    let on = random(&mut seed, 2) == 0;
                    let is = worlds[0].d.spaces.room.bottom != 0;
                    if on != is {
                        for w in &mut worlds {
                            w.bar(on);
                        }
                    }
                }
                _ => {}
            }
            let records = |w: &World| -> Vec<_> { w.all().into_iter().map(|r| r.2).collect() };
            assert_eq!(records(&worlds[0]), records(&worlds[1]), "walk {start}");
        }
        for w in &mut worlds {
            w.room(0);
            w.look_at_all();
        }
        assert_eq!(worlds[0].all(), worlds[1].all(), "walk {start}");
        for w in &worlds {
            for (id, g, _) in w.all() {
                assert_eq!(w.copies[&id], g);
            }
        }
    }
}
#[test]
fn a_walk_with_moves_keeps_what_was_not_touched() {
    for start in 1..=60u64 {
        let mut seed = start.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut worlds = [World::new(), World::new()];
        let first: BTreeMap<u64, _> = worlds[1]
            .all()
            .into_iter()
            .map(|(id, _, saved)| (id, saved.unwrap().normal))
            .collect();
        // Which windows had their upper and lower edge moved, or both.
        let (mut upper, mut lower, mut moved) = (vec![], vec![], vec![]);
        for _ in 0..150 {
            step(&mut worlds, &mut seed, &mut 0);
            if random(&mut seed, 3) == 0 {
                let height = random(&mut seed, 4) * 280;
                worlds[1].room(height);
            }
            let ids: Vec<u64> = worlds[0].copies.keys().copied().collect();
            let id = ids[random(&mut seed, ids.len() as u32) as usize];
            if !worlds[0].d.on_desktop(id) || worlds[0].geometry(id).mode != NORMAL {
                continue;
            }
            let by = |seed: &mut u64| random(seed, 301) as i32 - 150;
            let (what, dx, dy) = (random(&mut seed, 4), by(&mut seed), by(&mut seed));
            for (i, w) in worlds.iter_mut().enumerate() {
                let before = w.place(id);
                match what {
                    0 => w.title(id, (dx, dy)),
                    1 => w.lower_edge(id, dy),
                    2 => w.upper_edge(id, dy),
                    // Only to the side.
                    _ => w.title(id, (dx, 0)),
                }
                let after = w.place(id);
                if i == 1 && (before.1, before.3) != (after.1, after.3) {
                    match what {
                        0 => moved.push(id),
                        1 => lower.push(id),
                        _ => upper.push(id),
                    }
                }
            }
        }
        for w in &mut worlds {
            w.room(0);
            w.look_at_all();
        }
        for ((id, a, _), (_, b, saved)) in worlds[0].all().into_iter().zip(worlds[1].all()) {
            let what = format!("walk {start}, window {id}");
            assert_eq!(
                (a.mode, a.content.x, a.content.w),
                (b.mode, b.content.x, b.content.w),
                "{what}"
            );
            let (now, then) = (saved.unwrap().normal, first[&id]);
            if !upper.contains(&id) && !moved.contains(&id) {
                assert_eq!(now.y, then.y, "{what}");
            }
            if !lower.contains(&id) && !upper.contains(&id) {
                assert_eq!(now.h, then.h, "{what}");
            }
            if !lower.contains(&id) && !moved.contains(&id) {
                assert_eq!(now.y as u32 + now.h, then.y as u32 + then.h, "{what}");
            }
            assert!(
                now.y >= 0 && now.y as u32 + now.h <= 1050,
                "{what}: {now:?}"
            );
            assert!(now.h >= 132 && now.x >= 0, "{what}: {now:?}");
        }
    }
}
