//! Super+Space at a desktop full of windows. `Stage` does what the loop of
//! `windowd` does, with a program that has the sheet and one that is the launcher.
use super::{
    sheet::{ID, place},
    *,
};
use crate::{interaction::Action, start::Reset};
use std::collections::BTreeSet;
use sumi_proto::{
    BUSY, UNAVAILABLE,
    input::KEY,
    window::desktop::{
        Hotkey, SHEET,
        chooser::{ACCEPT, BEGIN, CANCEL, SPACE, TAB, TERMINAL},
        sheet::{CLOSED, CONVERSATION, RUNNER, WINDOW},
    },
};
mod slide;
mod started;
mod walk;
const LAUNCHER: u64 = 700;
const SWITCHER: u64 = 701;
const ESCAPE: u16 = 0x29;
const ENTER: u16 = 0x28;
const A: u16 = 4;
const B: u16 = 5;
const C: u16 = 6;
const MS: u64 = 1_000_000;
const S: u64 = 1000 * MS;

struct Stage {
    w: World,
    now: u64,
    epoch: u64,
    /// Whether the program of the sheet draws when it is asked to.
    draws: bool,
    /// It was asked, and has not drawn since.
    asked: bool,
    commit: u64,
    /// Whether what is painted comes onto the screen.
    shows: bool,
    /// Who got which key, and when it was typed.
    got: Vec<(u64, ScreenKey)>,
    /// What the choosers were told.
    told: Vec<(u64, u64)>,
    /// How often the program was taken for hung.
    failed: usize,
    /// When it ended last.
    ended: u64,
    /// What each window was told: whether it has the keys, and which are down.
    clients: BTreeMap<u64, (bool, BTreeSet<u16>)>,
    /// The keys that the person holds down.
    fingers: BTreeSet<u16>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct ScreenKey {
    code: u16,
    value: i32,
    at: u64,
}
fn chord(key: u16, action: u64) -> Hotkey {
    Hotkey {
        generation: 7,
        key,
        mods: mods::SUPER,
        action,
    }
}
impl Stage {
    fn of(mut w: World) -> Self {
        // The end of each turn does it.
        w.shows = false;
        let mut s = Self {
            w,
            now: 10 * S,
            epoch: 1,
            draws: true,
            asked: false,
            commit: 1,
            shows: true,
            got: vec![],
            told: vec![],
            failed: 0,
            ended: 0,
            clients: BTreeMap::new(),
            fingers: BTreeSet::new(),
        };
        s.w.d.lease(true);
        s.turn();
        s
    }
    /// The sheet is closed, has a picture and has bound the key. Window 1 has
    /// the keys, and the others are as in `World::new`.
    fn new() -> Self {
        let mut s = Self::of(World::with_sheet());
        s.w.ask(1, ACTIVATE, 0);
        s.bind().unwrap();
        s.turn();
        s
    }
    /// The same, but the program has never drawn.
    fn undrawn() -> Self {
        let mut w = World::new();
        w.owner();
        w.go(CLOSED, 60);
        w.ask(1, ACTIVATE, 0);
        let mut s = Self::of(w);
        s.bind().unwrap();
        s.draws = false;
        s
    }
    /// The sheet is a window, and window 1 lies over it.
    fn window() -> Self {
        let mut s = Self::new();
        s.w.go(WINDOW, 0);
        s.commit += 1;
        s.w.sheet_picture(s.commit);
        s.w.ask(1, ACTIVATE, 0);
        s.turn();
        s
    }
    /// There is no sheet and nobody has the key.
    fn bare() -> Self {
        let mut w = World::new();
        w.ask(1, ACTIVATE, 0);
        let mut s = Self::of(w);
        s.w.d.lease(false);
        s
    }
    fn bind(&mut self) -> Result<(), Status> {
        self.w.d.bind_key(ID, place(), &chord(SPACE, BEGIN))
    }
    fn bind_launcher(&mut self) -> Result<(), Status> {
        let rights = budget::grants(Component::Launcher);
        self.w.d.bind_key(LAUNCHER, rights, &chord(SPACE, BEGIN))
    }
    fn bind_switcher(&mut self) {
        let rights = budget::grants(Component::Switcher);
        self.w
            .d
            .bind_key(SWITCHER, rights, &chord(TAB, BEGIN))
            .unwrap();
    }
    fn take(&mut self, routes: Vec<(u64, Routing)>) {
        for (id, r) in routes {
            if let Some(g) = r.geometry {
                self.w.tell(id, g);
            }
            for a in r.actions {
                match a {
                    Action::Focus(on) => _ = self.clients.insert(id, (on, BTreeSet::new())),
                    Action::Input(events) => {
                        self.reads(id, &events);
                        self.got
                            .extend(events.iter().filter(|e| e.kind == KEY).map(|e| {
                                let (code, value, at) = (e.code, e.value, e.time_ns);
                                (id, ScreenKey { code, value, at })
                            }))
                    }
                    Action::Shortcut(n) => self.told.push((id, n)),
                    _ => {}
                }
            }
        }
    }
    /// A client drops text that comes before it knows that it has the keys.
    fn reads(&mut self, id: u64, events: &[LocalInput]) {
        let (focused, down) = self.clients.entry(id).or_default();
        for e in events.iter().filter(|e| e.kind == KEY) {
            assert!(*focused || e.value != 1, "{id} knows of no focus");
            match e.value {
                0 => _ = down.remove(&e.code),
                _ => _ = down.insert(e.code),
            }
        }
    }
    /// What `Client::sync` tells about the keys. Whoever was told of a press has
    /// heard of its end by then.
    fn sync(&mut self) {
        let ids = self.w.copies.keys().chain(self.clients.keys());
        for id in ids.copied().collect::<BTreeSet<_>>() {
            let key = self.w.d.focused(id);
            let reset = self.w.d.take_reset(id).is_some_and(|r| r.keys);
            let (focused, down) = self.clients.entry(id).or_default();
            if *focused != key || reset {
                (*focused, *down) = (key, BTreeSet::new());
            }
            assert!(down.is_subset(&self.fingers), "{down:?} is stuck in {id}");
        }
    }
    /// One turn of the loop, a millisecond after the last.
    fn turn(&mut self) {
        self.now += MS;
        self.w.d.clock(self.now);
        let first = self.w.d.expire_chooser(self.now);
        self.take(first.into_iter().collect());
        if let Some(id) = self.w.d.start_turn(&self.w.l, self.now) {
            assert_eq!(id, ID);
            self.failed += 1;
            self.end();
        }
        let begin = self.w.d.take_launcher_begin();
        self.take(begin.into_iter().collect());
        if let Some(g) = self.w.d.take_wanted(ID) {
            self.w.tell(ID, g);
            self.asked = true;
        }
        if !self.w.d.choosing(LAUNCHER) && self.w.d.on_desktop(LAUNCHER) {
            self.w.d.detach_role(LAUNCHER);
        }
        self.w.turn();
        if self.draws && self.asked {
            self.draw();
        }
        self.sync();
        let kept = self.w.d.take_kept(self.now);
        self.take(kept.into_iter().collect());
        // Or the loop would turn without end.
        let due = self.w.d.kept_deadline().min(self.w.d.chooser_deadline());
        assert!(due > self.now, "{due} at {}", self.now);
        let ours = self.w.d.current.as_ref().is_some_and(|s| s.enabled);
        if self.shows && ours && !self.w.d.suspended {
            show_all(&mut self.w.d);
        }
    }
    /// A picture of the sheet, with the size that its program was told.
    fn draw(&mut self) {
        self.asked = false;
        if !self.w.d.hides(ID) || self.w.d.sheet_at(ID).is_none() {
            self.commit += 1;
            self.w.sheet_picture(self.commit);
        }
    }
    fn wait(&mut self, ms: u64) {
        self.now += ms * MS;
        self.turn();
    }
    fn event(&mut self, kind: u16, code: u16, value: i32, mods: u16) {
        self.events(&[(kind, code, value, mods)]);
    }
    /// One message of the seat, a millisecond for each event. No client hears
    /// anything between them but what the routes say.
    fn events(&mut self, events: &[(u16, u16, i32, u16)]) {
        // The turn after what a client asked for.
        self.sync();
        let all: Vec<_> = events.iter().map(|e| (e.0, e.1, e.2)).collect();
        let mut b = batch(self.epoch, &all);
        for (e, from) in b.input.events.iter_mut().zip(events) {
            self.now += MS;
            (e.mods, e.time_ns) = (from.3, self.now);
            match (e.kind, e.value) {
                (KEY, 1) => _ = self.fingers.insert(e.code),
                (KEY, 0) => _ = self.fingers.remove(&e.code),
                _ => {}
            }
        }
        let routes = self.w.d.seat_input(&self.w.l, &b);
        self.take(routes);
        self.turn();
    }
    fn key(&mut self, code: u16, mods: u16) {
        self.event(KEY, code, 1, mods);
        self.event(KEY, code, 0, mods);
    }
    fn super_space(&mut self) {
        self.key(SPACE, mods::SUPER);
    }
    fn letters(&mut self, codes: &[u16]) {
        for &code in codes {
            self.key(code, 0);
        }
    }
    /// Keys were dropped, so the person types nothing for half a second.
    fn pause(&mut self) {
        self.wait(500);
    }
    /// The presses that this window got since the last look.
    fn typed(&mut self, id: u64) -> Vec<u16> {
        let of = |(to, k): &(u64, ScreenKey)| (*to == id && k.value == 1).then_some(k.code);
        self.got.iter().filter_map(of).collect()
    }
    /// All presses that anybody got.
    fn heard(&self) -> Vec<(u64, u16)> {
        let down = self.got.iter().filter(|(_, k)| k.value == 1);
        down.map(|(id, k)| (*id, k.code)).collect()
    }
    fn point(&mut self, x: u32, y: u32) {
        let s = self.w.d.scene.as_mut().unwrap();
        (s.x, s.y) = (x, y);
    }
    fn button(&mut self, down: bool) {
        self.event(BUTTON, 1, down.into(), 0);
    }
    /// The pointer goes down, or up.
    fn pull(&mut self, dy: i32) {
        self.event(REL, 1, dy, 0);
    }
    fn click(&mut self, x: u32, y: u32) {
        self.point(x, y);
        self.button(true);
        self.button(false);
    }
    /// The window that the person sees here.
    fn over(&self, x: u32, y: u32) -> Option<u64> {
        let d = &self.w.d;
        let view = d.view(d.scene.unwrap());
        let hits = |l: &&Layer| l.image.geometry.pick(x, y, false) != crate::state::Hit::Desk;
        let l = view.layers.iter().rev().find(hits)?;
        Some(l.image.geometry.owner(l.image.surface))
    }
    /// Somewhere in this window where nothing else is.
    fn click_in(&mut self, id: u64) {
        let d = &self.w.d;
        let l = d.spaces.layer(&d.view(d.scene.unwrap()), id).unwrap();
        let r = l.image.geometry.content;
        for y in (r.y..r.y + r.h).step_by(16) {
            for x in (r.x..r.x + r.w).step_by(16) {
                if self.over(x, y) == Some(id) {
                    return self.click(x, y);
                }
            }
        }
        panic!("{id} is not to be seen");
    }
    fn seat(&mut self, enabled: bool) {
        self.epoch += 1;
        self.w.d.state(state(self.epoch, enabled)).unwrap();
        for (_, down) in self.clients.values_mut() {
            down.clear();
        }
        self.turn();
    }
    fn lock(&mut self, locked: bool) {
        self.w.d.lock(&self.w.l, locked).unwrap();
        self.turn();
    }
    /// The program of the sheet ends, or loses its place.
    fn end(&mut self) {
        self.ended = self.now;
        self.w.d.retire_surface(ID, self.now);
        self.w.copies.remove(&ID);
        self.w.d.lease(false);
        self.asked = false;
        if let Some(shown) = &mut self.w.d.presented {
            // A real client never has the number of an older one. It still covers
            // what it covered in that frame.
            for layer in shown.layers.slots.iter_mut().flatten() {
                if layer.image.surface == ID {
                    layer.image.surface = u64::MAX;
                }
            }
        }
    }
    /// What the switcher asks for when Super is up.
    fn activate(&mut self, by: u64, target: u64) -> Result<(), Status> {
        self.manage(by, ACTIVATE, target, 0)
    }
    fn manage(&mut self, by: u64, operation: u8, target: u64, value: u8) -> Result<(), Status> {
        let rights = match by {
            SWITCHER => budget::grants(Component::Switcher),
            PANEL_ID => budget::grants(Component::Panel),
            ID => place(),
            _ => grants(),
        };
        let q = Manage {
            generation: 7,
            operation,
            target,
            value,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        let done = self.w.d.manage_by(by, &self.w.l, rights, 7, &q, Ok(()));
        self.turn();
        done
    }
    /// A window that nobody asked for.
    fn comes(&mut self, id: u64) {
        self.w.open(id, frame(400, 300, 300, 300));
        self.turn();
    }
    fn menu_of_the_bar(&mut self) -> u64 {
        let bar = self.w.geometry(PANEL_ID);
        let r = Some(crate::family::Relative {
            parent: PANEL_ID,
            role: POPUP,
            modal: false,
        });
        let mut menu = frame(800, 800, 208, 232);
        (menu.relative, menu.bare, menu.policy) = (r, true, bar.policy);
        let id = 1 << 60 | PANEL_ID << 16 | 1;
        self.w.open(id, menu);
        self.turn();
        id
    }
    fn launcher_shows(&mut self) {
        let screen = (self.w.l.width, self.w.l.height);
        let g = budget::initial(Component::Launcher, screen, (448, 304)).unwrap();
        self.w.publish(LAUNCHER, g);
        self.clients.entry(LAUNCHER).or_default();
        self.turn();
    }
    fn at(&self) -> u32 {
        self.w.d.spaces.sheet_position().unwrap()
    }
    fn sheet_has_keys(&self) -> bool {
        self.w.d.focused(ID)
    }
    fn nobody(&self) -> bool {
        self.w.d.keys().is_none()
    }
}

#[test]
fn super_space_opens_and_closes() {
    let mut s = Stage::new();
    let before = s.w.others();
    s.super_space();
    assert_eq!((s.at(), s.w.at()), (RUNNER, (RUNNER, 60)));
    assert!(s.sheet_has_keys() && s.w.above(ID, 1));
    s.letters(&[A]);
    s.super_space();
    assert_eq!((s.at(), s.w.others()), (CLOSED, before.clone()));
    assert!(s.w.d.focused(1));
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, A), (1, B)]);
    // A key that stays down opens it once.
    s.event(KEY, SPACE, 1, mods::SUPER);
    for _ in 0..9 {
        s.event(KEY, SPACE, 2, mods::SUPER);
    }
    s.event(KEY, SPACE, 0, mods::SUPER);
    assert_eq!(s.at(), RUNNER);
    // It closes from any open form, and in any hands.
    s.w.go(CONVERSATION, 400);
    s.super_space();
    assert_eq!((s.at(), s.w.others()), (CLOSED, before));
    // Only this chord does it.
    for mods in [0, mods::SHIFT, mods::SUPER | mods::SHIFT, mods::CTRL] {
        s.key(SPACE, mods);
        assert_eq!(s.at(), CLOSED);
    }
    assert!(s.told.is_empty() && s.failed == 0);
}
#[test]
fn it_opens_in_the_middle_of_something() {
    // A menu, a switcher that is open, a drag, and a pointer that a window keeps.
    let mut s = Stage::new();
    s.bind_switcher();
    s.key(ESCAPE, mods::SUPER);
    assert!(s.w.d.menu_open());
    s.super_space();
    assert!(!s.w.d.menu_open() && s.sheet_has_keys());
    s.super_space();
    s.event(KEY, TAB, 1, mods::SUPER);
    s.event(KEY, SPACE, 1, mods::SUPER);
    assert_eq!(s.told, [(SWITCHER, BEGIN), (SWITCHER, CANCEL)]);
    assert!(s.sheet_has_keys());
    s.event(KEY, 0xe3, 0, 0);
    s.letters(&[A]);
    s.super_space();
    s.w.grab(1, (40, 14));
    s.super_space();
    assert!(matches!(s.w.d.grab, Grab::None) && s.sheet_has_keys());
    s.super_space();
    s.w.d.constrain(1, RELATIVE).unwrap();
    s.super_space();
    assert_eq!(s.w.d.pointer.mode, FREE_POINTER);
    assert!(s.sheet_has_keys());
    s.super_space();
    s.w.d.start_pick(1, GEOMETRY).unwrap();
    s.super_space();
    assert!(!s.w.d.controls.picking() && s.sheet_has_keys());
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, A), (ID, B)]);
}
#[test]
fn an_owner_that_does_nothing_can_be_closed() {
    for undrawn in [false, true] {
        let mut s = if undrawn {
            Stage::undrawn()
        } else {
            Stage::new()
        };
        s.draws = false;
        let before = s.w.others();
        s.super_space();
        s.letters(&[A]);
        assert_eq!(s.at(), RUNNER);
        s.super_space();
        assert_eq!((s.at(), s.w.others()), (CLOSED, before));
        assert!(s.w.d.focused(1));
        s.letters(&[B]);
        assert_eq!(s.heard(), [(1, B)]);
        // It hangs, but nobody sees that.
        s.wait(9000);
        s.wait(9000);
        assert_eq!(s.failed, 0);
    }
}
#[test]
fn letters_after_the_key_wait_for_the_sheet() {
    for undrawn in [false, true] {
        let mut s = if undrawn {
            Stage::undrawn()
        } else {
            Stage::new()
        };
        s.draws = false;
        // One was down before. Its release is for nobody.
        s.event(KEY, C, 1, 0);
        s.got.clear();
        s.super_space();
        s.letters(&[A, B]);
        s.event(KEY, C, 0, 0);
        s.event(KEY, A, 1, 0);
        assert!(s.got.is_empty() && s.asked);
        s.draw();
        // Not before it is on the screen.
        s.shows = false;
        s.turn();
        assert!(s.got.is_empty());
        s.shows = true;
        s.turn();
        s.turn();
        assert_eq!(s.typed(ID), [A, B, A]);
        assert_eq!(s.heard().len(), 3);
        // What is still down is down in the sheet.
        s.event(KEY, A, 0, 0);
        s.letters(&[C]);
        let all: Vec<_> = s.got.iter().map(|(id, k)| (*id, k.code, k.value)).collect();
        let want = [
            (A, 1),
            (A, 0),
            (B, 1),
            (B, 0),
            (A, 1),
            (A, 0),
            (C, 1),
            (C, 0),
        ];
        assert_eq!(all, want.map(|(code, value)| (ID, code, value)));
    }
}
#[test]
fn no_key_reaches_the_window_below() {
    // 64 keys wait, and with one more none of them.
    for (keys, arrive) in [(64, 64), (65, 0)] {
        let mut s = Stage::new();
        s.draws = false;
        s.super_space();
        for n in 0..keys {
            s.key(A + n % 20, 0);
        }
        s.draw();
        s.turn();
        s.turn();
        assert_eq!(s.typed(ID).len(), arrive);
        s.pause();
        s.key(ENTER, 0);
        assert_eq!(s.typed(ID).len(), arrive + 1);
        assert!(s.heard().iter().all(|(id, _)| *id == ID));
    }
    // They wait as long as the sheet is not given up.
    for ms in [1990, 2900] {
        let mut s = Stage::new();
        s.draws = false;
        s.super_space();
        s.letters(&[A]);
        s.wait(ms);
        s.letters(&[B, ENTER]);
        assert!(s.got.is_empty());
        s.draw();
        s.turn();
        s.turn();
        assert_eq!(s.heard(), [(ID, A), (ID, B), (ID, ENTER)]);
    }
    // One that never draws.
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    for _ in 0..40 {
        s.letters(&[A, ENTER]);
        s.wait(300);
    }
    assert_eq!((s.heard(), s.failed), (vec![], 1));
}
/// To set beside the time of the sheet.
#[test]
fn how_long_the_launcher_took_is_told_once() {
    let mut s = Stage::bare();
    s.bind_launcher().unwrap();
    s.turn();
    let pressed = s.now;
    s.super_space();
    s.wait(250);
    // It has drawn, but no frame has shown it yet.
    let screen = (s.w.l.width, s.w.l.height);
    let g = budget::initial(Component::Launcher, screen, (448, 304)).unwrap();
    s.w.publish(LAUNCHER, g);
    s.w.d.launcher_drew();
    assert_eq!(s.w.d.take_launcher_shown(), None);
    s.launcher_shows();
    s.turn();
    let took = s.w.d.take_launcher_shown().unwrap();
    assert!((250 * MS..=s.now - pressed).contains(&took), "{took}");
    s.letters(&[A]);
    s.turn();
    assert_eq!(s.w.d.take_launcher_shown(), None);
    assert_eq!(s.w.d.take_sheet_shown(), None);
}
#[test]
fn how_long_the_first_picture_took_is_told_once() {
    let mut s = Stage::new();
    s.draws = false;
    let pressed = s.now;
    s.super_space();
    s.wait(250);
    assert_eq!(s.w.d.take_sheet_shown(), None);
    s.draw();
    s.turn();
    s.turn();
    let took = s.w.d.take_sheet_shown().unwrap();
    assert!((250 * MS..=s.now - pressed).contains(&took), "{took}");
    s.letters(&[A]);
    s.turn();
    assert_eq!(s.w.d.take_sheet_shown(), None);
    // One that is closed before it draws took no time at all.
    s.super_space();
    s.super_space();
    s.super_space();
    s.wait(100);
    assert_eq!(s.w.d.take_sheet_shown(), None);
}
/// `windowd` can be behind when it reads the press, as a frame takes half a second on a
/// large screen without a fast GPU. The first times are those of two boots at 1920x1200.
/// The person chose the sheet, so the letter is for it as long as it is not given up.
#[test]
fn a_letter_waits_for_the_sheet_however_late_the_press_is_read() {
    for ([press, letter, up, shows], arrives) in [
        ([1060, 1060, 1950, 2470], true),
        ([1470, 1840, 2180, 2230], true),
        ([1470, 1470, 1470, 2230], true),
        ([1900, 2400, 2900, 4800], true),
        // Three seconds after windowd has read the press.
        ([1900, 2400, 2900, 4910], false),
    ] {
        let mut s = Stage::new();
        s.pause();
        s.draws = false;
        let began = s.now;
        // One message for all that is read at the same time.
        let events = [
            (press, SPACE, 1, mods::SUPER, 0),
            (press, SPACE, 0, mods::SUPER, 10),
            (letter, A, 1, 0, 60),
            (up, A, 0, 0, 110),
        ];
        for read in events.chunk_by(|a, b| a.0 == b.0) {
            s.now = began + read[0].0 * MS;
            s.turn();
            let all: Vec<_> = read.iter().map(|e| (KEY, e.1, e.2)).collect();
            let mut b = batch(s.epoch, &all);
            for (e, from) in b.input.events.iter_mut().zip(read) {
                (e.mods, e.time_ns) = (from.3, began + from.4 * MS);
            }
            let routes = s.w.d.seat_input(&s.w.l, &b);
            s.take(routes);
            s.turn();
        }
        assert!(s.got.is_empty());
        s.now = began + shows * MS;
        s.draws = true;
        s.turn();
        s.turn();
        let (heard, failed) = if arrives {
            (vec![(ID, A)], 0)
        } else {
            (vec![], 1)
        };
        assert_eq!((s.heard(), s.failed), (heard, failed), "{press} {shows}");
    }
}
/// It opens as a window by itself, and its program makes a sheet of it before a frame has
/// shown it. The window in view keeps the keys, and hears that one goes up.
#[test]
fn a_sheet_that_waits_for_its_frame_leaves_what_is_down_where_it_is() {
    let mut s = Stage::undrawn();
    s.shows = false;
    s.w.go(WINDOW, 0);
    s.commit += 1;
    s.w.sheet_picture(s.commit);
    s.turn();
    s.event(KEY, C, 1, 0);
    assert_eq!(s.typed(1), [C]);
    s.w.go(RUNNER, 60);
    s.turn();
    assert!(s.w.d.focused(1));
    s.got.clear();
    s.event(KEY, C, 0, 0);
    assert_eq!(s.got.len(), 1);
}
/// It is like any window then: the rest of the line is for nobody.
#[test]
fn a_sheet_that_goes_by_itself_leaves_no_line_to_the_window_behind() {
    // Its program closes it, or ends, also when the sheet is a window.
    for how in 0..3 {
        let mut s = Stage::new();
        s.super_space();
        s.letters(&[A]);
        match how {
            0 => s.w.go(CLOSED, 0),
            1 => s.end(),
            _ => {
                s.w.go(WINDOW, 60);
                s.turn();
                s.letters(&[A]);
                s.got.pop();
                s.got.pop();
                s.end();
            }
        }
        s.turn();
        s.letters(&[B, ENTER]);
        assert_eq!(s.heard(), [(ID, A)], "{how}");
        assert_ne!(s.w.d.dropped_deadline(), u64::MAX);
        s.pause();
        s.letters(&[C]);
        // The person pressed Super+Space, and that brings nothing any more. So nobody
        // has the keys before the next choice.
        let next = if how == 1 { vec![] } else { vec![(1, C)] };
        assert_eq!(s.heard()[1..], next, "{how}");
        s.click_in(1);
        s.pause();
        s.letters(&[C]);
        assert_eq!(s.heard().last(), Some(&(1, C)));
    }
}
/// A key closes the sheet, and the person wants it back at once.
#[test]
fn super_space_right_after_the_sheet_has_closed_has_its_letters() {
    for gap in [20, 100, 250, 450] {
        for lost in [false, true] {
            let mut s = Stage::window();
            s.w.ask(ID, ACTIVATE, 0);
            s.turn();
            s.wait(1000);
            s.key(SPACE, 0);
            s.w.go(CLOSED, 60);
            s.commit += 1;
            s.w.sheet_picture(s.commit);
            s.turn();
            if lost {
                s.wait(5);
                s.letters(&[B]);
            }
            s.wait(gap);
            s.super_space();
            s.letters(&[A, B, C]);
            s.wait(700);
            let all = [SPACE, A, B, C];
            let all = if lost { &all[..1] } else { &all };
            assert_eq!(s.typed(ID), all, "{gap} {lost}");
            assert_eq!(s.heard().len(), all.len(), "{gap} {lost}");
        }
    }
}
/// Return after a question that lost its beginning would send the rest.
#[test]
fn after_what_the_sheet_dropped_nothing_counts_before_a_pause() {
    let ends = |s: &mut Stage, lost, id| {
        s.letters(&[ENTER]);
        assert!(s.got.is_empty(), "{:?}", s.heard());
        // Return went down 3 ms ago, and the first letter comes in 1 ms.
        s.now += 496 * MS;
        assert!(!s.w.d.take_dropped(s.now));
        assert_eq!(s.w.d.take_dropped(s.now + MS), lost);
        s.letters(&[C]);
        assert_eq!(s.heard(), [(id, C)]);
    };
    let opened = || {
        let mut s = Stage::new();
        s.draws = false;
        s.super_space();
        s
    };
    // The 65th key.
    let mut s = opened();
    for n in 0..65 {
        s.key(A + n % 20, 0);
    }
    s.draw();
    s.wait(1);
    s.turn();
    ends(&mut s, true, ID);
    // The sheet's time is up while nothing is typed, and that ends the wait by itself.
    let mut s = opened();
    let end = s.w.d.start_deadline();
    assert!((s.now + 2990 * MS..=s.now + 3 * S).contains(&end));
    assert!(s.w.d.kept_deadline() > end + 6 * S);
    s.letters(&[A]);
    s.now = end - 2 * MS;
    s.turn();
    assert_eq!(s.failed, 0);
    s.turn();
    assert_eq!((s.now, s.failed), (end, 1));
    assert!(!s.w.d.take_dropped(s.now + 500 * MS - 1));
    assert!(s.w.d.take_dropped(s.now + 500 * MS));
    // The program ends in the wait, or is taken for hung. The press is owed, and the
    // next program gets it. It is the same if there was none from the start.
    for (bare, hangs) in [(false, false), (false, true), (true, false)] {
        let mut s = if bare { Stage::bare() } else { opened() };
        if bare {
            s.super_space();
        }
        s.letters(&[A]);
        if bare {
            s.letters(&[B]);
        } else if hangs {
            s.wait(3000);
            assert_eq!(s.failed, 1);
        } else {
            s.end();
        }
        s.bind_launcher().unwrap();
        s.turn();
        s.launcher_shows();
        s.turn();
        assert!(s.w.d.focused(LAUNCHER) && s.got.is_empty());
        ends(&mut s, true, LAUNCHER);
    }
    // The screen gets too low for it in the wait.
    let mut s = opened();
    s.letters(&[A]);
    s.w.l.height = 250;
    s.turn();
    // Shift alone is no loss.
    s.key(0xe1, 0);
    assert_ne!(s.w.d.dropped_deadline(), u64::MAX);
    // Escape, another choice and a lock are the person's. They are no loss.
    let ways: [fn(&mut Stage); 3] = [
        |s| s.key(ESCAPE, 0),
        |s| s.click_in(1),
        |s| {
            s.lock(true);
            s.lock(false);
            // The window got the keys back without the person.
            s.pause();
        },
    ];
    for way in ways {
        let mut s = opened();
        s.letters(&[A]);
        way(&mut s);
        s.turn();
        assert_eq!(s.w.d.dropped_deadline(), u64::MAX);
        s.letters(&[C]);
        assert!(matches!(s.heard()[..], [(1 | 2, C)]));
    }
}
/// The seat puts several events into one message. The window that has the keys
/// after one of them has to hear so before the next.
#[test]
fn a_letter_in_the_same_batch_reaches_who_has_the_keys_now() {
    let down = |code, mods| [(KEY, code, 1, mods), (KEY, code, 0, mods)];
    let space = down(SPACE, mods::SUPER);
    // The press that closes.
    let mut s = Stage::new();
    s.super_space();
    s.events(&[space, down(A, 0)].concat());
    assert_eq!((s.heard(), s.at()), (vec![(1, A)], CLOSED));
    // Escape in the wait, and while nobody has the key.
    for bare in [false, true] {
        let mut s = if bare { Stage::bare() } else { Stage::new() };
        s.draws = false;
        s.super_space();
        s.events(&[down(ESCAPE, 0), down(A, 0)].concat());
        assert_eq!(s.heard(), [(1, A)], "{bare}");
    }
    // Two presses, with a key down in the window. It gets no release of it, so
    // it has to hear that nothing is down.
    for bare in [false, true] {
        let mut s = if bare { Stage::bare() } else { Stage::new() };
        s.event(KEY, C, 1, 0);
        assert!(s.clients[&1].1.contains(&C));
        let last = if bare { down(ESCAPE, 0) } else { space };
        s.events(&[&space[..], &last, &[(KEY, C, 0, 0)], &down(A, 0)].concat());
        assert_eq!(s.heard(), [(1, C), (1, A)], "{bare}");
        assert!(s.clients[&1].1.is_empty());
    }
    // The launcher ends a press that nobody has served, and Escape the launcher.
    let mut s = Stage::bare();
    s.super_space();
    s.wait(10_000);
    s.bind_launcher().unwrap();
    s.events(&[space, down(ESCAPE, 0), down(A, 0)].concat());
    assert_eq!(s.heard(), [(1, A)]);
}
#[test]
fn escape_ends_the_wait() {
    for undrawn in [false, true] {
        let mut s = if undrawn {
            Stage::undrawn()
        } else {
            Stage::new()
        };
        s.draws = false;
        s.super_space();
        s.letters(&[A]);
        s.key(ESCAPE, 0);
        assert_eq!(s.at(), CLOSED);
        assert!(s.w.d.focused(1));
        s.letters(&[B]);
        // The late picture is of a closed sheet.
        s.draw();
        s.turn();
        s.letters(&[C]);
        assert_eq!(s.heard(), [(1, B), (1, C)]);
        assert!(!s.w.d.visible(ID));
    }
    // Once it shows, Escape is for its program.
    let mut s = Stage::new();
    s.super_space();
    s.key(ESCAPE, 0);
    assert_eq!((s.at(), s.heard()), (RUNNER, vec![(ID, ESCAPE)]));
    // Escape in the switcher ends only that.
    let mut s = Stage::new();
    s.bind_switcher();
    s.draws = false;
    s.super_space();
    s.event(KEY, TAB, 1, mods::SUPER);
    s.key(ESCAPE, 0);
    assert_eq!((s.at(), s.told.last()), (RUNNER, Some(&(SWITCHER, CANCEL))));
    assert!(s.got.is_empty());
}
#[test]
fn an_old_picture_does_not_end_the_wait() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    // The sheet is on the screen, with its picture from before.
    assert!(s.w.d.visible(ID) && s.w.d.presented.unwrap().layers.visible(ID));
    s.letters(&[A]);
    s.wait(100);
    assert!(s.got.is_empty());
    s.draw();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(ID, A)]);
    // One that the program had sent before the press, and that `windowd` has
    // read only now. Its client throws that away, and the desk does not count it.
    let mut s = Stage::new();
    s.draws = false;
    let mut b = batch(1, &[(KEY, SPACE, 1)]);
    b.input.events[0].mods = mods::SUPER;
    b.input.events[0].time_ns = s.now;
    s.w.d.seat_input(&s.w.l, &b);
    s.w.sheet_picture(77);
    show_all(&mut s.w.d);
    s.letters(&[A]);
    assert!(s.got.is_empty() && s.asked);
}
#[test]
fn no_picture_in_3_s_is_a_failure() {
    let mut s = Stage::new();
    s.draws = false;
    let before = s.w.others();
    s.super_space();
    let end = s.w.d.start_deadline();
    assert!((s.now + 2990 * MS..=s.now + 3000 * MS).contains(&end));
    s.now = end - 2 * MS;
    s.turn();
    assert_eq!((s.failed, s.at()), (0, RUNNER));
    s.turn();
    assert_eq!((s.failed, s.w.others()), (1, before));
    assert!(s.nobody() && s.w.d.spaces.sheet_id().is_none());
    s.letters(&[A]);
    assert_eq!(s.w.d.start_deadline(), u64::MAX);
    // Whoever binds the key next gets the press, and only once.
    s.bind_launcher().unwrap();
    s.turn();
    assert_eq!(s.told, [(LAUNCHER, BEGIN)]);
    s.launcher_shows();
    assert!(s.w.d.focused(LAUNCHER));
    s.pause();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(LAUNCHER, B)]);
    // A picture in time stops the clock, also if the screen is late.
    let mut s = Stage::new();
    s.shows = false;
    s.super_space();
    assert_eq!(s.w.d.start_deadline(), u64::MAX);
    s.wait(9000);
    assert_eq!(s.failed, 0);
    // Closing and opening gives a program that hangs no new time.
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.wait(1500);
    for _ in 0..2 {
        s.super_space();
        s.wait(200);
    }
    s.wait(1200);
    assert_eq!((s.failed, s.at()), (0, RUNNER));
    s.wait(200);
    assert_eq!(s.failed, 1);
}
/// Who sees nothing presses again, and that must not save the program.
#[test]
fn an_impatient_person_does_not_keep_a_hung_sheet() {
    for pause in [50, 400, 900] {
        let mut s = Stage::new();
        s.draws = false;
        let mut open = 0;
        while s.failed == 0 {
            s.super_space();
            s.wait(pause);
            open += pause;
            if s.failed == 0 {
                s.super_space();
                s.wait(pause);
            }
            assert!(open < 4000, "{pause}");
        }
        assert!(open > 2500, "{pause} {open}");
    }
}
/// Its program lives, but got no memory for the picture, and says so by closing.
#[test]
fn a_program_that_gets_no_picture_done_closes_the_sheet_and_stays() {
    for new in [Stage::new, Stage::undrawn] {
        for pulled in [false, true] {
            let mut s = new();
            s.draws = false;
            if pulled && s.w.d.spaces.position(ID).is_some() {
                s.take_edge();
                s.pull(200);
                assert!(s.w.d.pulling());
            } else {
                s.super_space();
                s.letters(&[A]);
            }
            s.wait(2000);
            s.w.go(CLOSED, 0);
            s.turn();
            assert_eq!((s.at(), s.failed, s.w.d.pulling()), (CLOSED, 0, false));
            // What is still typed for it is for nobody, until a pause.
            s.letters(&[B]);
            assert_eq!(s.heard(), []);
            s.pause();
            s.letters(&[C]);
            assert_eq!(s.heard(), [(1, C)]);
            // It does not come back by itself, and nobody else gets the press.
            s.wait(20_000);
            assert_eq!((s.at(), s.failed, s.told.len()), (CLOSED, 0, 0));
            // The next press has all its time, and a program that hangs then is found in it.
            s.got.clear();
            s.super_space();
            s.letters(&[A]);
            s.wait(2900);
            assert_eq!((s.at(), s.failed), (RUNNER, 0));
            s.wait(100);
            assert_eq!((s.failed, s.heard()), (1, vec![]));
        }
    }
    // With memory it is as always.
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.wait(2000);
    s.w.go(CLOSED, 0);
    s.pause();
    s.draws = true;
    s.super_space();
    s.letters(&[A]);
    s.turn();
    assert_eq!((s.heard(), s.failed), (vec![(ID, A)], 0));
}
/// Who has turned to a window meanwhile goes on typing there.
#[test]
fn a_sheet_that_gives_up_takes_no_keys_from_a_window_chosen_since() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.wait(1500);
    s.click_in(1);
    s.letters(&[A]);
    s.w.go(CLOSED, 0);
    s.letters(&[B]);
    assert_eq!((s.heard(), s.at()), (vec![(1, A), (1, B)], CLOSED));
    s.super_space();
    s.wait(2900);
    assert_eq!(s.failed, 0);
}
/// The keys wait for the switcher's answer by then, and not for the sheet.
#[test]
fn a_sheet_that_gives_up_leaves_the_switcher_its_letters() {
    let mut s = Stage::new();
    s.bind_switcher();
    s.draws = false;
    s.super_space();
    s.wait(1900);
    s.key(TAB, mods::SUPER);
    s.event(KEY, 0xe3, 0, 0);
    s.letters(&[A]);
    s.w.go(CLOSED, 0);
    s.turn();
    s.letters(&[B]);
    s.activate(SWITCHER, 2).unwrap();
    s.letters(&[C]);
    s.turn();
    assert_eq!((s.at(), s.heard()), (CLOSED, vec![(2, A), (2, B), (2, C)]));
}
/// The same with a click on the bar, if the program opened the sheet itself. After Super+Space
/// the bar does not take the keys from the sheet, so they are lost with it.
#[test]
fn a_sheet_that_gives_up_leaves_the_bar_its_letters() {
    let mut s = Stage::new();
    s.draws = false;
    s.w.go(RUNNER, 60);
    s.wait(1900);
    s.click(900, 1065);
    s.letters(&[A]);
    s.w.go(CLOSED, 0);
    s.letters(&[B]);
    s.activate(PANEL_ID, 2).unwrap();
    s.letters(&[C]);
    s.turn();
    assert_eq!((s.at(), s.heard()), (CLOSED, vec![(2, A), (2, B), (2, C)]));
}
/// It has never been on the screen, so for the keys no window goes.
#[test]
fn who_starts_to_type_as_an_undrawn_sheet_closes_types_into_no_window() {
    let mut s = Stage::undrawn();
    s.super_space();
    s.wait(1900);
    s.w.go(CLOSED, 0);
    s.turn();
    s.letters(&[A]);
    assert_eq!(s.heard(), []);
    s.pause();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(1, B)]);
}
/// Its program is short of memory, and says after each close that it lives.
#[test]
fn a_program_that_answers_has_all_the_time_at_the_next_opening() {
    for answers in [false, true] {
        let mut s = Stage::new();
        s.draws = false;
        s.super_space();
        s.wait(1900);
        s.super_space();
        assert_eq!(s.at(), CLOSED);
        if answers {
            s.w.go(CLOSED, 60);
        }
        s.super_space();
        s.wait(1900);
        assert_eq!(s.failed, usize::from(!answers));
        if answers {
            assert_eq!(s.at(), RUNNER);
            s.wait(1100);
            assert_eq!(s.failed, 1);
        }
    }
}
/// Nothing was lost, so a choice is enough, and there need not be a pause.
#[test]
fn a_choice_right_after_a_sheet_gave_up_has_its_letters() {
    for typed in [false, true] {
        let mut s = Stage::new();
        s.bind_switcher();
        s.draws = false;
        s.super_space();
        if typed {
            s.letters(&[A]);
        }
        s.wait(1900);
        s.w.go(CLOSED, 0);
        s.turn();
        s.key(TAB, mods::SUPER);
        s.event(KEY, 0xe3, 0, 0);
        s.activate(SWITCHER, 2).unwrap();
        s.letters(&[B]);
        s.turn();
        // A part of the line is gone if something was typed.
        let want = if typed { vec![] } else { vec![(2, B)] };
        assert_eq!(s.heard(), want);
    }
}
/// The launcher asks its program, which opens it itself. It shows its old picture, and what is
/// typed reaches the program.
#[test]
fn a_program_that_opened_the_sheet_itself_gives_up_in_the_same_way() {
    let opened = |after| {
        let mut s = Stage::new();
        s.draws = false;
        s.w.go(RUNNER, 60);
        s.turn();
        s.letters(&[A]);
        s.wait(after);
        s
    };
    let mut s = opened(2000);
    assert!(s.w.d.gives_up(ID, CLOSED));
    s.w.go(CLOSED, 0);
    s.turn();
    s.letters(&[B]);
    assert_eq!((s.at(), s.heard()), (CLOSED, vec![(ID, A)]));
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(ID, A), (1, C)]);
    s.super_space();
    s.wait(2900);
    assert_eq!((s.at(), s.failed), (RUNNER, 0));
    // One that has drawn since, or closes at once, does it for another reason.
    let mut s = opened(100);
    assert!(!s.w.d.gives_up(ID, CLOSED));
    s.commit += 1;
    s.w.sheet_picture(s.commit);
    s.wait(5000);
    assert!(!s.w.d.gives_up(ID, CLOSED));
    // Another window has the keys since, and keeps them.
    let mut s = opened(1500);
    s.click_in(1);
    s.letters(&[B]);
    s.w.go(CLOSED, 0);
    s.letters(&[C]);
    assert_eq!(s.heard(), [(ID, A), (1, B), (1, C)]);
}
/// A request can have been on its way for a while, and it says nothing about this opening.
#[test]
fn only_a_later_request_closes_a_sheet_that_waits() {
    for (after, closes) in [(0, false), (900, false), (1100, true)] {
        let mut s = Stage::new();
        s.draws = false;
        s.super_space();
        s.wait(after);
        assert_eq!(s.w.d.gives_up(ID, CLOSED), closes, "{after}");
        assert!(!s.w.d.gives_up(ID, RUNNER) && !s.w.d.gives_up(1, CLOSED));
        s.w.go(CLOSED, 0);
        assert_eq!(s.at() == CLOSED, closes, "{after}");
        if !closes {
            // One that is ignored gives no time.
            s.wait(3000 - after);
            assert_eq!(s.failed, 1);
        }
    }
}
/// The client of a sheet without a picture knows its place only by this.
#[test]
fn a_sheet_that_was_never_drawn_hears_its_new_place() {
    let mut s = Stage::undrawn();
    s.w.go(CLOSED, 1000);
    s.super_space();
    assert!(std::mem::take(&mut s.asked));
    let low = s.w.copies[&ID].content.h;
    s.wait(2900);
    // The same place again is no news.
    s.super_space();
    s.super_space();
    assert!(!s.asked);
    s.super_space();
    // Without the bar there is more room.
    s.w.d.retire_surface(PANEL_ID, s.now);
    s.w.copies.remove(&PANEL_ID);
    s.turn();
    s.super_space();
    assert!(s.asked && s.w.copies[&ID].content.h > low);
    // That is another question, with the time for it.
    s.wait(2900);
    assert_eq!(s.failed, 0);
    s.wait(200);
    assert_eq!(s.failed, 1);
}
#[test]
fn a_picture_of_the_same_size_stops_the_clock() {
    // The sheet was closed at the height with which it opens. Its client is
    // asked all the same, and what it draws counts.
    for (owed, draws) in [(false, true), (true, true), (false, false), (true, false)] {
        let mut s = Stage::new();
        s.draws = draws;
        s.w.go(RUNNER, 60);
        s.commit += 1;
        s.w.sheet_picture(s.commit);
        s.w.go(CLOSED, 0);
        let size = |s: &Stage| {
            let c = s.w.copies[&ID].content;
            (c.w, c.h)
        };
        let (before, commit) = (size(&s), s.commit);
        if owed {
            s.w.d.unregister_controls(ID);
            s.super_space();
            s.bind().unwrap();
            s.turn();
        } else {
            s.super_space();
        }
        s.turn();
        assert_eq!((s.at(), size(&s)), (RUNNER, before));
        assert_eq!((s.asked, s.commit > commit), (!draws, draws));
        s.wait(3500);
        assert_eq!(s.failed, usize::from(!draws), "{owed}");
        if draws {
            s.letters(&[A]);
            assert_eq!((s.heard(), s.at()), (vec![(ID, A)], RUNNER));
        }
    }
}
#[test]
fn a_prompt_during_the_wait_is_no_failure() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A]);
    s.wait(2500);
    s.seat(false);
    assert_eq!(s.w.d.start_deadline(), u64::MAX);
    s.wait(60_000);
    assert_eq!((s.failed, s.at()), (0, RUNNER));
    s.seat(true);
    // It has its whole time again, and nothing from before the prompt waits.
    s.wait(2900);
    assert_eq!(s.failed, 0);
    s.draw();
    s.turn();
    s.turn();
    assert!(s.got.is_empty());
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, B)]);
}
#[test]
fn the_lock_ends_the_wait_and_the_owed_press() {
    for lock_first in [true, false] {
        // The wait.
        let mut s = Stage::new();
        s.draws = false;
        s.super_space();
        s.letters(&[A]);
        s.locks(lock_first);
        s.unlocks(lock_first);
        assert_eq!(s.at(), CLOSED);
        s.letters(&[B]);
        s.wait(9000);
        assert_eq!((s.heard(), s.failed), (vec![(1, B)], 0));
        // The press, while a connection could tell of the lock.
        let mut s = Stage::bare();
        s.w.d.lease(true);
        s.super_space();
        s.locks(lock_first);
        s.unlocks(lock_first);
        s.bind_launcher().unwrap();
        s.turn();
        assert!(s.told.is_empty() && s.w.d.focused(1));
        // And without one any other screen ends it, in whichever order.
        let mut s = Stage::bare();
        s.w.d.lease(lock_first);
        s.super_space();
        s.seat(false);
        s.w.d.lease(false);
        s.seat(true);
        s.bind_launcher().unwrap();
        s.turn();
        assert!(s.told.is_empty() && s.w.d.focused(1));
    }
    // A prompt alone does not end it while there is a connection.
    let mut s = Stage::bare();
    s.w.d.lease(true);
    s.super_space();
    s.seat(false);
    s.seat(true);
    s.bind_launcher().unwrap();
    s.turn();
    assert_eq!(s.told, [(LAUNCHER, BEGIN)]);
}
impl Stage {
    fn locks(&mut self, lock_first: bool) {
        for lock in [lock_first, !lock_first] {
            if lock {
                self.lock(true)
            } else {
                self.seat(false)
            }
        }
    }
    fn unlocks(&mut self, seat_first: bool) {
        for seat in [seat_first, !seat_first] {
            if seat {
                self.seat(true)
            } else {
                self.lock(false)
            }
        }
    }
}
#[test]
fn a_hung_window_form_brings_the_launcher() {
    let mut s = Stage::window();
    s.draws = false;
    s.super_space();
    assert!(s.sheet_has_keys() && s.asked && s.at() == WINDOW);
    s.letters(&[A]);
    s.wait(3000);
    assert_eq!(s.failed, 1);
    s.bind_launcher().unwrap();
    s.turn();
    assert_eq!(
        (s.told.as_slice(), s.heard()),
        (&[(LAUNCHER, BEGIN)][..], vec![])
    );
    // One that the person has covered again has nothing to draw.
    let mut s = Stage::window();
    s.draws = false;
    s.super_space();
    s.w.set(4, FULLSCREEN);
    s.activate(9999, 4).unwrap();
    s.bind_switcher();
    s.key(TAB, mods::SUPER);
    s.event(KEY, 0xe3, 0, 0);
    s.activate(SWITCHER, 4).unwrap();
    assert!(s.w.d.hides(ID));
    s.wait(9000);
    assert_eq!(s.failed, 0);
    // It could not draw meanwhile, so it has a second at least when it shows.
    let mut s = Stage::window();
    s.draws = false;
    s.super_space();
    s.wait(2900);
    s.bind_switcher();
    for (to, wait) in [(4, 5000), (ID, 900)] {
        s.key(TAB, mods::SUPER);
        s.event(KEY, 0xe3, 0, 0);
        s.w.set(4, [NORMAL, FULLSCREEN][usize::from(to == 4)]);
        s.activate(SWITCHER, to).unwrap();
        assert_eq!(s.w.d.hides(ID), to == 4);
        s.wait(wait);
        assert_eq!(s.failed, 0);
    }
    s.wait(200);
    assert_eq!(s.failed, 1);
}
#[test]
fn the_owed_press_shows_the_launcher() {
    let mut s = Stage::bare();
    s.super_space();
    s.letters(&[A]);
    s.wait(9000);
    assert!(s.nobody());
    s.bind_launcher().unwrap();
    s.turn();
    assert_eq!(s.told, [(LAUNCHER, BEGIN)]);
    s.launcher_shows();
    assert!(s.w.d.focused(LAUNCHER));
    // Its end gives the keys to the window from before.
    s.key(ESCAPE, 0);
    assert!(s.w.d.focused(1));
    s.pause();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(1, B)]);
    // After ten seconds nobody gets the press, and the window in front has the keys.
    let mut s = Stage::bare();
    s.super_space();
    s.wait(10_000);
    s.bind_launcher().unwrap();
    s.turn();
    s.letters(&[A]);
    assert!(s.told.is_empty() && s.w.d.focused(1));
    assert_eq!(s.typed(1), [A]);
    s.got.clear();
    // Pressed again it is the launcher's as always.
    s.super_space();
    assert_eq!(s.told, [(LAUNCHER, BEGIN)]);
    s.key(ESCAPE, 0);
    s.pause();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(1, B)]);
    // The sheet gets it in the same way.
    let mut s = Stage::bare();
    s.super_space();
    s.letters(&[A]);
    s.w.owner();
    s.w.go(CLOSED, 60);
    s.w.d.lease(true);
    s.draws = false;
    s.bind().unwrap();
    s.turn();
    assert_eq!(s.at(), RUNNER);
    s.pause();
    s.letters(&[B]);
    s.draw();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(ID, B)]);
}
#[test]
fn an_owner_that_ends_in_the_wait_owes_the_press() {
    let mut s = Stage::new();
    s.draws = false;
    let before = s.w.others();
    s.super_space();
    s.end();
    s.turn();
    assert!(s.nobody() && s.w.others() == before);
    s.letters(&[A]);
    s.bind_launcher().unwrap();
    s.turn();
    assert_eq!(
        (s.told.as_slice(), s.heard()),
        (&[(LAUNCHER, BEGIN)][..], vec![])
    );
    // One that ends later owes nothing. But who types into it has not chosen
    // the window behind.
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A]);
    s.end();
    s.turn();
    s.letters(&[B]);
    s.bind_launcher().unwrap();
    s.turn();
    assert!(s.nobody() && s.told.is_empty());
    s.click_in(1);
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(ID, A), (1, C)]);
}
/// The boot of `desktop --headless` shows both ends, see xtask/src/desktop/sheet.rs.
#[test]
fn whose_the_keys_are_when_its_program_ends() {
    {
        for by_the_key in [true, false] {
            let mut s = Stage::new();
            s.super_space();
            s.letters(&[A]);
            if !by_the_key {
                // The lock ends the hold, and then the program opens it.
                s.lock(true);
                s.lock(false);
                s.w.go(CONVERSATION, 400);
                s.turn();
                assert!(s.sheet_has_keys());
            }
            s.w.d.retire_surface(ID, s.now);
            s.end();
            s.turn();
            assert_eq!(s.nobody(), by_the_key);
            s.letters(&[B]);
            s.key(ESCAPE, 0);
            assert!(s.w.d.focused(1));
            s.pause();
            s.letters(&[C]);
            assert_eq!(s.heard(), [(ID, A), (1, C)], "{by_the_key}");
            // Nothing is left of it for the next window.
            s.comes(20);
            assert!(s.w.d.focused(20));
        }
    }
}
#[test]
fn super_space_without_a_starter_reaches_no_window() {
    let mut s = Stage::bare();
    s.event(KEY, C, 1, 0);
    s.got.clear();
    s.super_space();
    s.letters(&[A, ENTER, SPACE]);
    s.event(KEY, C, 0, 0);
    // Nor a window that comes now, or that a program brings forward.
    s.comes(20);
    s.activate(9999, 2).unwrap();
    s.w.d.reopen_bound(&s.w.l, 7, 3).unwrap();
    s.letters(&[B]);
    assert!(s.got.is_empty() && s.nobody());
    assert_eq!(s.w.d.front(), Some(3));
    // Escape, and it was never pressed.
    s.key(ESCAPE, 0);
    assert!(s.w.d.focused(1));
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(1, C)]);
    // A click on the desk, and the press is over.
    let mut s = Stage::bare();
    s.w.desktop(4);
    s.super_space();
    s.click(900, 500);
    s.bind_launcher().unwrap();
    s.turn();
    assert!(s.told.is_empty());
    // A window that comes then has the keys as always.
    s.comes(20);
    assert!(s.w.d.focused(20));
    // Nobody had them, so nobody has them after Escape.
    let mut s = Stage::bare();
    s.w.d.scene.as_mut().unwrap().focused = false;
    s.super_space();
    s.key(ESCAPE, 0);
    assert!(s.nobody());
}
#[test]
fn super_space_brings_the_window_form_forward() {
    for (other, minimised) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut s = Stage::window();
        if minimised {
            s.w.set(ID, MINIMIZED);
        }
        if other {
            s.w.ask(ID, MOVE_TO, 3);
        }
        s.draws = false;
        s.super_space();
        assert_eq!(s.w.d.desktop(), if other { 3 } else { 1 });
        assert!(s.sheet_has_keys() && s.at() == WINDOW && s.w.d.top() == 0);
        s.letters(&[A]);
        assert!(s.got.is_empty() && s.asked);
        s.draw();
        s.turn();
        s.turn();
        assert_eq!(s.heard(), [(ID, A)]);
        // Now it is a window like others: a new one has the keys.
        s.comes(20);
        s.pause();
        s.letters(&[B]);
        assert_eq!(s.typed(20), [B]);
    }
    // In front already: a key that is down in it is not lost.
    let mut s = Stage::window();
    s.super_space();
    s.event(KEY, A, 1, 0);
    s.draws = false;
    s.super_space();
    s.event(KEY, A, 0, 0);
    assert_eq!(
        s.got.last().map(|(id, k)| (*id, k.code, k.value)),
        Some((ID, A, 0))
    );
    // Escape leaves it where it is, and the window from before has the keys.
    let mut s = Stage::window();
    s.draws = false;
    s.super_space();
    s.key(ESCAPE, 0);
    s.letters(&[B]);
    assert_eq!((s.heard(), s.at()), (vec![(1, B)], WINDOW));
}
#[test]
fn the_key_goes_to_the_launcher_until_the_sheet_has_it() {
    let mut s = Stage::of(World::with_sheet());
    s.w.ask(1, ACTIVATE, 0);
    s.bind_launcher().unwrap();
    s.super_space();
    assert_eq!(
        (s.told.as_slice(), s.at()),
        (&[(LAUNCHER, BEGIN)][..], CLOSED)
    );
    s.key(ESCAPE, 0);
    // The two cannot both have it.
    assert_eq!(s.bind(), Err(BUSY));
    s.w.d.request_start(&s.w.l, s.now).unwrap();
    s.turn();
    assert_eq!(s.told.last(), Some(&(LAUNCHER, BEGIN)));
    s.w.d.unregister_controls(LAUNCHER);
    s.bind().unwrap();
    assert_eq!(s.bind_launcher(), Err(BUSY));
    s.told.clear();
    // The button of the bar opens it and never closes it.
    for _ in 0..2 {
        s.w.d.request_start(&s.w.l, s.now).unwrap();
        s.turn();
        s.turn();
        assert!(s.sheet_has_keys() && s.at() == RUNNER);
    }
    s.click_in(1);
    s.w.d.request_start(&s.w.l, s.now).unwrap();
    s.turn();
    assert!(s.sheet_has_keys() && s.told.is_empty());
    // Also on the desktop of a window that was chosen before that.
    s.click_in(1);
    s.key(0x20, mods::SUPER);
    assert!(s.sheet_has_keys());
    s.w.d.request_start(&s.w.l, s.now).unwrap();
    s.turn();
    s.key(0x1e, mods::SUPER);
    assert!(s.sheet_has_keys());
    // Fewer rights do not take the key from the sheet, and its end does.
    s.w.d.keep_keys(ID, place());
    assert!(s.w.d.controls.starter().is_some());
    s.w.d.keep_keys(ID, Grants::default());
    assert!(s.w.d.controls.starter().is_none());
    s.bind().unwrap();
    s.end();
    assert!(s.w.d.controls.starter().is_none());
}
#[test]
fn only_the_sheet_binds_the_key_by_its_place() {
    let mut s = Stage::of(World::with_sheet());
    // A window with every other right, or the right place but another surface.
    let every = Grants {
        sheet: false,
        roles: 0,
        ..grants()
    };
    let q = chord(SPACE, BEGIN);
    assert_eq!(s.w.d.bind_key(ID, every, &q), Err(UNAVAILABLE));
    assert_eq!(s.w.d.bind_key(1, place(), &q), Err(UNAVAILABLE));
    // And no other key.
    assert_eq!(
        s.w.d.bind_key(ID, place(), &chord(TAB, BEGIN)),
        Err(UNAVAILABLE)
    );
    assert_eq!(
        s.w.d.bind_key(ID, place(), &chord(SPACE, 9)),
        Err(UNAVAILABLE)
    );
    s.bind().unwrap();
    s.w.d.bind_key(ID, place(), &chord(SPACE, 0)).unwrap();
    assert!(s.w.d.controls.starter().is_none());
    assert!(place().role(SHEET));
}
#[test]
fn a_click_below_keeps_it_open() {
    let mut s = Stage::new();
    s.super_space();
    s.click_in(1);
    assert!(s.w.d.focused(1) && s.at() == RUNNER && s.w.d.visible(ID));
    s.letters(&[A]);
    // A new window has the keys as always, below the sheet.
    s.comes(20);
    assert!(s.w.d.focused(20) && s.w.above(ID, 20));
    s.super_space();
    assert_eq!(s.at(), CLOSED);
    s.pause();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(1, A), (20, B)]);
    // In the wait the click is a choice as well. The program still has to draw.
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A]);
    s.click_in(1);
    s.letters(&[B]);
    assert_eq!((s.heard(), s.at()), (vec![(1, B)], RUNNER));
    s.wait(3000);
    assert_eq!(s.failed, 1);
    s.letters(&[C]);
    s.bind_launcher().unwrap();
    s.turn();
    assert!(s.told.is_empty());
    assert_eq!(s.heard(), [(1, B), (1, C)]);
    // Without a picture it closes, as that would come over the window.
    let mut s = Stage::undrawn();
    s.super_space();
    s.click_in(1);
    assert_eq!(s.at(), CLOSED);
    s.draw();
    s.turn();
    assert!(s.w.d.focused(1));
    // A click in the sheet or on the bar chooses no window.
    let mut s = Stage::new();
    s.super_space();
    s.click_in(ID);
    s.click(900, 1065);
    s.comes(20);
    s.letters(&[A]);
    assert_eq!(s.heard(), [(ID, A)]);
}
#[test]
fn a_window_that_comes_by_itself_has_no_keys() {
    let mut s = Stage::new();
    s.super_space();
    s.event(KEY, A, 1, 0);
    // A new one, a dialog, one that a program brings, and one of the broker.
    s.comes(20);
    let dialog = s.w.child(1, DIALOG, (50, 150));
    s.w.picture(dialog);
    s.activate(9999, 2).unwrap();
    s.w.d.reopen_bound(&s.w.l, 7, 3).unwrap();
    s.turn();
    assert!(s.sheet_has_keys() && s.w.above(3, 2) && s.w.above(2, 20));
    s.w.set(4, MINIMIZED);
    assert!(s.sheet_has_keys());
    // Nothing is stuck in it by that.
    s.event(KEY, A, 0, 0);
    let all: Vec<_> = s.got.iter().map(|(id, k)| (*id, k.value)).collect();
    assert_eq!(all, [(ID, 1), (ID, 0)]);
    // When it closes the window from before is in front.
    s.super_space();
    assert!(s.w.d.focused(dialog) || s.w.d.focused(1));
    // What its program brings is what the person asked it for.
    let mut s = Stage::new();
    s.super_space();
    s.activate(ID, 2).unwrap();
    s.letters(&[B]);
    assert_eq!((s.heard(), s.at()), (vec![(2, B)], RUNNER));
    // But not while the letters wait.
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.activate(ID, 2).unwrap();
    assert!(s.sheet_has_keys());
}
#[test]
fn closed_by_its_program_it_gives_the_keys_back() {
    // Escape is for the program once the sheet shows, and it closes itself.
    for by in 0..3 {
        for clicked_beside in [false, true] {
            let mut s = Stage::new();
            s.w.d.scene.as_mut().unwrap().focused = !clicked_beside;
            s.super_space();
            s.letters(&[A]);
            match by {
                0 => s.comes(20),
                1 => s.activate(9999, 2).unwrap(),
                _ => s.w.d.reopen_bound(&s.w.l, 7, 3).unwrap(),
            }
            s.key(ESCAPE, 0);
            s.w.go(CLOSED, 0);
            s.turn();
            s.pause();
            s.letters(&[B]);
            let mut want = vec![(ID, A), (ID, ESCAPE)];
            if !clicked_beside {
                want.push((1, B));
            }
            assert_eq!(s.heard(), want, "{by} {clicked_beside}");
            // It is over: a new window has the keys as always.
            s.comes(21);
            assert!(s.w.d.focused(21));
        }
    }
}
#[test]
fn as_a_window_it_keeps_the_keys() {
    let mut s = Stage::new();
    s.super_space();
    s.comes(20);
    s.w.go(WINDOW, 0);
    s.turn();
    s.letters(&[A]);
    assert_eq!((s.heard(), s.at()), (vec![(ID, A)], WINDOW));
}
#[test]
fn its_dialog_keeps_the_keys_when_another_window_comes_forward() {
    let mut s = Stage::new();
    s.super_space();
    let dialog = s.w.child(ID, DIALOG, (10, 200));
    s.w.picture(dialog);
    s.turn();
    s.activate(9999, 2).unwrap();
    s.letters(&[A]);
    assert_eq!(s.heard(), [(dialog, A)]);
    assert!(s.w.above(dialog, ID) && s.w.above(ID, 2));
}
#[test]
fn who_turns_to_the_bar_or_a_terminal_has_not_chosen_what_came_by_itself() {
    for (sheet, terminal) in [(false, false), (true, false), (true, true)] {
        let mut s = if sheet { Stage::new() } else { Stage::bare() };
        s.super_space();
        s.comes(20);
        if terminal {
            s.key(ENTER, mods::SUPER);
        } else {
            s.click(900, 1065);
            let menu = s.menu_of_the_bar();
            assert!(s.w.d.focused(menu));
            // The person only looks at it.
            s.w.d.retire_surface(menu, s.now);
            s.w.copies.remove(&menu);
            s.turn();
        }
        if sheet {
            assert!(s.sheet_has_keys());
            s.w.go(CLOSED, 0);
            s.turn();
        }
        s.pause();
        s.letters(&[A]);
        assert_eq!(s.heard(), [(1, A)], "{sheet} {terminal}");
    }
}
#[test]
fn who_turns_away_from_the_window_form_leaves_it_in_front() {
    for terminal in [false, true] {
        let mut s = Stage::window();
        s.draws = false;
        s.super_space();
        s.comes(20);
        if terminal {
            s.key(ENTER, mods::SUPER);
        } else {
            s.click(900, 1065);
            let menu = s.menu_of_the_bar();
            s.w.d.retire_surface(menu, s.now);
            s.w.copies.remove(&menu);
            s.turn();
        }
        assert!(s.sheet_has_keys() && s.w.above(1, 20), "{terminal}");
    }
}
#[test]
fn closed_for_want_of_room_it_leaves_the_keys_to_nobody() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A]);
    s.w.l.height = 250;
    s.turn();
    s.letters(&[B]);
    assert_eq!((s.at(), s.heard()), (CLOSED, vec![(ID, A)]));
    s.key(ESCAPE, 0);
    assert!(s.w.d.focused(1));
}
#[test]
fn the_bar_brings_what_was_clicked_after_the_press() {
    // Its request to an older click comes late.
    let mut s = Stage::new();
    s.super_space();
    s.activate(PANEL_ID, 2).unwrap();
    assert!(s.sheet_has_keys());
    s.click(900, 1065);
    s.activate(PANEL_ID, 2).unwrap();
    assert!(s.w.d.focused(2));
    // Whoever typed on since has not waited for it.
    let mut s = Stage::new();
    s.super_space();
    s.click(900, 1065);
    s.letters(&[A]);
    s.activate(PANEL_ID, 2).unwrap();
    assert!(s.sheet_has_keys());
    // The same while nobody has the key.
    let mut s = Stage::bare();
    s.super_space();
    s.activate(PANEL_ID, 2).unwrap();
    assert!(s.nobody());
    s.click(900, 1065);
    s.activate(PANEL_ID, 2).unwrap();
    assert!(s.w.d.focused(2));
    // The press is served between the click and what the bar asks for.
    let mut s = Stage::bare();
    s.super_space();
    s.click(900, 1065);
    s.w.owner();
    s.w.go(CLOSED, 60);
    s.w.d.lease(true);
    s.bind().unwrap();
    s.turn();
    assert!(s.sheet_has_keys());
    s.activate(PANEL_ID, 2).unwrap();
    assert!(s.w.d.focused(2));
    // Its button brings the sheet, and that is all the click was for.
    let mut s = Stage::new();
    s.super_space();
    s.click(900, 1065);
    s.w.d.request_start(&s.w.l, s.now).unwrap();
    s.w.d.reopen_bound(&s.w.l, 7, 2).unwrap();
    assert!(s.sheet_has_keys());
    // Its menu has the keys that it needs.
    let mut s = Stage::new();
    s.super_space();
    s.click(900, 1065);
    s.menu_of_the_bar();
    assert!(!s.sheet_has_keys() && !s.nobody());
}
#[test]
fn closing_gives_the_keys_back() {
    let mut s = Stage::new();
    s.super_space();
    // The window that came meanwhile was not chosen.
    s.comes(20);
    s.super_space();
    assert!(s.w.d.focused(1) && s.w.above(1, 20));
    // The window from before is gone.
    s.super_space();
    s.w.d.retire_surface(1, s.now);
    s.w.copies.remove(&1);
    s.turn();
    assert!(s.sheet_has_keys());
    s.super_space();
    assert!(s.w.d.focused(20));
    // On another desktop it is one of those.
    s.super_space();
    s.key(0x1f, mods::SUPER);
    assert!(s.sheet_has_keys() && s.w.d.desktop() == 2);
    s.super_space();
    assert!(matches!(s.w.d.keys(), Some(7 | 8)));
    // Its program closes it: no wait, no hold.
    s.super_space();
    s.w.go(CLOSED, 0);
    s.pause();
    s.letters(&[A]);
    assert!(matches!(s.heard()[..], [(7 | 8, A)]));
    // The window behind was never on the screen. The keys wait for it.
    let mut s = Stage::new();
    s.super_space();
    s.shows = false;
    s.w.ask(9, ACTIVATE, 0);
    s.super_space();
    s.letters(&[A]);
    assert!(s.got.is_empty());
    s.shows = true;
    s.turn();
    s.turn();
    assert_eq!(s.heard().len(), 1);
}
#[test]
fn what_its_program_asked_before_the_press_closes_nothing() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A]);
    s.w.go(CLOSED, 80);
    assert_eq!((s.at(), s.w.at()), (RUNNER, (RUNNER, 80)));
    // It is told where the sheet is, and draws it.
    s.asked = true;
    s.draw();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(ID, A)]);
    s.w.go(CLOSED, 0);
    assert!(s.at() == CLOSED && s.w.d.focused(1));
}
#[test]
fn lock_closes_it() {
    for lock_first in [true, false] {
        for owner_opens in [false, true] {
            let mut s = Stage::new();
            let before = s.w.others();
            if owner_opens {
                s.w.go(CONVERSATION, 400);
            } else {
                s.super_space();
            }
            s.locks(lock_first);
            assert_eq!((s.at(), s.w.others()), (CLOSED, before.clone()));
            // Nothing opens it while the screen is locked, and nothing after.
            assert_eq!(s.w.try_go(RUNNER, 60), Err(UNAVAILABLE));
            s.unlocks(lock_first);
            s.wait(500);
            assert_eq!((s.at(), s.w.others()), (CLOSED, before));
            assert!(s.w.d.focused(1));
            s.letters(&[A]);
            assert_eq!(s.heard(), [(1, A)]);
            s.super_space();
            assert!(s.sheet_has_keys());
        }
    }
    // Between the two words that it is unlocked the press waits for the second.
    let mut s = Stage::new();
    s.locks(true);
    s.seat(true);
    assert_eq!(s.w.try_go(RUNNER, 60), Err(UNAVAILABLE));
    s.super_space();
    assert!(s.at() == CLOSED && s.nobody());
    s.lock(false);
    s.turn();
    assert_eq!(s.at(), RUNNER);
    // The window form is a window: the lock leaves it alone.
    let mut s = Stage::window();
    s.draws = false;
    s.super_space();
    s.locks(true);
    s.unlocks(true);
    assert_eq!(s.at(), WINDOW);
    assert!(s.w.d.focused(1));
    // Only the connection of the sheet can say it, and it ends with that one.
    let mut s = Stage::new();
    s.lock(true);
    s.w.d.lease(false);
    assert_eq!(s.w.d.lock(&s.w.l, true), Err(UNAVAILABLE));
    s.super_space();
    assert_eq!(s.at(), RUNNER);
}
#[test]
fn a_prompt_freezes_it() {
    let mut s = Stage::new();
    s.super_space();
    let before = (s.w.others(), s.w.at());
    s.seat(false);
    s.super_space();
    s.letters(&[A]);
    s.wait(60_000);
    s.seat(true);
    assert_eq!((s.w.others(), s.w.at()), before);
    assert!(s.sheet_has_keys() && s.got.is_empty());
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, B)]);
}
#[test]
fn a_window_that_goes_fullscreen_closes_it() {
    // By its own wish, by its first picture, and by the bar.
    for how in 0..3 {
        let mut s = Stage::new();
        s.super_space();
        s.click_in(1);
        assert_eq!(s.at(), RUNNER);
        let id = if how == 1 { 20 } else { 1 };
        match how {
            0 => {
                let g = s.w.d.request_fullscreen(&s.w.l, 1, true).unwrap();
                s.w.tell(1, g);
            }
            1 => {
                let mut g = frame(400, 300, 300, 300);
                (g.mode, g.content) = (FULLSCREEN, whole());
                s.w.open(20, g);
            }
            _ => s.w.set(1, FULLSCREEN),
        }
        s.turn();
        assert!(s.at() == CLOSED && s.w.d.focused(id), "{how}");
    }
    // One that a program sends there does not take the keys by it.
    let mut s = Stage::new();
    s.super_space();
    s.w.set(1, FULLSCREEN);
    assert!(s.sheet_has_keys() && s.at() == RUNNER && s.w.d.top() == 0);
}
fn whole() -> Rect {
    Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    }
}
#[test]
fn over_a_fullscreen_window_it_makes_no_room() {
    let mut s = Stage::new();
    s.w.ask(4, ACTIVATE, 0);
    s.w.set(4, FULLSCREEN);
    s.w.resizes.clear();
    let before = s.w.others();
    s.super_space();
    assert_eq!((s.w.at(), s.w.d.top()), ((RUNNER, 60), 0));
    assert_eq!(s.w.place(ID), (0, 0, 1920, 60));
    assert!(s.w.above(ID, 4) && s.sheet_has_keys());
    let resized = |s: &Stage| s.w.resizes.iter().any(|r| r.0 != ID);
    assert!(!resized(&s) && s.w.others() == before);
    s.w.go(CONVERSATION, 400);
    assert_eq!((s.w.at(), s.w.d.top()), ((CONVERSATION, 400), 0));
    // Where no window is fullscreen they make room, and back.
    s.key(0x1f, mods::SUPER);
    assert_eq!((s.w.at(), s.w.d.top()), ((CONVERSATION, 400), 400));
    s.key(0x1e, mods::SUPER);
    assert_eq!((s.w.at(), s.w.d.top()), ((CONVERSATION, 400), 0));
    s.super_space();
    assert!(s.at() == CLOSED && s.w.d.focused(4));
    // It ends its fullscreen while the sheet is open.
    s.super_space();
    s.click_in(4);
    let g = s.w.d.request_fullscreen(&s.w.l, 4, false).unwrap();
    s.w.tell(4, g);
    s.turn();
    assert_eq!((s.at(), s.w.d.top()), (RUNNER, s.w.at().1));
    assert!(s.w.d.top() > 0);
}
#[test]
fn another_choice_ends_the_wait() {
    // The switcher: the letters are for the window that it names.
    let mut s = Stage::new();
    s.bind_switcher();
    s.draws = false;
    s.super_space();
    s.letters(&[A]);
    s.event(KEY, TAB, 1, mods::SUPER);
    s.event(KEY, 0xe3, 0, 0);
    s.letters(&[B]);
    s.draw();
    s.turn();
    s.turn();
    assert!(s.got.is_empty());
    assert_eq!(s.told, [(SWITCHER, BEGIN), (SWITCHER, ACCEPT)]);
    s.activate(SWITCHER, 2).unwrap();
    s.turn();
    assert_eq!((s.heard(), s.at()), (vec![(2, B)], RUNNER));
    // Its answer to an older choice changes nothing.
    let mut s = Stage::new();
    s.bind_switcher();
    s.draws = false;
    s.event(KEY, TAB, 1, mods::SUPER);
    s.event(KEY, 0xe3, 0, 0);
    s.super_space();
    assert!(s.activate(SWITCHER, 2).is_err());
    s.letters(&[A]);
    assert!(s.sheet_has_keys() && s.got.is_empty());
    // A desktop leaves the sheet in front, and it still waits. Without a sheet
    // the desktop is the choice.
    s.key(0x1f, mods::SUPER);
    s.letters(&[B]);
    s.draw();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(ID, A), (ID, B)]);
    let mut s = Stage::bare();
    s.super_space();
    s.key(0x1f, mods::SUPER);
    s.turn();
    s.letters(&[A]);
    assert!(matches!(s.heard()[..], [(7 | 8, A)]));
    // A shortcut for the window in front chooses nothing, as none has the keys.
    let mut s = Stage::bare();
    s.super_space();
    s.key(0x20, mods::SUPER | mods::SHIFT);
    s.key(0x10, mods::SUPER);
    s.letters(&[A]);
    assert!(s.nobody() && s.got.is_empty() && s.w.d.on_desktop(1));
    // A terminal. Until it is there the letters are for nobody.
    let mut s = Stage::undrawn();
    s.super_space();
    s.key(ENTER, mods::SUPER);
    s.letters(&[A]);
    assert_eq!((s.told.as_slice(), s.at()), (&[(ID, TERMINAL)][..], CLOSED));
    s.comes(20);
    s.pause();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(20, B)]);
}
/// Escape is for the switcher's choice until two seconds after it, and then it
/// undoes Super+Space.
#[test]
fn escape_after_a_choice_without_an_answer() {
    for (after, undone) in [(2000, false), (2001, true)] {
        let mut s = Stage::bare();
        s.bind_switcher();
        s.super_space();
        s.event(KEY, TAB, 1, mods::SUPER);
        let choice = s.now + MS;
        s.event(KEY, 0xe3, 0, 0);
        assert_eq!(s.told, [(SWITCHER, BEGIN), (SWITCHER, ACCEPT)]);
        // windowd reads it before it has dropped what waited.
        s.now = choice + (after - 1) * MS;
        s.event(KEY, ESCAPE, 1, 0);
        assert_eq!(s.w.d.controls.hold.is_none(), undone, "{after} ms");
        assert!(s.got.is_empty());
    }
}
/// A change of form ends what the sheet had, and it keeps the keys. So nothing
/// else tells its program.
#[test]
fn a_form_that_keeps_the_keys_hears_what_it_lost() {
    for (from, to) in [(WINDOW, RUNNER), (RUNNER, WINDOW), (CONVERSATION, WINDOW)] {
        for mode in [FREE_POINTER, CONFINED, RELATIVE] {
            for down in [false, true] {
                let mut w = World::with_sheet();
                w.go(from, 60);
                w.d.constrain(ID, mode).unwrap();
                if down {
                    w.events(&[(KEY, A, 1)], false);
                }
                w.go(to, 60);
                assert!(w.d.focused(ID) && w.d.pointer.mode == FREE_POINTER);
                let pointer = mode != FREE_POINTER;
                let want = Reset {
                    pointer,
                    keys: down,
                };
                let told = w.d.take_reset(ID);
                assert_eq!(told, (pointer || down).then_some(want));
                assert_eq!(w.d.take_reset(ID), None);
            }
        }
    }
    // Only a new height changes nothing.
    let mut w = World::with_sheet();
    w.go(RUNNER, 60);
    w.d.constrain(ID, RELATIVE).unwrap();
    w.go(CONVERSATION, 300);
    assert_eq!((w.d.pointer.mode, w.d.take_reset(ID)), (RELATIVE, None));
    // Closed it has not the keys, and hears that.
    w.go(CLOSED, 0);
    assert_eq!(w.d.take_reset(ID), None);
    w.go(WINDOW, 0);
    w.d.constrain(ID, RELATIVE).unwrap();
    w.go(RUNNER, 60);
    w.ask(1, ACTIVATE, 0);
    assert_eq!(w.d.take_reset(ID), None);
    // Nothing is kept for a surface that goes.
    w.d.constrain(1, FREE_POINTER).unwrap();
    w.go(WINDOW, 0);
    w.ask(ID, ACTIVATE, 0);
    w.d.constrain(ID, RELATIVE).unwrap();
    w.go(RUNNER, 60);
    w.d.remove_surface(ID);
    assert!(w.d.resets.is_empty());
}

#[test]
fn what_is_down_before_the_key_is_for_nobody() {
    // In the window in front, when the window form comes or nobody has the key.
    for bare in [false, true] {
        let mut s = if bare { Stage::bare() } else { Stage::window() };
        s.draws = false;
        s.event(KEY, C, 1, 0);
        s.w.d.constrain(1, RELATIVE).unwrap();
        s.got.clear();
        s.super_space();
        assert_eq!(s.w.d.pointer.mode, FREE_POINTER);
        s.event(KEY, C, 0, 0);
        if !bare {
            s.draw();
            s.turn();
            s.turn();
        }
        assert!(s.got.is_empty(), "{bare}");
    }
    // Space itself is no key of any window: not its repeats, nor its release.
    let mut s = Stage::new();
    s.super_space();
    s.event(KEY, SPACE, 1, mods::SUPER);
    s.event(KEY, SPACE, 2, mods::SUPER);
    // Super can go up first.
    s.event(KEY, SPACE, 2, 0);
    s.event(KEY, SPACE, 0, 0);
    assert!(s.w.d.focused(1) && s.got.is_empty());
}
#[test]
fn a_menu_and_the_key() {
    // Nobody has the key, and the menu goes all the same.
    let mut s = Stage::bare();
    s.key(ESCAPE, mods::SUPER);
    assert!(s.w.d.menu_open());
    s.super_space();
    assert!(!s.w.d.menu_open() && s.nobody());
    // Escape in the menu of the window form ends only the menu.
    let mut s = Stage::window();
    s.draws = false;
    s.super_space();
    s.key(ESCAPE, mods::SUPER);
    assert!(s.w.d.menu_open());
    s.key(ESCAPE, 0);
    assert!(!s.w.d.menu_open() && s.sheet_has_keys());
    s.key(ESCAPE, 0);
    assert!(s.w.d.focused(1) && s.got.is_empty());
}
#[test]
fn its_own_dialog_has_the_keys_and_a_menu_of_the_bar_has_not() {
    let mut s = Stage::new();
    s.super_space();
    let dialog = s.w.child(ID, DIALOG, (10, 200));
    s.w.picture(dialog);
    s.turn();
    assert!(s.w.d.focused(dialog));
    s.letters(&[A]);
    assert_eq!(s.heard(), [(dialog, A)]);
    // Nobody has clicked on the bar.
    let mut s = Stage::new();
    s.super_space();
    s.menu_of_the_bar();
    assert!(s.sheet_has_keys());
}
#[test]
fn a_screen_too_low_for_it_gives_the_keys_to_nobody() {
    let mut s = Stage::new();
    let height = std::mem::replace(&mut s.w.l.height, 250);
    s.super_space();
    s.letters(&[A]);
    assert!(s.at() == CLOSED && s.nobody() && s.got.is_empty());
    s.w.l.height = height;
    s.key(ESCAPE, 0);
    assert!(s.w.d.focused(1));
}
#[test]
fn a_surface_that_only_goes_leaves_the_keys_to_nobody() {
    let mut s = Stage::new();
    s.super_space();
    s.w.d.remove_surface(ID);
    s.w.copies.remove(&ID);
    s.comes(20);
    s.letters(&[A]);
    assert!(s.nobody() && s.got.is_empty());
    s.key(ESCAPE, 0);
    assert!(s.w.d.focused(1));
}
#[test]
fn an_owed_press_waits_for_the_end_of_a_prompt() {
    let mut s = Stage::new();
    s.w.d.unregister_controls(ID);
    s.draws = false;
    s.super_space();
    s.seat(false);
    s.bind().unwrap();
    s.turn();
    assert_eq!(s.at(), CLOSED);
    s.seat(true);
    assert_eq!(s.at(), RUNNER);
    s.letters(&[A]);
    s.draw();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(ID, A)]);
}
/// The loop can read both messages of the seat in one turn.
#[test]
fn a_seat_that_is_away_for_less_than_a_turn() {
    let away = |s: &mut Stage| {
        for enabled in [false, true] {
            s.epoch += 1;
            s.w.d.state(state(s.epoch, enabled)).unwrap();
        }
    };
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A]);
    s.wait(1000);
    away(&mut s);
    s.wait(2900);
    assert_eq!(s.failed, 0);
    // And what was typed before it does not wait any more.
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A]);
    away(&mut s);
    s.draw();
    s.turn();
    s.turn();
    assert!(s.sheet_has_keys() && s.got.is_empty());
    // Nobody could tell of a lock, so the press is over.
    let mut s = Stage::bare();
    s.super_space();
    away(&mut s);
    s.bind_launcher().unwrap();
    s.turn();
    assert!(s.told.is_empty() && s.w.d.focused(1));
}
#[test]
fn it_is_asked_once() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    assert!(std::mem::take(&mut s.asked));
    for _ in 0..3 {
        s.super_space();
        s.super_space();
        assert!(!s.asked);
    }
}
#[test]
fn a_dialog_that_is_not_on_the_screen_gets_no_letters_yet() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A]);
    s.draw();
    // The picture of the sheet is on the screen, and that of its dialog is late.
    s.w.turn();
    show_all(&mut s.w.d);
    s.shows = false;
    let dialog = s.w.child(ID, DIALOG, (10, 200));
    s.w.picture(dialog);
    s.turn();
    assert!(s.w.d.keys() == Some(dialog) && s.got.is_empty());
    s.shows = true;
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(dialog, A)]);
}
/// Today nobody has a sheet. Then no message waits, however many there are.
#[test]
fn without_a_sheet_nothing_waits_for_a_word() {
    let may = |s: &Stage| {
        let mut quiet = crate::outbox::Quiet::default();
        let mut turn = |now| {
            quiet.turn(now, s.w.d.has_sheet());
            (0..100).filter(|_| quiet.tell()).count()
        };
        // The second turn is the first that comes a second after the last.
        (turn(1) + turn(2), turn(3))
    };
    let mut s = Stage::bare();
    s.bind_launcher().unwrap();
    s.super_space();
    assert_eq!(may(&s), (200, 100));
    let mut s = Stage::new();
    assert_eq!(may(&s), (200, 0));
    s.end();
    assert_eq!(may(&s), (200, 100));
}
#[test]
fn a_program_that_switches_the_desktop_chooses_no_window() {
    let mut s = Stage::bare();
    s.super_space();
    s.manage(9999, SWITCH, 0, 2).unwrap();
    s.letters(&[A]);
    assert!(s.w.d.desktop() == 2 && s.nobody() && s.got.is_empty());
    // The bar does after a click on it.
    s.click(900, 1065);
    s.manage(PANEL_ID, SWITCH, 0, 1).unwrap();
    s.pause();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(1, B)]);
}
#[test]
fn the_bar_opens_nothing_on_a_locked_screen() {
    let mut s = Stage::new();
    s.lock(true);
    assert_eq!(s.w.d.request_start(&s.w.l, s.now), Err(UNAVAILABLE));
    s.turn();
    assert_eq!(s.at(), CLOSED);
}

/// Only the broker that holds the sheet's place, and only about that place.
#[test]
fn who_may_say_that_the_screen_is_locked() {
    use sumi_proto::{
        ACCESS_DENIED, BAD_MESSAGE, NOT_FOUND, Stamp,
        window::admission::{Binding, locked},
    };
    let mut s = Stage::new();
    s.super_space();
    let broker = Stamp {
        pid: 40,
        app: 4,
        uid: 1,
        ..Default::default()
    };
    let other = Stamp { pid: 41, ..broker };
    let place = Binding {
        generation: 7,
        launch: ID,
        pid: 90,
        app: 9,
        uid: 1,
    };
    let mut msg = locked(place, true);
    sumi_proto::header::set_txid(&mut msg, 5).unwrap();
    let l = s.w.l.clone();
    let mut ask_with = |handles, broker: Option<&Stamp>, from, place, msg: &[u8]| {
        let done = s.w.d.lock_by(&l, broker, from, place, handles, msg);
        assert_eq!(s.w.d.spaces.open_sheet().is_none(), done == sumi_proto::OK);
        done
    };
    let mine = Some(place);
    let given = ask_with(1, Some(&broker), &broker, mine, &msg);
    assert_eq!(given, BAD_MESSAGE);
    let mut ask =
        |broker: Option<&Stamp>, from, place, msg: &[u8]| ask_with(0, broker, from, place, msg);
    assert_eq!(ask(None, &broker, mine, &msg), ACCESS_DENIED);
    assert_eq!(ask(Some(&broker), &other, mine, &msg), ACCESS_DENIED);
    assert_eq!(ask(Some(&broker), &broker, None, &msg), NOT_FOUND);
    let next = Some(Binding { pid: 91, ..place });
    assert_eq!(ask(Some(&broker), &broker, next, &msg), NOT_FOUND);
    let short = ask(Some(&broker), &broker, mine, &msg[..52]);
    assert_eq!(short, BAD_MESSAGE);
    assert_eq!(ask(Some(&broker), &broker, mine, &msg), sumi_proto::OK);
}

/// The loop, the hub and the client are built for Sumi only, so their text is
/// held here, whole statements. This goes when the walk of `desktop --headless`
/// has passed with a sheet that hangs and one that is locked.
#[test]
fn what_only_a_boot_runs_asks_the_desk() {
    use crate::tests::listing::{holds, part};
    let program = include_str!("../../program.rs");
    holds(
        &part(program, "fn run(", "\n        // A cursor never waits"),
        &[
            "let motion = !std::env::args().skip(1).any(|s| s == \"--no-motion\"); \
             desk.set_motion(motion); let mut ready = false;",
            "let until = until .min(hub.deadline())",
            ".min(desk.start_deadline())",
            ".min(desk.pull_deadline()) \
             .min(pace.step(desk.sliding(), sumi_rt::clock_get))",
            "desk.set_motion(motion); seat = SeatState {",
            // The press is served and a hung sheet goes before anybody hears of
            // it. `windowd` goes on, and the keys come after the focus.
            "if desk.start_turn(layout, sumi_rt::clock_get()).is_some() \
             && let Some(conn) = hub.sheet() { \
             // Its broker sees the end of the connection, and starts another one. \
             let _ = debug_write(log, \"sheet drew nothing for 3 s\"); \
             let mut dispatch = hub::Dispatch { hub: &mut hub, layout, desk: &mut desk, }; \
             server.close(conn, &mut dispatch); } \
             if let Some(route) = desk.take_launcher_begin() { hub.route(vec![route]); } \
             hub.step(&mut desk, layout, &seat);",
            "if let Some(route) = desk.take_kept(sumi_rt::clock_get()) { \
             hub.route(vec![route]); hub.step(&mut desk, layout, &seat); }",
        ],
    );
    let hub = include_str!("../../program/hub.rs");
    holds(
        &part(hub, "BIND | BIND_DIRECT", "EXIT | starting::LATE => {"),
        &[
            "let direct = h.ordinal == BIND_DIRECT;",
            "let sheet = self.sheet() == Some(conn);",
            ".map(|s| (s.binding, s.component.is_some() || s.sheet, s.direct)); \
             self.limits.bind_lease(sheet, live, b, direct)?;",
        ],
    );
    holds(
        &part(hub, "pub fn sheet(", "\n    fn measure("),
        &[
            "self.slots.iter().find(|s| s.sheet).map(|s| s.owner) }",
            // Each turn, so a place that is gone can tell of no lock any more.
            "state: &SeatState) { self.look(desk); desk.lease(self.sheet().is_some()); \
             self.apply(|c| {",
            "c.step(desk, layout, state)",
            "self.apply(|c| c.sync(desk, state));",
        ],
    );
    let scope = include_str!("../../program/hub/scope.rs");
    holds(
        &part(scope, "&& h.ordinal == LOCKED", "self.hub.request("),
        &["{ for &end in handles { let _ = handle_close(end); } \
             let place = self.hub.slots.iter().find(|s| s.owner == conn && s.sheet); \
             let broker = self.hub.brokers.get(&conn); \
             #[cfg(feature = \"desktop-tests\")] \
             let broker = broker.or(self.hub.control.as_ref().map(|(_, stamp)| stamp)); \
             let place = place.map(|s| s.binding); let status = self.desk \
             .lock_by(self.layout, broker, &info.stamp, place, handles.len(), b); \
             return (h.txid != 0).then(|| Reply::status(&h, status)); }"],
    );
    let client = include_str!("../../client.rs");
    holds(
        &part(client, "pub fn deadline(", "\n    fn "),
        &[
            "if let Some(at) = s.output.deadline() { return at; }",
            "let told = s.told.deadline().filter(|_| s.output.can_input()); \
             return s.quiet.wake([s.resize_at, told], s.unseen.deadline());",
        ],
    );
    holds(
        &part(client, "pub fn packet(", "\n    pub fn "),
        &[
            // Any message of a client that has a window.
            "if s.closing { return Err(Error::PeerClosed); } s.quiet.heard(); if matches!(",
            "desk.request_start(l, sumi_rt::clock_get())?;",
        ],
    );
    // Once told is enough. Else it would hear of its focus at every turn.
    holds(
        &part(client, "fn focus(&mut self", "\n    fn "),
        &["self.lost = false; self.focus_due = false; self.keyboard.reset();"],
    );
    holds(
        &part(client, "fn tell_focus(&mut self", "\n    fn "),
        &[
            "let key = desk.focused(self.state.id); if key != self.focused { \
             self.focused = key; self.focus_due = true; \
             // Nothing that it was allowed by a key counts any more. \
             self.keyboard.reset(); } \
             if self.focus_due && self.quiet.tell() { self.focus(seat.enabled && key)?; }",
        ],
    );
    // A client that begins with its first frame begins only if it has the keys then.
    holds(
        &part(client, "pub fn shown(", "\n    }\n"),
        &[
            "else if let Some(done) = s.state.done(msg) {",
            "if !s.closing { s.tell_focus(desk, seat)?; }",
            "s.event(|b| done.encode(b))?;",
        ],
    );
    // Whoever has input to read has first heard that it has the keys.
    holds(
        &part(client, "pub fn input(", "\n    pub fn "),
        &[
            "Action::Focus(on) => { s.focused = on; s.focus_due = true; s.keyboard.reset(); \
             if s.quiet.tell() { s.focus(on)?; } }",
            "if s.focus_due { s.focus(s.focused)?; }",
            "WindowInput { epoch, events }",
        ],
    );
    holds(
        &part(client, "pub fn sync(", "\n    pub fn "),
        &[
            "s.tell_focus(desk, seat)?; if let Some(lost) = desk.take_reset(s.state.id) { if lost.pointer { \
             let mode = FREE_POINTER; s.event(|b| PointerMode { mode }.encode(b))?; } \
             if lost.keys { s.focus(seat.enabled && s.focused)?; } }",
            "if s.activity.as_ref() != Some(&snapshot) && s.quiet.tell() {",
            "s.told.see(desk.sheet_at(s.state.id)); \
             let ready = || s.output.can_input() && s.quiet.tell(); \
             if let Some((position, height)) = s.told.take(clock_get(), ready) {",
        ],
    );
    holds(
        &part(client, "pub fn step(", "\n    pub fn "),
        &[
            "s.quiet.turn(clock_get(), desk.has_sheet());",
            "if let Some(g) = desk.take_wanted(s.state.id) { \
             if !matches!(s.state.pending.map(|p| p.phase), Some(Phase::Submitted(_))) { \
             s.discard(RECONFIGURED)?; } s.configure(g)?; s.resize_at = Some(0); } \
             if s.resize_at.is_some_and(|at| clock_get() >= at) && s.output.can_admit() \
             && s.quiet.tell() { s.resize_at = None;",
        ],
    );
    holds(
        &part(client, "pub fn restrict(", "\n    }"),
        &["desk.keep_keys(self.id, grants);"],
    );
}
/// What is typed right after a click on the bar is for what that brings.
#[test]
fn keys_after_a_click_on_the_bar_reach_the_sheet_and_the_menu() {
    let mut s = Stage::new();
    s.draws = false;
    s.click(900, 1065);
    s.letters(&[A]);
    s.w.d.request_start(&s.w.l, s.now).unwrap();
    s.letters(&[B]);
    s.draw();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(ID, A), (ID, B)]);
    // The launcher shows too late for its first letter, so Return starts nothing.
    let mut s = Stage::bare();
    s.bind_launcher().unwrap();
    s.click(900, 1065);
    s.letters(&[A]);
    s.w.d.request_start(&s.w.l, s.now).unwrap();
    s.turn();
    s.launcher_shows();
    s.told.clear();
    s.letters(&[ENTER]);
    assert!(s.heard().is_empty() && s.told.is_empty());
    // The menu, while the sheet has the keys.
    let mut s = Stage::new();
    s.super_space();
    s.turn();
    s.click(900, 1065);
    let menu = s.menu_of_the_bar();
    s.letters(&[A]);
    s.turn();
    assert_eq!(s.heard(), [(menu, A)]);
}
/// The bar brings a window forward, and the sheet keeps the keys. They still wait
/// the ten seconds that the sheet has.
#[test]
fn the_bar_leaves_the_keys_of_the_sheet_their_ten_seconds() {
    let mut s = Stage::undrawn();
    s.shows = false;
    s.super_space();
    let end = s.w.d.kept_deadline();
    assert!((s.now + 9 * S..=s.now + 10 * S).contains(&end));
    assert_eq!(s.w.d.keys(), None);
    // Its first picture is here, but no frame has shown it.
    s.commit += 1;
    s.w.sheet_picture(s.commit);
    // The random walk finds ways to this: the sheet waits, and nobody has the keys.
    s.w.d.scene.as_mut().unwrap().focused = false;
    s.activate(PANEL_ID, 1).unwrap();
    assert_eq!(s.w.d.keys(), Some(ID));
    assert_eq!(s.w.d.kept_deadline(), end);
}
/// A fullscreen window lies over the sheet, so nobody sees what the letters wait for. After
/// ten seconds they are lost, and the sheet stays.
#[test]
fn letters_for_a_covered_sheet_do_not_wait_for_ever() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    let opened = s.now;
    s.shows = false;
    s.commit += 1;
    s.w.sheet_picture(s.commit);
    s.letters(&[A]);
    let end = s.w.d.kept_deadline();
    assert!(
        (opened + 9990 * MS..=opened + 10 * S).contains(&end),
        "{end}"
    );
    s.now = end - 2 * MS;
    s.turn();
    assert!(!s.w.d.take_dropped(u64::MAX));
    s.turn();
    assert!(s.w.d.take_dropped(u64::MAX));
    assert!(s.w.d.spaces.open_sheet().is_some());
    s.shows = true;
    s.turn();
    s.turn();
    s.letters(&[ENTER]);
    assert_eq!(s.heard(), []);
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(ID, C)]);
}
/// Nobody has bound the key, or the program of the sheet has ended. Ten seconds later the
/// window in front has the keys again, but no line goes on in it.
#[test]
fn a_press_that_nobody_serves_does_not_silence_the_keyboard_for_ever() {
    let ways: [fn() -> Stage; 4] = [
        || {
            let mut s = Stage::bare();
            s.super_space();
            s
        },
        || {
            let mut s = Stage::new();
            s.draws = false;
            s.super_space();
            s.end();
            s
        },
        || {
            let mut s = Stage::new();
            s.super_space();
            s.turn();
            s.end();
            s
        },
        // The screen is too low for the sheet.
        || {
            let mut s = Stage::new();
            s.w.l.height = 250;
            s.super_space();
            s
        },
    ];
    for way in ways {
        let mut s = way();
        s.turn();
        assert_eq!(s.w.d.keys(), None);
        let end = s.w.d.kept_deadline();
        assert!((s.now + 9900 * MS..=s.now + 10 * S).contains(&end));
        s.letters(&[A]);
        s.now = end - 2 * MS;
        s.letters(&[B]);
        assert_eq!(s.w.d.keys(), s.w.d.front(), "the window from before");
        s.turn();
        s.letters(&[ENTER]);
        assert_eq!(s.heard(), []);
        s.pause();
        s.letters(&[C]);
        assert_eq!(s.heard(), [(1, C)]);
        if s.w.d.controls.starter().is_none() {
            // What binds the key now is not for that press.
            s.bind_launcher().unwrap();
        }
        s.turn();
        assert!(!s.w.d.choosing(LAUNCHER));
    }
    // Who had clicked beside the windows gets no window by it.
    let mut s = Stage::bare();
    s.w.d.scene.as_mut().unwrap().focused = false;
    s.super_space();
    s.now += 11 * S;
    s.turn();
    assert_eq!(s.w.d.keys(), None);
}
/// While nobody has the key the person chooses a window. Then a program comes that takes the
/// press. The letters are for the window.
#[test]
fn a_sheet_that_comes_for_an_owed_press_leaves_the_switcher_its_letters() {
    let mut s = Stage::new();
    s.bind_switcher();
    s.w.d.unregister_controls(ID);
    s.super_space();
    s.event(KEY, TAB, 1, mods::SUPER);
    s.event(KEY, 0xe3, 0, 0);
    s.letters(&[A]);
    s.bind().unwrap();
    s.turn();
    s.activate(SWITCHER, 2).unwrap();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(2, A)]);
}
/// Nobody serves the press, and the person has chosen a window in the switcher meanwhile. The end
/// of the ten seconds takes nothing from what waits for that.
#[test]
fn the_end_of_an_owed_press_leaves_the_switcher_its_letters() {
    let mut s = Stage::bare();
    s.bind_switcher();
    s.super_space();
    s.now = s.w.d.kept_deadline() - 100 * MS;
    s.event(KEY, TAB, 1, mods::SUPER);
    s.event(KEY, 0xe3, 0, 0);
    s.letters(&[A, B]);
    s.wait(100);
    assert!(s.w.d.controls.hold.is_none());
    s.activate(SWITCHER, 2).unwrap();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(2, A), (2, B)]);
    assert!(!s.w.d.take_dropped(u64::MAX));
}
/// The sheet keeps 64 keys. After one more nothing waits for it, also not after a pause.
#[test]
fn nothing_waits_for_the_sheet_after_too_many_keys() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A; 65]);
    s.pause();
    s.letters(&[B]);
    s.commit += 1;
    s.w.sheet_picture(s.commit);
    s.turn();
    s.turn();
    assert_eq!(s.heard(), []);
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(ID, C)]);
}
/// The switcher has still to answer, and then the bar asks for the sheet, which is open. The
/// letters since then are for the sheet.
#[test]
fn the_sheet_that_the_bar_asks_for_does_not_wait_for_the_switcher() {
    let mut s = Stage::new();
    s.bind_switcher();
    s.super_space();
    s.turn();
    s.event(KEY, TAB, 1, mods::SUPER);
    s.event(KEY, 0xe3, 0, 0);
    assert!(s.w.d.controls.keys.awaits_answer());
    s.now += MS;
    s.w.d.request_sheet(&s.w.l, s.now);
    s.letters(&[A]);
    s.turn();
    assert_eq!(s.heard(), [(ID, A)]);
}
