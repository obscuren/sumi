//! The desktop slides, and the person drags its edge. What is shown on the way
//! is only a view: each place, size and key is in its last state from the start.
use super::*;
use crate::{
    slide::{Frames, Slide, position},
    state::Hit,
};
use sumi_proto::window::desktop::sheet::LEAST;

const PACE: u64 = 16;
/// The height that `World::with_sheet` gave the sheet.
const LOW: u32 = 60;
/// As high as the desktop lets it be, with the bar.
const MOST: u32 = 1080 - BAR - 205;

fn moving() -> Stage {
    let mut s = Stage::new();
    s.w.d.set_motion(true);
    s
}
impl Stage {
    fn edge(&self) -> u32 {
        self.w.d.edge()
    }
    /// What a frame would show of this window now.
    fn shown(&self, id: u64) -> Option<Layer> {
        let d = &self.w.d;
        let view = d.view(d.scene.unwrap());
        view.layers.iter().find(|l| l.image.surface == id).copied()
    }
    fn frame(&self, id: u64) -> Rect {
        self.shown(id).unwrap().image.geometry.outer()
    }
    /// Takes the edge of a closed sheet's desktop where nothing is.
    pub(super) fn take_edge(&mut self) {
        self.point(1900, 3);
        self.button(true);
    }
    /// A letter that went down and up at this time, and is read only now.
    fn late(&mut self, code: u16, at: u64) {
        let mut b = batch(self.epoch, &[(KEY, code, 1), (KEY, code, 0)]);
        for e in &mut b.input.events {
            e.time_ns = at;
        }
        let routes = self.w.d.seat_input(&self.w.l, &b);
        self.take(routes);
        self.turn();
    }
    fn settled(&mut self) {
        self.wait(400);
        assert!(!self.w.d.sliding());
    }
}

#[test]
fn the_slide_takes_300_ms() {
    for (from, to) in [(0, 300), (300, 0), (60, 61), (0, 965)] {
        let s = Slide::to(from, to, 7 * S, false);
        assert_eq!((s.edge(7 * S), s.done(7 * S)), (from, false));
        assert_eq!((s.edge(0), s.done(0)), (from, false));
        let mut last = from;
        for ms in 0..300 {
            let edge = s.edge(7 * S + ms * MS);
            assert!(!s.done(7 * S + ms * MS));
            assert!(edge.abs_diff(to) <= last.abs_diff(to), "back at {ms}");
            // No step that the eye sees as a jump.
            assert!(edge.abs_diff(last) <= from.abs_diff(to) / 50 + 1);
            last = edge;
        }
        // It starts fast and comes to rest.
        assert!(s.edge(7 * S + 100 * MS).abs_diff(to) <= from.abs_diff(to).div_ceil(2));
        for at in [300 * MS, 301 * MS, u64::MAX - 7 * S] {
            assert_eq!((s.edge(7 * S + at), s.done(7 * S + at)), (to, true));
        }
    }
    let mut s = moving();
    let places = s.w.others();
    s.super_space();
    let began = s.now;
    assert!(s.w.d.sliding() && s.edge() < LOW);
    let down = s.w.others();
    while s.w.d.sliding() {
        s.turn();
        assert_eq!(s.w.others(), down, "its last places from the start");
    }
    assert!((290..=300).contains(&((s.now - began) / MS)));
    assert_eq!((s.edge(), s.w.at()), (LOW, (RUNNER, LOW)));
    s.super_space();
    assert!(s.w.d.sliding() && s.edge() > 0);
    assert_eq!((s.w.at(), s.w.others()), ((CLOSED, 0), places));
    s.settled();
    assert_eq!(s.edge(), 0);
}
/// One line for each slide, and the frame that shows its end is in it.
#[test]
fn a_slide_tells_of_its_frames() {
    let mut f = Frames::default();
    let ms = |n: u64| n * 1_000_000;
    assert!(f.painted(false, ms(1), ms(2)).is_none());
    for at in [10, 27, 44] {
        assert!(f.painted(true, ms(at), ms(at + 3)).is_none());
    }
    let line = f.painted(false, ms(310), ms(312)).unwrap().to_string();
    let want = "slide of 4 frames in 302 ms, painted in us: 3000 3000 3000 2000";
    assert_eq!(line, want);
    // It begins again, and too many frames are only counted.
    assert!(f.painted(false, ms(320), ms(321)).is_none());
    for at in 0..40 {
        assert!(f.painted(true, at, at).is_none());
    }
    let line = f.painted(false, 50, 50).unwrap().to_string();
    assert!(line.starts_with("slide of 41 frames in 0 ms"));
    assert_eq!(line.matches(" 0").count(), 1 + 24);
}
#[test]
fn a_slow_frame_makes_fewer_steps() {
    let steps = |frame: u64| {
        let s = Slide::to(0, 400, S, false);
        let mut seen = vec![];
        let mut now = S;
        while !s.done(now) {
            now += frame * MS;
            seen.push(s.edge(now));
        }
        assert_eq!(seen.last(), Some(&400));
        assert!(seen.is_sorted());
        seen.len()
    };
    assert_eq!((steps(16), steps(40), steps(150)), (19, 8, 2));
    // One that comes too late is at its end.
    assert_eq!(steps(5000), 1);
    let mut s = moving();
    s.super_space();
    s.wait(5000);
    assert!(!s.w.d.sliding() && s.frame(ID).h == LOW);
}
#[test]
fn no_motion_jumps() {
    let s = Slide::to(0, 300, S, true);
    assert_eq!((s.edge(S), s.done(S)), (300, true));
    let mut s = Stage::new();
    for on in [true, false] {
        s.w.d.set_motion(on);
        s.super_space();
        assert_eq!((s.w.d.sliding(), s.edge() == LOW), (on, !on));
        // Also in the middle of one.
        s.w.d.set_motion(false);
        assert_eq!((s.w.d.sliding(), s.edge()), (false, LOW));
        assert_eq!(s.frame(ID).h, LOW);
        s.super_space();
        assert_eq!((s.w.d.sliding(), s.edge()), (false, 0));
        assert!(s.shown(ID).is_none());
    }
}
#[test]
fn a_second_key_turns_the_slide_round() {
    let mut s = moving();
    let places = s.w.others();
    s.super_space();
    s.wait(80);
    let edge = s.edge();
    assert!((1..LOW).contains(&edge));
    s.super_space();
    // From where it was, and not from an end.
    assert!(s.edge().abs_diff(edge) <= 6, "{edge} {}", s.edge());
    assert_eq!((s.w.at(), s.w.others()), ((CLOSED, 0), places.clone()));
    let mut last = s.edge();
    while s.w.d.sliding() {
        s.turn();
        assert!(s.edge() <= last);
        last = s.edge();
    }
    assert_eq!((s.edge(), s.w.others()), (0, places));
    assert_eq!(s.w.d.keys(), Some(1));
}
#[test]
fn an_app_gets_one_size_per_slide() {
    let mut s = moving();
    s.w.resizes.clear();
    let sizes = |s: &mut Stage, act: &mut dyn FnMut(&mut Stage)| {
        act(s);
        let first = s.w.resizes.clone();
        assert!(s.w.d.sliding() && !first.is_empty());
        while s.w.d.sliding() {
            s.turn();
            for id in [1, 3, 4, 5] {
                s.w.picture(id);
            }
        }
        assert_eq!(s.w.resizes, first, "nothing after the start");
        for (id, w, h, _) in std::mem::take(&mut s.w.resizes) {
            let g = s.w.geometry(id);
            assert_eq!((g.content.w, g.content.h), (w, h));
            assert_eq!(first.iter().filter(|r| r.0 == id).count(), 1, "{id}");
        }
    };
    sizes(&mut s, &mut |s| s.super_space());
    sizes(&mut s, &mut |s| s.w.go(CONVERSATION, 400));
    sizes(&mut s, &mut |s| s.w.go(RUNNER, 100));
    sizes(&mut s, &mut |s| s.super_space());
}
#[test]
fn the_last_size_is_always_sent() {
    let mut s = moving();
    s.take_edge();
    s.w.resizes.clear();
    let began = s.now;
    // Ten movements in a message, and the messages as fast as they can come.
    for _ in 0..40 {
        s.events(&[(REL, 1, 1, 0); 10]);
    }
    let ms = (s.now - began) / MS;
    let of = |s: &Stage, id: u64| s.w.resizes.iter().filter(|r| r.0 == id).count() as u64;
    assert!((5..=ms / PACE + 1).contains(&of(&s, 1)), "{}", of(&s, 1));
    // The hand rests, and the app hears of the last place without another event.
    assert_eq!(s.edge(), 400);
    s.pull(1);
    s.pull(-1);
    s.pull(1);
    s.pull(-1);
    let due = s.w.d.pull_deadline();
    assert!(
        due > s.now && due <= s.now + PACE * MS,
        "{due} at {}",
        s.now
    );
    s.wait(PACE);
    assert_eq!(s.w.d.pull_deadline(), u64::MAX);
    assert_eq!((s.w.at(), s.w.d.top()), ((CONVERSATION, 400), 400));
    s.pull(7);
    s.button(false);
    s.settled();
    assert_eq!(s.w.at(), (CONVERSATION, 407));
    for (id, g, _) in s.w.others() {
        assert_eq!(s.w.copies[&id], g, "{id}");
    }
    assert_eq!(s.w.copies[&ID].content.h, 407);
}
#[test]
fn a_picture_during_the_slide_moves_nothing() {
    let mut s = moving();
    s.w.go(CONVERSATION, 500);
    s.wait(60);
    for id in [1, 2, 3, 4, 5, ID] {
        let before = (s.frame(id), s.w.others(), s.edge());
        let g = s.w.copies[&id];
        assert!(id == 2 || s.frame(id).h != g.outer().h, "{id}");
        s.w.publish(id, g);
        assert_eq!((s.frame(id), s.w.others(), s.edge()), before);
        // The new picture is on the screen all the same.
        let source = s.shown(id).unwrap().source;
        assert_eq!(source, (g.content.w, g.content.h));
    }
}
/// A desk of 400 x 420 with window 1 and a sheet, each row of a picture with a
/// colour of its own.
fn striped() -> Stage {
    let mut w = World::empty();
    (w.l.width, w.l.height, w.l.stride) = (400, 420, 400);
    w.d.remove_surface(PANEL_ID);
    w.d.scene = None;
    w.open(1, frame(20, 40, 300, 300));
    w.owner();
    w.copies.get_mut(&ID).unwrap().content = Rect {
        x: 20,
        y: 40,
        w: 200,
        h: 150,
    };
    w.go(CLOSED, LOW);
    w.sheet_picture(1);
    let mut s = Stage::of(w);
    s.bind().unwrap();
    stripes(&mut s, 1);
    stripes(&mut s, ID);
    s.w.d.set_motion(true);
    s.point(380, 400);
    s
}
fn stripe(id: u64, y: u32) -> u32 {
    (id as u32) << 12 | y
}
fn stripes(s: &mut Stage, id: u64) {
    let l = s.w.d.spaces.layer(&s.w.d.scene.unwrap(), id).unwrap();
    let (w, h) = l.source;
    let rows = (0..h).flat_map(|y| vec![stripe(id, y); w as usize]);
    s.w.d.store.get_mut(&id).unwrap().pixels = rows.collect();
}
/// The screen, painted whole.
fn painted(s: &Stage) -> Vec<u32> {
    let l = &s.w.l;
    let mut pixels = vec![0; (l.stride * l.height) as usize];
    let whole = Rect {
        x: 0,
        y: 0,
        w: l.width,
        h: l.height,
    };
    let d = &s.w.d;
    d.target(l).unwrap().0.draw::<false>(
        l,
        &mut pixels,
        whole,
        &d.store,
        #[cfg(feature = "desktop-tests")]
        &[],
    );
    pixels
}
#[test]
fn a_dialog_goes_with_its_window_and_the_front_stays_the_front() {
    let mut s = moving();
    s.w.go(CLOSED, 0);
    s.settled();
    let dialog = s.w.child(1, DIALOG, (50, 150));
    s.w.picture(dialog);
    let away = |s: &Stage| {
        let (a, b) = (s.frame(1), s.frame(dialog));
        (b.x - a.x, b.y - a.y)
    };
    let before = away(&s);
    let front = |s: &Stage| {
        let d = &s.w.d;
        let id = |s: Scene| s.layers.top().unwrap().image.surface;
        (id(d.view(d.scene.unwrap())), id(d.scene.unwrap()))
    };
    for position in [CONVERSATION, CLOSED] {
        s.w.go(position, 300);
        for _ in 0..6 {
            s.wait(30);
            assert!(s.w.d.sliding());
            assert_eq!(away(&s), before, "{}", s.edge());
            // The title of the front window says so, also below a sheet that goes.
            let (shown, last) = front(&s);
            assert_eq!(shown, last);
        }
        s.settled();
    }
}
#[test]
fn a_picture_is_cut_and_never_stretched() {
    let mut s = striped();
    s.super_space();
    s.wait(60);
    let look = |s: &mut Stage| {
        stripes(s, 1);
        stripes(s, ID);
        let screen = painted(s);
        let c = s.shown(1).unwrap().image.geometry.content;
        let at = |x: u32, y: u32| screen[(y * 400 + x) as usize];
        // The window from its first row on, and what its app still owes.
        let (_, h) = s.shown(1).unwrap().source;
        for y in 0..c.h {
            let want = if y < h { stripe(1, y) } else { 0xc9c8c3 };
            assert_eq!(at(c.x + 5, c.y + y), want, "{y} of {}", c.h);
        }
        // The sheet hangs from the edge, whatever height its picture has.
        let edge = s.edge();
        let (w, h) = s.shown(ID).unwrap().source;
        assert_eq!(s.frame(ID).h, edge);
        for y in 0..edge.saturating_sub(14) {
            let up = edge - y;
            let want = if up <= h {
                stripe(ID, h - up)
            } else {
                0xe4e3de
            };
            assert_eq!(at(w - 1, y), want, "{y} of {edge}");
        }
        (c.h > s.shown(1).unwrap().source.1, edge > h)
    };
    let mut seen = vec![look(&mut s)];
    s.w.picture(1);
    seen.push(look(&mut s));
    s.settled();
    s.w.go(CONVERSATION, 180);
    s.wait(100);
    seen.push(look(&mut s));
    s.super_space();
    s.wait(30);
    seen.push(look(&mut s));
    // Both ways, so each kind of missing part was looked at.
    assert!(
        seen.iter().any(|s| s.0) && seen.iter().any(|s| s.1),
        "{seen:?}"
    );
}
#[test]
fn the_edge_has_a_handle_and_a_shadow() {
    let mut s = striped();
    let above = |s: &Stage, up: u32, x: u32| painted(s)[((s.edge() - up) * 400 + x) as usize];
    for ms in [20, 100, 400] {
        s.super_space();
        s.wait(ms);
        stripes(&mut s, ID);
        let edge = s.edge();
        let h = s.shown(ID).unwrap().source.1;
        assert_eq!(above(&s, 1, 5), 0x5e5e5a);
        let plain = |up| stripe(ID, h - up);
        for up in 2..=14.min(edge) {
            let x = |x| above(&s, up, x);
            // 54 wide and 4 high, in the middle of the 14.
            let line = if matches!(up, 6 | 9) { 0x5e5e5a } else { x(5) };
            assert_eq!((x(172), x(173), x(226), x(227)), (x(5), line, line, x(5)));
            assert!(x(5) <= plain(up));
        }
        assert!(above(&s, 2, 5) < plain(2));
        s.w.d.set_motion(false);
        s.w.go(CLOSED, 0);
        s.w.d.set_motion(true);
    }
}
#[test]
fn a_click_during_the_slide_hits_what_is_shown() {
    let position = |routes: &[(u64, Routing)], id: u64| {
        let of = |a: &Action| match a {
            Action::Input(list) => list.iter().find_map(|i| i.position),
            _ => None,
        };
        let to = routes.iter().filter(|r| r.0 == id);
        to.flat_map(|r| &r.1.actions).find_map(of)
    };
    let press = |s: &mut Stage, x, y| {
        s.point(x, y);
        s.w.d.seat_input(&s.w.l, &batch(1, &[DOWN]))
    };
    let mut s = moving();
    s.w.go(CONVERSATION, 500);
    s.wait(40);
    let c = s.shown(1).unwrap().image.geometry.content;
    let last = s.w.geometry(1).content;
    assert!(
        c.y + 100 < last.y,
        "the same point is somewhere else at the end"
    );
    let edge = s.edge();
    let routes = press(&mut s, c.x + 9, c.y + 33);
    assert_eq!(position(&routes, 1), Some((9, 33)));
    assert_eq!(s.w.d.keys(), Some(1));
    // It is no drag of a frame, so the slide goes on, and so do the places.
    assert_eq!(
        (s.w.d.sliding(), s.edge(), s.w.geometry(1).content),
        (true, edge, last)
    );
    s.button(false);
    // In the sheet the lowest rows are the lowest, whatever is cut off.
    s.settled();
    s.w.go(RUNNER, 100);
    s.settled();
    s.w.go(CONVERSATION, 300);
    s.wait(30);
    let edge = s.edge();
    assert!((110..290).contains(&edge));
    let routes = press(&mut s, 700, edge - 20);
    assert_eq!(position(&routes, ID), Some((700, 280)));
    s.button(false);
    // Nothing of it is left after the slide.
    s.settled();
    let routes = press(&mut s, 700, 280);
    assert_eq!(position(&routes, ID), Some((700, 280)));
    s.button(false);
    // One that goes away takes the click, and nobody else gets it.
    s.w.ask(1, ACTIVATE, 0);
    s.w.go(CLOSED, 0);
    s.wait(20);
    let keys = s.w.d.keys();
    assert!(s.edge() > 100);
    // Window 1 hears that it has the keys, and nothing else.
    let mut told = press(&mut s, 700, 50).into_iter().flat_map(|r| r.1.actions);
    assert!(told.all(|a| matches!(a, Action::Focus(true))));
    s.button(false);
    assert_eq!((s.w.d.keys(), s.w.d.sliding()), (keys, true));
}
#[test]
fn a_frame_drag_ends_the_slide() {
    // The title, the lower edge, the left one, and Super with either button.
    for (part, button, held) in [
        (0, 1, 0),
        (1, 1, 0),
        (2, 1, 0),
        (3, 1, mods::SUPER),
        (3, 2, mods::SUPER),
    ] {
        let mut s = moving();
        s.w.go(CONVERSATION, 500);
        s.wait(40);
        let from = s.frame(1);
        let (x, y) = match part {
            0 => (300, 14),
            1 => (300, from.h - 2),
            2 => (1, from.h / 2),
            _ => (300, from.h / 2),
        };
        s.point(from.x + x, from.y + y);
        s.event(BUTTON, button, 1, held);
        let to = s.w.geometry(1).outer();
        assert!(!s.w.d.sliding());
        assert_eq!((s.edge(), s.frame(1)), (500, to));
        // The pointer keeps what it took, and nothing moved but by the slide.
        let (_, py) = s.w.d.pointer();
        assert!(py >= to.y && py < to.y + to.h);
        assert_eq!(py - to.y < 28, y < 28);
        assert_eq!(to.y + to.h - py <= 4, from.h - y <= 4);
        s.event(REL, 1, 5, held);
        s.event(REL, 0, -5, held);
        let now = s.w.geometry(1).outer();
        let want = match (part, button) {
            (0, _) | (3, 1) => (to.x - 5, to.y + 5, to.w, to.h),
            (1, _) => (to.x, to.y, to.w, to.h + 5),
            (2, _) => (to.x - 5, to.y, to.w + 5, to.h),
            _ => (to.x, to.y, to.w - 5, to.h + 5),
        };
        assert_eq!((now.x, now.y, now.w, now.h), want, "{part} {button}");
        s.event(BUTTON, button, 0, held);
    }
    // A button in the title works, though the window goes from under the hand.
    let mut s = moving();
    s.w.go(CONVERSATION, 500);
    s.wait(40);
    let r = s.frame(1);
    s.point(r.x + r.w - 15, r.y + 15);
    let routes = s.w.d.seat_input(&s.w.l, &batch(1, &[DOWN, UP]));
    let mut all = routes
        .iter()
        .filter(|r| r.0 == 1)
        .flat_map(|r| &r.1.actions);
    assert!(all.any(|a| matches!(a, Action::Close)));
    // The empty desk is no frame.
    let mut s = moving();
    s.w.set(4, NORMAL);
    s.w.go(CONVERSATION, 500);
    s.wait(40);
    s.point(1900, 700);
    s.button(true);
    assert!(s.w.d.window_at(1900, 700).is_none() && s.w.d.sliding());
}
#[test]
fn the_strip_leaves_the_title_bar_alone() {
    let took = |s: &mut Stage, x: u32, y: u32| {
        s.point(x, y);
        s.button(true);
        let took = s.w.d.pulling();
        s.button(false);
        took
    };
    // Window 3 begins at the top of the screen, and the desktop is empty beside.
    let mut s = moving();
    s.w.set(4, NORMAL);
    s.w.set(5, NORMAL);
    assert_eq!(s.w.place(3).1, 0);
    for (y, empty) in [(0, true), (13, true), (14, false)] {
        assert_eq!(took(&mut s, 1700, y), empty, "{y}");
        assert!(!took(&mut s, 900, y));
    }
    // A maximised window gives four lines. Below them is its title bar.
    s.w.set(4, MAXIMIZED);
    s.w.ask(4, ACTIVATE, 0);
    for (y, edge) in [(0, true), (3, true), (4, false), (13, false)] {
        assert_eq!(took(&mut s, 900, y), edge, "{y}");
    }
    // Another button, Super, or nobody with the place of the sheet: no drag.
    s.point(900, 1);
    s.event(BUTTON, 1, 1, mods::SUPER);
    assert!(!s.w.d.pulling());
    s.event(BUTTON, 1, 0, mods::SUPER);
    assert!(took(&mut s, 900, 1));
    s.event(BUTTON, 2, 1, 0);
    assert!(!s.w.d.pulling());
    s.button(true);
    assert!(!s.w.d.pulling(), "with another button down");
    s.button(false);
    s.event(BUTTON, 2, 0, 0);
    s.key(ESCAPE, 0);
    // Over a fullscreen window there is none.
    s.w.set(4, FULLSCREEN);
    s.settled();
    assert!(!took(&mut s, 900, 0));
    s.w.set(4, NORMAL);
    // Open it is the lowest part of the sheet.
    s.w.go(CONVERSATION, 300);
    s.settled();
    for (y, edge) in [
        (0, false),
        (285, false),
        (286, true),
        (299, true),
        (300, false),
    ] {
        assert_eq!(took(&mut s, 1700, y), edge, "{y}");
        s.settled();
    }
    // Locked it is nowhere, nor while something else is going on.
    s.w.go(CLOSED, 0);
    s.settled();
    s.lock(true);
    assert!(!took(&mut s, 1700, 0));
    s.lock(false);
    s.w.d.scene.as_mut().unwrap().menu =
        Some(crate::menu::Menu::new(4, &s.w.l, BAR, None, |_| true));
    assert!(!took(&mut s, 1700, 0));
    s.w.d.scene.as_mut().unwrap().menu = None;
    s.w.d.start_pick(9, 1).unwrap();
    assert!(!took(&mut s, 1700, 0));
    s.w.go(WINDOW, 0);
    s.settled();
    assert!(!took(&mut s, 1700, 0));
    s.end();
    assert!(!took(&mut s, 1700, 0));
    assert!(!took(&mut Stage::bare(), 1900, 0));
}
#[test]
fn a_drag_ends_at_one_of_three_positions() {
    let ends = [
        (0, CLOSED),
        (33, CLOSED),
        (34, RUNNER),
        (169, RUNNER),
        (170, CONVERSATION),
    ];
    for (edge, want) in ends {
        assert_eq!(position(edge), want, "{edge}");
        for open in [false, true] {
            let mut s = moving();
            if open {
                s.w.go(CONVERSATION, 300);
                s.settled();
                s.point(1700, 290);
                s.button(true);
                // The handle stays under the hand.
                assert_eq!(s.edge(), 300);
                s.pull(edge as i32 - 300);
            } else {
                s.take_edge();
                assert_eq!((s.edge(), s.w.at()), (0, (CLOSED, 0)));
                s.pull(200);
                s.pull(edge as i32 - 200);
            }
            // The pointer took the handle ten lines below its edge, and stops at 0.
            let edge = if open { edge.max(10) } else { edge };
            assert_eq!(s.edge(), edge);
            assert_eq!(s.shown(ID).map_or(0, |l| l.image.geometry.content.h), edge);
            s.button(false);
            assert!(!s.w.d.pulling());
            s.settled();
            // The runner has the height that its owner gave it.
            let height = match want {
                CLOSED => 0,
                RUNNER => LOW,
                _ => edge,
            };
            assert_eq!(
                (s.w.at(), s.edge()),
                ((want, height), height),
                "{edge} {open}"
            );
            if want == CLOSED {
                // The next time it opens as before the drag.
                s.super_space();
                s.settled();
                assert_eq!(s.w.at(), (RUNNER, if open { 300 } else { LOW }));
            }
        }
    }
    // An owner that never named a height for the runner keeps the hand's.
    let mut w = World::new();
    w.owner();
    w.go(CLOSED, 0);
    w.sheet_picture(1);
    let mut s = Stage::of(w);
    s.take_edge();
    s.pull(100);
    s.button(false);
    assert_eq!(s.w.at(), (RUNNER, 100));
    // A click on the edge alone does nothing.
    let mut s = moving();
    let before = (s.w.others(), s.w.d.keys(), s.w.at());
    s.take_edge();
    s.button(false);
    s.settled();
    assert_eq!((s.w.others(), s.w.d.keys(), s.w.at()), before);
    // Nor in the middle of a slide, which goes on.
    s.super_space();
    s.wait(10);
    assert!(s.edge() < LEAST);
    s.point(1900, 0);
    s.button(true);
    assert!(s.w.d.pulling());
    s.button(false);
    assert!(s.w.d.sliding());
    s.settled();
    assert_eq!((s.w.at(), s.edge()), ((RUNNER, LOW), LOW));
}
#[test]
fn a_drag_stops_at_205() {
    let mut s = moving();
    s.take_edge();
    s.pull(5000);
    assert_eq!((s.edge(), s.w.at()), (MOST, (CONVERSATION, MOST)));
    // The bar is where it was, and no window under it or lower than allowed.
    assert_eq!(s.frame(PANEL_ID).y, 1080 - BAR);
    for id in [1, 2, 4, 5] {
        let r = s.frame(id);
        assert!(r.y >= MOST && r.y + r.h <= 1080 - BAR && r.h >= 132, "{id}");
    }
    // The hand went further than the edge, and has to come back to it first.
    s.pull(-1);
    assert_eq!(s.edge(), MOST);
    s.point(1900, MOST + 3);
    s.pull(-1);
    assert_eq!(s.edge(), MOST - 1);
    s.button(false);
    assert_eq!(s.w.at(), (CONVERSATION, MOST - 1));
    // A screen without that much room has no strip.
    let mut s = striped();
    s.w.l.height = 238;
    s.w.turn();
    s.point(390, 0);
    s.button(true);
    assert!(!s.w.d.pulling());
}
#[test]
fn an_owner_that_does_nothing_can_be_dragged_shut() {
    let mut s = moving();
    s.super_space();
    s.settled();
    s.draws = false;
    let hands = |s: &mut Stage| {
        s.point(1700, s.edge() - 3);
        s.button(true);
        s.pull(-500);
        s.button(false);
    };
    hands(&mut s);
    s.settled();
    assert_eq!(
        (s.w.at(), s.edge(), s.w.d.keys()),
        ((CLOSED, 0), 0, Some(1))
    );
    // What its owner asks for in the drag does not take the edge from the hand.
    s.super_space();
    s.settled();
    s.point(1700, s.edge() - 3);
    s.button(true);
    for (position, height) in [(CONVERSATION, 700), (CLOSED, 0), (WINDOW, 0), (RUNNER, 90)] {
        s.w.try_go(position, height).unwrap();
        assert_eq!((s.edge(), s.w.at()), (LOW, (RUNNER, LOW)));
    }
    s.pull(10);
    s.button(false);
    s.settled();
    assert_eq!(
        s.w.at(),
        (RUNNER, 90),
        "but its height for the runner counts"
    );
}
/// As Super+Space does: the letters that come at once are for the sheet.
#[test]
fn a_drag_that_opens_takes_the_keys_and_gives_them_back() {
    let mut s = moving();
    s.draws = false;
    s.take_edge();
    s.pull(20);
    s.letters(&[A]);
    assert_eq!(
        (s.heard(), s.w.d.keys()),
        (vec![(1, A)], Some(1)),
        "not open yet"
    );
    s.pull(100);
    s.letters(&[B]);
    assert_eq!(s.typed(1), [A]);
    s.draws = true;
    s.turn();
    s.turn();
    s.letters(&[C]);
    assert_eq!(s.typed(ID), [B, C], "after its picture");
    s.pull(-200);
    s.button(false);
    s.letters(&[A]);
    assert_eq!((s.typed(1), s.w.d.keys()), (vec![A, A], Some(1)));
    // One that never draws goes the way of the others.
    let mut s = moving();
    s.draws = false;
    s.take_edge();
    s.pull(100);
    s.wait(3000);
    s.turn();
    assert_eq!(s.failed, 1);
    assert!(!s.w.d.pulling() && !s.w.d.sliding() && s.edge() == 0);
}
/// Over a fullscreen window nothing makes room, so what the person has in the hand
/// stays there when the desktop slides. The program hears what is shown.
#[test]
fn a_frame_stays_in_the_hand_while_the_desktop_slides() {
    let start = |motion: bool| {
        let mut s = moving();
        s.w.d.set_motion(motion);
        s.w.set(1, FULLSCREEN);
        s.w.open(30, frame(400, 500, 400, 300));
        s.w.go(CONVERSATION, 200);
        s.w.d.raise(30);
        s.wait(400);
        s
    };
    // The title, the lower border, and the largest size by its button.
    for part in [Hit::Title, Hit::Border, Hit::Maximize] {
        let end = |motion: bool| {
            let mut s = start(motion);
            let g = s.w.geometry(30);
            let (x, y) = match part {
                Hit::Title => (600, 514),
                Hit::Border => (600, 798),
                _ => ((400..800).find(|x| g.hit(*x, 514) == part).unwrap(), 514),
            };
            assert_eq!(g.hit(x, y), part);
            s.point(x, y);
            s.button(true);
            s.pull(3);
            s.w.go(CLOSED, 0);
            assert_eq!(s.w.d.sliding(), motion);
            for _ in 0..4 {
                s.pull(if part == Hit::Maximize { 0 } else { 20 });
                s.wait(20);
                assert_eq!(s.shown(30).unwrap().image.geometry, s.w.geometry(30));
            }
            s.button(false);
            assert_eq!(s.w.d.sliding(), motion, "the slide goes on");
            s.settled();
            assert_eq!(s.w.copies[&30], s.w.geometry(30), "{part:?}");
            s.w.geometry(30)
        };
        let g = end(true);
        assert_eq!(g, end(false), "{part:?}");
        let r = g.outer();
        match part {
            Hit::Title => assert_eq!((r.y, r.h), (583, 300)),
            Hit::Border => assert_eq!((r.y, r.h), (500, 383)),
            _ => assert_eq!((g.mode, r.w), (MAXIMIZED, 1920)),
        }
    }
}
/// The menu of a frame stays open when the sheet closes, and what is chosen in it is
/// for good.
#[test]
fn the_menu_of_a_frame_works_while_the_desktop_slides() {
    let end = |motion: bool| {
        let mut s = moving();
        s.w.d.set_motion(motion);
        s.w.open(30, frame(400, 500, 400, 300));
        s.w.go(CONVERSATION, 200);
        s.w.d.raise(30);
        s.wait(400);
        let r = s.w.geometry(30).outer();
        s.point(r.x + 200, r.y + 14);
        s.event(BUTTON, 2, 1, 0);
        s.event(BUTTON, 2, 0, 0);
        s.w.go(CLOSED, 0);
        assert_eq!(s.w.d.sliding(), motion);
        let menu = s.w.d.scene.unwrap().menu.expect("it is still open");
        let row = menu.names().iter().position(|n| *n == "Maximise").unwrap() as u32;
        s.click(menu.bounds.x + 20, menu.bounds.y + 26 * (row + 1) + 10);
        assert_eq!(s.w.d.sliding(), motion);
        s.settled();
        assert_eq!(s.w.copies[&30], s.w.geometry(30));
        s.w.geometry(30)
    };
    assert_eq!((end(true).mode, end(true)), (MAXIMIZED, end(false)));
}
impl Stage {
    /// What this program is told of one event.
    fn hears(&mut self, id: u64, e: (u16, u16, i32)) -> Vec<LocalInput> {
        let routes = self.w.d.seat_input(&self.w.l, &batch(1, &[e]));
        let routes = routes.into_iter().filter(|r| r.0 == id);
        let actions = routes.flat_map(|r| r.1.actions);
        let inputs = actions.filter_map(|a| match a {
            Action::Input(list) => Some(list),
            _ => None,
        });
        inputs.flatten().collect()
    }
}
#[test]
fn a_drag_is_for_no_program() {
    let mut s = moving();
    for id in s.w.copies.keys() {
        s.w.d.pointer.peers.insert(*id);
    }
    s.super_space();
    s.settled();
    s.point(1700, s.edge() - 3);
    s.button(true);
    for e in [
        (REL, 0, 4),
        (REL, 1, 4),
        (REL, 8, 1),
        (BUTTON, 2, 1),
        (BUTTON, 2, 0),
        (BUTTON, 3, 1),
        (BUTTON, 3, 0),
        (BUTTON, 1, 0),
    ] {
        assert!(s.w.d.pulling(), "{e:?}");
        let routes = s.w.d.seat_input(&s.w.l, &batch(1, &[e]));
        let mut actions = routes.iter().flat_map(|r| &r.1.actions);
        assert!(!actions.any(|a| matches!(a, Action::Input(_))), "{e:?}");
    }
    assert!(!s.w.d.pulling());
    // After it the wheel is heard again.
    s.settled();
    s.point(1700, 10);
    assert!(!s.hears(ID, (REL, 8, 1)).is_empty());
}
/// A program that has the pointer keeps it at the edge too.
#[test]
fn nobody_takes_the_edge_from_a_program_with_the_pointer() {
    let took = |s: &mut Stage| {
        s.point(900, 2);
        s.button(true);
        s.w.d.pulling()
    };
    // Window 4 is maximised, and its first lines are the strip.
    let start = || {
        let mut s = moving();
        s.w.ask(4, ACTIVATE, 0);
        s
    };
    assert!(took(&mut start()));
    for mode in [RELATIVE, CONFINED] {
        let mut s = start();
        s.w.d.constrain(4, mode).unwrap();
        assert!(!took(&mut s), "{mode}");
    }
    // A button that went down in the bar belongs to it until it is up.
    let mut s = start();
    s.w.d.pointer.capture = Some((PANEL_ID, 2));
    assert!(!took(&mut s));
    // An open menu of a program goes by this press, and that is all that it does.
    let mut s = start();
    let popup = s.w.child(4, POPUP, (50, 150));
    s.w.picture(popup);
    s.turn();
    assert!(!took(&mut s));
}
/// A window has a button down, and the sheet that goes away is under the pointer.
#[test]
fn a_second_button_goes_to_the_window_that_has_the_first() {
    let mut s = moving();
    s.w.open(30, frame(400, 500, 400, 300));
    s.w.go(CONVERSATION, 200);
    s.w.d.raise(30);
    s.settled();
    s.w.go(CLOSED, 0);
    s.wait(20);
    s.point(600, s.shown(30).unwrap().image.geometry.content.y + 40);
    s.button(true);
    assert!(matches!(s.w.d.grab, Grab::Client(1)) && s.w.d.sliding());
    s.point(600, s.edge() / 2);
    assert_eq!(s.hears(30, (BUTTON, 2, 1)).len(), 1);
}
#[test]
fn a_key_in_a_drag_leaves_the_sheet_as_high_as_before() {
    let mut s = moving();
    s.super_space();
    s.settled();
    s.point(1700, s.edge() - 3);
    s.button(true);
    s.pull(400);
    assert_eq!(s.edge(), LOW + 400);
    s.super_space();
    assert!(!s.w.d.pulling());
    s.button(false);
    s.settled();
    s.super_space();
    s.settled();
    assert_eq!(s.w.at(), (RUNNER, LOW));
}
/// What does not go with the desktop is shown where it is, at each step.
#[test]
fn a_window_that_makes_no_room_stays_where_it_is() {
    let stays = |s: &mut Stage, id: u64| {
        let steps = std::iter::from_fn(|| {
            s.wait(20);
            s.w.d.sliding().then(|| {
                assert_eq!(s.shown(id).unwrap().image.geometry, s.w.geometry(id));
            })
        });
        assert!(steps.count() > 5);
    };
    // Without the policy it cannot be resized, and it goes nowhere else.
    let mut s = moving();
    let mut g = frame(200, 300, 400, 300);
    g.policy = false;
    s.w.open(30, g);
    s.w.go(CONVERSATION, 500);
    stays(&mut s, 30);
    // Over a fullscreen window nobody makes room.
    let mut s = moving();
    s.w.set(1, FULLSCREEN);
    s.w.open(30, frame(400, 100, 400, 300));
    s.w.go(CONVERSATION, 200);
    stays(&mut s, 30);
    // The sheet that goes away is above both, as it was while it was open.
    s.w.go(CLOSED, 0);
    s.wait(20);
    let view = s.w.d.view(s.w.d.scene.unwrap());
    let ids: Vec<u64> = view.layers.iter().map(|l| l.image.surface).collect();
    let at = |id| ids.iter().position(|i| *i == id).unwrap();
    assert!(at(ID) > at(1) && at(ID) > at(30) && s.edge() > 0);
}
/// A dialog that is too high for the room lies over the sheet, and does so on the way
/// too, until it has room.
#[test]
fn a_dialog_that_is_too_high_stays_above_the_sheet_on_the_way() {
    let mut s = moving();
    let dialog = s.w.child(1, DIALOG, (50, 300));
    s.w.picture(dialog);
    s.w.go(CONVERSATION, 800);
    s.settled();
    let above = |s: &Stage| {
        let view = s.w.d.view(s.w.d.scene.unwrap());
        let ids: Vec<u64> = view.layers.iter().map(|l| l.image.surface).collect();
        let at = |id| ids.iter().position(|i| *i == id).unwrap();
        at(dialog) > at(ID)
    };
    assert!(above(&s));
    s.w.go(RUNNER, LOW);
    let mut over = 0;
    while s.w.d.sliding() {
        if s.frame(dialog).y < s.edge() {
            assert!(above(&s), "edge {}", s.edge());
            over += 1;
        }
        s.turn();
    }
    assert!(over > 10 && !above(&s), "{over}");
}
/// The picture hangs from the edge, so the first line that is seen is not its first.
#[test]
fn the_pointer_in_a_sheet_that_comes_is_over_what_it_shows() {
    let mut s = moving();
    s.w.d.pointer.peers.insert(ID);
    s.w.go(CONVERSATION, 500);
    s.wait(40);
    s.w.ask(1, ACTIVATE, 0);
    let edge = s.edge();
    assert!(s.w.d.sliding() && edge < 500);
    s.point(700, edge - 30);
    let heard = s.hears(ID, (REL, 0, 1));
    assert_eq!(heard.last().unwrap().position, Some((701, 470)));
}
/// Nobody sees it, so nothing has to wake up for it.
#[test]
fn nothing_slides_while_another_picture_is_on_the_screen() {
    let mut s = moving();
    s.seat(false);
    s.w.d.move_sheet(&s.w.l, CONVERSATION, 300).unwrap();
    assert!(!s.w.d.sliding());
    s.seat(true);
    assert_eq!((s.edge(), s.w.d.sliding()), (300, false));
}
/// A height of 0 is the one that it has. It names none for the runner.
#[test]
fn only_a_real_height_is_one_for_the_runner() {
    let mut s = moving();
    s.w.go(CONVERSATION, 300);
    s.w.go(CLOSED, 0);
    s.settled();
    s.take_edge();
    s.pull(100);
    s.button(false);
    assert_eq!(s.w.at(), (RUNNER, LOW));
}
/// The bar comes back while the hand rests at the lowest place. The edge goes up with
/// the room, once, and nobody wakes up again for it.
#[test]
fn the_edge_stays_in_the_room_when_the_bar_comes() {
    let mut s = moving();
    s.w.bar(false);
    s.take_edge();
    s.pull(5000);
    assert_eq!(s.edge(), MOST + BAR);
    s.w.bar(true);
    s.wait(PACE);
    assert_eq!(s.w.d.pull_deadline(), u64::MAX);
    assert_eq!((s.edge(), s.w.d.top()), (MOST, MOST));
    let r = s.frame(4);
    assert!(r.y >= MOST && r.y + r.h <= 1080 - BAR);
    s.button(false);
    s.settled();
    assert_eq!((s.w.at(), s.edge()), ((CONVERSATION, MOST), MOST));
}
/// What the check in a guest does: the program slides ten times and the hand takes the
/// edge to each position. Then all is as if nothing had moved.
#[test]
fn nothing_is_left_behind_after_slides_and_drags() {
    let mut s = moving();
    s.w.go(CONVERSATION, 240);
    s.settled();
    let before = (s.w.others(), s.w.d.keys(), s.w.at());
    let rests = |s: &Stage, step: &str| {
        let d = &s.w.d;
        let c = &d.controls;
        assert!(!d.sliding() && !d.pulling(), "{step}");
        assert_eq!(d.pull_deadline(), u64::MAX, "{step}");
        assert_eq!(d.view(d.scene.unwrap()), d.scene.unwrap(), "{step}");
        assert!(matches!(d.grab, Grab::None) && d.pointer.capture.is_none());
        assert_eq!((d.held, d.scene.unwrap().buttons), ([0; 4], 0), "{step}");
        // What is pressed from now on is for the window with the keys.
        assert!(c.keys.waiting() == 0 && c.keys.since() <= s.now, "{step}");
    };
    for _ in 0..5 {
        for (position, height) in [(CLOSED, 0), (CONVERSATION, 240)] {
            s.w.go(position, height);
            assert!(s.w.d.sliding());
            s.settled();
            rests(&s, "slide");
        }
    }
    assert_eq!((s.w.others(), s.w.d.keys(), s.w.at()), before);
    s.point(1900, 232);
    let drags = [
        (0, CLOSED),
        (100, RUNNER),
        (280, CONVERSATION),
        (0, CLOSED),
        (240, CONVERSATION),
        (0, CLOSED),
    ];
    for (to, at) in drags {
        s.button(true);
        assert!(s.w.d.pulling());
        s.pull(to - s.edge() as i32);
        s.wait(200);
        s.button(false);
        assert_eq!(s.w.at().0, at);
        s.settled();
        rests(&s, "drag");
        s.letters(&[A, B]);
        let whose = if at == CLOSED { 1 } else { ID };
        assert_eq!(s.heard(), [(whose, A), (whose, B)], "at {to}");
        s.got.clear();
        // To where the edge is by now.
        s.point(1900, s.edge().max(9) - 8);
    }
    // Closed it owes nothing to anybody, and the keys are where they were.
    assert!(s.w.d.controls.hold.is_none());
    s.letters(&[A]);
    assert_eq!(s.typed(1), [A]);
    s.w.go(CONVERSATION, 240);
    s.settled();
    assert_eq!((s.w.others(), s.w.d.keys(), s.w.at()), before);
}
/// With the edge in the hand the person chooses who has the next keys, as with the key.
/// So a pause in which nothing was lost is over, and one after a loss is not.
#[test]
fn the_hand_ends_a_pause_in_which_no_key_was_lost() {
    for opens in [true, false] {
        for lost in [false, true] {
            for gap in [20, 100, 250, 450] {
                let mut s = moving();
                if !opens {
                    s.w.go(CONVERSATION, 300);
                    s.w.ask(1, ACTIVATE, 0);
                    s.settled();
                }
                s.pause();
                // A window comes by itself while the person types for another one.
                s.letters(&[C]);
                s.w.open(20, frame(300, 500, 400, 300));
                s.turn();
                s.turn();
                assert!(!s.w.d.controls.keys.whole() && s.w.d.keys() == Some(20));
                if lost {
                    s.letters(&[C]);
                }
                assert_eq!(s.heard(), [(1, C)]);
                s.got.clear();
                if opens {
                    s.take_edge();
                    s.pull(100);
                    s.button(false);
                } else {
                    s.point(1700, s.edge() - 3);
                    s.button(true);
                    s.pull(-300);
                    s.button(false);
                }
                s.wait(gap);
                let whose = if opens { ID } else { 20 };
                let what = format!("opens {opens}, lost {lost}, {gap} ms");
                s.letters(&[A, B]);
                let want = if lost {
                    vec![]
                } else {
                    vec![(whose, A), (whose, B)]
                };
                assert_eq!(s.heard(), want, "{what}");
                s.pause();
                s.letters(&[A]);
                assert_eq!(s.heard()[want.len()..], [(whose, A)], "{what}");
            }
        }
    }
}
/// Without any pause before it, from the moment that it opens or closes.
#[test]
fn letters_right_after_the_hand_are_for_what_it_chose() {
    for gap in [0, 20, 100, 250, 450] {
        let mut s = moving();
        s.take_edge();
        s.pull(100);
        s.wait(gap);
        s.letters(&[A]);
        s.turn();
        s.button(false);
        s.wait(gap);
        s.letters(&[B]);
        s.turn();
        assert_eq!(s.heard(), [(ID, A), (ID, B)], "{gap}");
        s.point(1700, s.edge() - 3);
        s.button(true);
        s.pull(-300);
        // The hand still has it, and so has the sheet the keys.
        s.letters(&[C]);
        s.button(false);
        s.got.clear();
        s.wait(gap);
        s.letters(&[A, B]);
        s.turn();
        assert_eq!(s.heard(), [(1, A), (1, B)], "{gap}");
    }
}
/// The mouse and the keyboard are two devices, so a letter can be read after a later
/// move of the hand. It was not meant for what the hand has chosen.
#[test]
fn a_letter_from_before_the_hand_moved_the_keys_is_for_nobody() {
    for opens in [true, false] {
        let mut s = moving();
        s.take_edge();
        if !opens {
            s.pull(100);
            s.wait(400);
        }
        s.pause();
        let before = s.now;
        s.wait(5);
        if opens {
            s.pull(100);
        } else {
            s.pull(-100);
            s.button(false);
        }
        let chosen = s.now - MS;
        assert_eq!(s.w.d.controls.keys.since(), chosen);
        s.late(A, before + MS);
        s.turn();
        assert_eq!(s.heard(), [], "opens {opens}");
        // It was lost, so a pause has to come.
        s.letters(&[B]);
        s.pause();
        s.letters(&[C]);
        let whose = if opens { ID } else { 1 };
        assert_eq!(s.heard(), [(whose, C)], "opens {opens}");
        assert!(s.w.d.held == [0; 4]);
    }
}
/// `windowd` can be behind when it reads what the hand did, as a frame takes half a second on
/// a large screen without a fast GPU. The times are those of two boots at 1920x1200: when
/// it read the drag, the letter and the release, and when the sheet showed its new size.
/// The person chose the sheet, so the letter is for it as long as the sheet is not given up.
#[test]
fn a_letter_waits_for_the_sheet_however_late_the_drag_is_read() {
    const F: u16 = 9;
    for [drag, letter, release, shows] in [
        [1060, 1060, 1950, 2470],
        [1470, 1840, 2180, 2230],
        [1470, 1470, 1470, 2230],
        [1900, 2400, 2900, 3900],
    ] {
        let mut s = moving();
        s.pause();
        s.draws = false;
        s.point(990, 3);
        let began = s.now;
        // One message for all that is read at the same time.
        let events = [
            (drag, BUTTON, 1, 1, 0),
            (drag, REL, 1, 90, 10),
            (letter, KEY, F, 1, 60),
            (letter, KEY, F, 0, 110),
            (release, BUTTON, 1, 0, 160),
        ];
        for read in events.chunk_by(|a, b| a.0 == b.0) {
            s.now = s.now.max(began + read[0].0 * MS);
            s.turn();
            let all: Vec<_> = read.iter().map(|e| (e.1, e.2, e.3)).collect();
            let mut b = batch(s.epoch, &all);
            for (e, from) in b.input.events.iter_mut().zip(read) {
                e.time_ns = began + from.4 * MS;
            }
            let routes = s.w.d.seat_input(&s.w.l, &b);
            s.take(routes);
            s.turn();
        }
        s.now = began + shows * MS;
        s.draws = true;
        s.turn();
        s.turn();
        assert_eq!(
            (s.w.at(), s.heard()),
            ((RUNNER, LOW), vec![(ID, F)]),
            "{drag} {shows}"
        );
        assert_eq!(s.failed, 0);
    }
}
/// What the check in a guest types: Super+Space closes the open sheet, a drag opens it,
/// and then comes an F. The sheet hears Super, as it has the keys then and nobody knows
/// yet what will follow. It hears neither Space nor any release.
#[test]
fn an_open_sheet_hears_the_super_that_closes_it() {
    const SUPER: u16 = 0xe3;
    const F: u16 = 9;
    let mut s = moving();
    s.super_space();
    s.settled();
    assert!(s.sheet_has_keys());
    s.got.clear();
    for (code, value, mods) in [
        (SUPER, 1, mods::SUPER),
        (SPACE, 1, mods::SUPER),
        (SPACE, 0, mods::SUPER),
        (SUPER, 0, 0),
    ] {
        s.event(KEY, code, value, mods);
    }
    s.settled();
    assert_eq!((s.w.at(), s.w.d.keys()), ((CLOSED, 0), Some(1)));
    s.take_edge();
    s.pull(90);
    s.letters(&[F]);
    s.button(false);
    s.settled();
    let all: Vec<_> = s.got.iter().map(|(id, k)| (*id, k.code, k.value)).collect();
    assert_eq!(all, [(ID, SUPER, 1), (ID, F, 1), (ID, F, 0)]);
}
/// What the hand does without choosing counts for no key: it takes the edge, it drags an
/// open sheet to another height, and it lets go of it there.
#[test]
fn only_opening_and_closing_have_the_time_of_a_choice() {
    let mut s = moving();
    s.take_edge();
    let before = s.w.d.controls.keys.since();
    s.pull(20);
    assert_eq!(s.w.d.controls.keys.since(), before, "not open yet");
    s.pull(80);
    let opened = s.w.d.controls.keys.since();
    assert_eq!(opened, s.now - MS);
    s.wait(300);
    s.pull(150);
    s.button(false);
    assert_eq!(
        (s.at(), s.w.d.controls.keys.since()),
        (CONVERSATION, opened)
    );
    // The letter from before the last pull and the release is for the sheet.
    s.late(A, opened + 100 * MS);
    s.turn();
    assert_eq!(s.typed(ID), [A]);
}
/// The hand opens and closes it as the key does. So what the person began while the
/// edge was in the hand is over then, and nothing of it gets a key.
#[test]
fn the_hand_ends_what_was_begun_before() {
    // The answer of the switcher, to a choice from before the sheet moved.
    for opens in [true, false] {
        let mut s = moving();
        s.bind_switcher();
        s.take_edge();
        if !opens {
            s.pull(100);
            s.turn();
        }
        s.key(TAB, mods::SUPER);
        s.event(KEY, 0xe3, 0, 0);
        assert_eq!(s.told, [(SWITCHER, BEGIN), (SWITCHER, ACCEPT)]);
        if opens {
            s.pull(100);
        } else {
            s.pull(-200);
            s.button(false);
        }
        let has = if opens { ID } else { 1 };
        s.letters(&[A]);
        assert!(s.activate(SWITCHER, 3).is_err(), "{opens}");
        s.letters(&[B]);
        assert_eq!(s.heard(), [(has, A), (has, B)]);
        assert_eq!(s.w.d.keys(), Some(has));
    }
    // One that is still open.
    let mut s = moving();
    s.bind_switcher();
    s.take_edge();
    s.event(KEY, TAB, 1, mods::SUPER);
    s.pull(100);
    assert_eq!(s.told, [(SWITCHER, BEGIN), (SWITCHER, CANCEL)]);
    s.event(KEY, 0xe3, 0, 0);
    s.letters(&[A]);
    assert_eq!(s.heard(), [(ID, A)]);
    // A menu, and a program that waits for a click on a window.
    let mut s = moving();
    s.take_edge();
    s.key(ESCAPE, mods::SUPER);
    assert!(s.w.d.menu_open());
    s.pull(100);
    assert!(!s.w.d.menu_open() && s.sheet_has_keys());
    let mut s = moving();
    s.take_edge();
    s.w.d.start_pick(1, GEOMETRY).unwrap();
    s.pull(100);
    assert!(!s.w.d.controls.picking() && s.sheet_has_keys());
}
#[test]
fn the_hand_closes_the_launcher() {
    for shows in [false, true] {
        let mut s = Stage::of(World::with_sheet());
        s.w.d.set_motion(true);
        s.w.ask(1, ACTIVATE, 0);
        s.bind_launcher().unwrap();
        s.turn();
        s.take_edge();
        s.super_space();
        assert!(s.w.d.pulling() && s.w.d.choosing(LAUNCHER));
        if shows {
            s.launcher_shows();
            assert_eq!(s.w.d.keys(), Some(LAUNCHER));
        }
        s.pull(100);
        assert_eq!(s.told, [(LAUNCHER, BEGIN), (LAUNCHER, CANCEL)]);
        assert!(!s.w.d.choosing(LAUNCHER) && !s.w.d.on_desktop(LAUNCHER));
        // Enter would start a program.
        s.letters(&[ENTER, A]);
        assert_eq!((s.heard(), s.told.len()), (vec![(ID, ENTER), (ID, A)], 2));
        s.pull(-200);
        s.button(false);
        s.letters(&[B]);
        assert_eq!(s.typed(1), [B], "{shows}");
    }
}
/// The launcher is no window from before. What lay below it is.
#[test]
fn a_window_that_came_over_the_launcher_does_not_get_the_keys() {
    let mut s = Stage::of(World::with_sheet());
    s.w.ask(1, ACTIVATE, 0);
    s.bind_launcher().unwrap();
    s.turn();
    s.take_edge();
    s.super_space();
    s.launcher_shows();
    s.pull(100);
    s.comes(20);
    assert_eq!(s.w.d.keys(), Some(ID));
    s.pull(-200);
    s.button(false);
    assert_eq!((s.at(), s.w.d.keys()), (CLOSED, Some(1)));
}
#[test]
fn a_click_on_the_edge_chooses_nothing() {
    // Nor does it begin the half second again after a click that starts a program.
    let mut s = moving();
    s.pause();
    let sight = s.w.d.sight();
    s.w.d.controls.keys.start(None, s.now, &sight);
    s.wait(400);
    s.take_edge();
    s.button(false);
    s.wait(200);
    s.letters(&[A]);
    assert_eq!(s.typed(1), [A]);
    // The press is owed, and goes to who binds the key next.
    for clicks in [false, true] {
        let mut s = Stage::of(World::with_sheet());
        s.w.d.set_motion(true);
        s.w.ask(1, ACTIVATE, 0);
        s.turn();
        s.super_space();
        assert!(s.nobody());
        if clicks {
            s.take_edge();
            assert!(s.w.d.pulling() && s.nobody());
            s.button(false);
        }
        s.letters(&[A]);
        assert!(s.nobody() && s.heard().is_empty());
        s.bind().unwrap();
        s.turn();
        assert_eq!((s.at(), s.w.d.keys()), (RUNNER, Some(ID)));
        s.super_space();
        s.pause();
        s.letters(&[B]);
        assert_eq!(s.typed(1), [B], "{clicks}");
    }
    // The answer of the switcher is still the person's last choice.
    let mut s = moving();
    s.bind_switcher();
    s.key(TAB, mods::SUPER);
    s.event(KEY, 0xe3, 0, 0);
    s.letters(&[A]);
    s.take_edge();
    assert!(s.w.d.pulling());
    s.button(false);
    s.activate(SWITCHER, 3).unwrap();
    s.turn();
    assert_eq!((s.w.d.keys(), s.heard()), (Some(3), vec![(3, A)]));
    // The first click that is one: a window has the keys, and nobody opens the sheet.
    let mut s = Stage::of(World::with_sheet());
    s.w.ask(1, ACTIVATE, 0);
    s.super_space();
    s.click_in(1);
    s.bind().unwrap();
    s.turn();
    assert_eq!((s.at(), s.w.d.keys()), (CLOSED, Some(1)));
}
#[test]
fn a_drag_open_and_shut_chooses_nothing() {
    for owed in [false, true] {
        let mut s = Stage::of(World::with_sheet());
        s.w.d.set_motion(true);
        s.w.ask(1, ACTIVATE, 0);
        s.turn();
        if owed {
            s.super_space();
        }
        s.take_edge();
        s.pull(100);
        s.turn();
        s.letters(&[A]);
        s.pull(-200);
        s.button(false);
        assert_eq!((s.at(), s.w.d.keys()), (CLOSED, Some(1)), "{owed}");
        s.pause();
        s.letters(&[B]);
        assert_eq!(s.heard(), [(ID, A), (1, B)]);
        // The press is not owed any more.
        s.bind().unwrap();
        s.turn();
        assert_eq!(s.at(), CLOSED);
    }
}
/// Sliding, in the hand, and let go half way. No letter is lost on the way, and none
/// goes to two windows.
#[test]
fn whose_the_keys_are_on_the_way() {
    let mut s = moving();
    let letters: Vec<u16> = (4..24).collect();
    s.super_space();
    for code in &letters {
        s.letters(&[*code]);
    }
    assert!(s.w.d.sliding() && s.edge() < LOW);
    assert_eq!((s.typed(ID), s.typed(1)), (letters.clone(), vec![]));
    // The slide turns round, and window 1 was to be seen all the time.
    s.super_space();
    s.letters(&[A]);
    assert!(s.w.d.sliding());
    assert_eq!((s.typed(ID), s.typed(1)), (letters, vec![A]));
    // The hand. Until the sheet opens the keys are where they were, and an open one
    // has them until the hand lets go.
    for (let_go, after) in [(33, 1), (34, ID), (100, ID), (400, ID)] {
        let mut s = moving();
        s.take_edge();
        let mut want = vec![];
        for (edge, whose) in [(33, 1), (34, ID), (300, ID), (10, ID), (let_go, ID)] {
            s.pull(edge - s.edge() as i32);
            s.letters(&[B]);
            s.turn();
            s.turn();
            want.push((whose, B));
            assert_eq!((s.edge(), s.heard()), (edge as u32, want.clone()));
        }
        s.button(false);
        s.letters(&[C]);
        want.push((after, C));
        assert_eq!(s.heard(), want, "{let_go}");
    }
}
/// Another picture on the screen, or the lock, while it slides or is dragged. A letter
/// that comes before the desktop shows again is for nobody.
#[test]
fn whose_the_keys_are_after_something_else_on_the_screen() {
    // What it is, whether the edge is in the hand, and who has the keys afterwards.
    for (lock, pulls, after) in [
        (false, false, ID),
        (false, true, ID),
        (true, false, 1),
        (true, true, 1),
    ] {
        let mut s = moving();
        if pulls {
            s.take_edge();
            s.pull(100);
        } else {
            s.super_space();
        }
        s.wait(20);
        s.turn();
        s.letters(&[A]);
        assert_eq!(s.heard(), [(ID, A)]);
        if lock {
            s.lock(true);
        }
        s.seat(false);
        s.shows = false;
        s.seat(true);
        if lock {
            s.lock(false);
        }
        assert!(!s.w.d.sliding() && !s.w.d.pulling());
        s.letters(&[B]);
        assert_eq!(s.heard(), [(ID, A)], "{lock} {pulls}");
        s.shows = true;
        s.turn();
        s.turn();
        s.pause();
        s.letters(&[C]);
        assert_eq!(s.heard(), [(ID, A), (after, C)], "{lock} {pulls}");
    }
}
/// The frames themselves: one that was painted before a line of the sheet shows does
/// not end the wait, and the one that goes away hides nobody.
#[test]
fn a_frame_on_its_way_during_a_slide() {
    let paint = |s: &mut Stage| {
        // The pointer is in it, so there is always something to paint.
        s.w.d.scene.as_mut().unwrap().x ^= 8;
        let mut pixels = vec![0; (s.w.l.stride * s.w.l.height) as usize];
        s.w.d.paint(&s.w.l, &mut pixels).unwrap().unwrap()
    };
    let mut s = moving();
    let first = paint(&mut s);
    ack(&mut s.w.d, first, true);
    s.shows = false;
    s.super_space();
    s.turn();
    // At the very beginning of the slide, so this one has no line of the sheet.
    s.w.d.clock(s.now - 4 * MS);
    assert_eq!(s.edge(), 0);
    let early = paint(&mut s);
    s.letters(&[A]);
    s.wait(30);
    ack(&mut s.w.d, early, true);
    s.turn();
    assert!(s.heard().is_empty() && s.w.d.focused(ID));
    let next = paint(&mut s);
    s.letters(&[B]);
    assert!(s.heard().is_empty());
    ack(&mut s.w.d, next, true);
    s.turn();
    assert_eq!(s.heard(), [(ID, A), (ID, B)]);
    // A frame with the sheet comes after its end, and window 1 is in it too.
    let late = paint(&mut s);
    s.super_space();
    s.letters(&[C]);
    assert_eq!(s.typed(1), [C]);
    ack(&mut s.w.d, late, true);
    s.turn();
    s.letters(&[A]);
    assert_eq!(s.typed(1), [C, A]);
}
/// A window that a program opens meanwhile. Its first frame shows it on the way.
#[test]
fn a_new_window_during_a_slide_has_no_key_before_its_frame() {
    let mut s = moving();
    s.w.go(CONVERSATION, 500);
    s.w.ask(1, ACTIVATE, 0);
    s.wait(30);
    s.turn();
    s.shows = false;
    s.w.open(20, frame(300, 200, 400, 300));
    s.turn();
    s.letters(&[A]);
    s.shows = true;
    s.turn();
    assert!(s.w.d.sliding());
    s.letters(&[B]);
    assert_eq!((s.heard(), s.w.d.keys()), (vec![(1, A)], Some(20)));
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(1, A), (20, C)]);
}
/// The launcher and the switcher are for the next key or click, also before they show.
#[test]
fn a_chooser_keeps_the_edge_from_the_hand() {
    for (by, shows) in [(LAUNCHER, false), (LAUNCHER, true), (SWITCHER, false)] {
        let mut s = Stage::of(World::with_sheet());
        s.w.d.set_motion(true);
        s.w.ask(1, ACTIVATE, 0);
        s.bind_launcher().unwrap();
        s.bind_switcher();
        s.turn();
        if by == SWITCHER {
            s.event(KEY, TAB, 1, mods::SUPER);
        } else {
            s.super_space();
        }
        if shows {
            s.launcher_shows();
        }
        assert!(s.w.d.choosing(by));
        s.take_edge();
        assert!(!s.w.d.pulling(), "{by} {shows}");
        s.pull(100);
        s.button(false);
        assert_eq!(s.w.at(), (CLOSED, 0));
    }
}
/// The keys leave the sheet while a letter is down in it, and nobody had them
/// before. The last way is a launcher that has the key by now.
#[test]
fn a_letter_that_is_down_in_the_sheet_is_for_nobody_else() {
    for how in 0..4 {
        let mut s = Stage::new();
        s.w.d.scene.as_mut().unwrap().focused = false;
        s.super_space();
        s.wait(20);
        s.turn();
        s.event(KEY, 4, 1, 0);
        s.turn();
        assert!(s.sheet_has_keys() && s.w.d.held != [0; 4], "{how}");
        match how {
            0 => {
                s.w.try_go(CLOSED, 0).unwrap();
            }
            1 => s.super_space(),
            2 => {
                s.point(1900, s.edge() - 5);
                s.button(true);
                s.pull(-300);
                s.button(false);
            }
            _ => {
                s.w.d.unregister_controls(ID);
                s.bind_launcher().unwrap();
                s.super_space();
            }
        }
        assert!(s.nobody(), "{how}");
        assert_eq!(s.w.d.held, [0; 4], "{how}");
    }
}
#[test]
fn a_slide_holds_up_nothing() {
    // The keys go where they went, on each turn of it.
    let mut s = moving();
    s.w.go(CONVERSATION, 300);
    s.w.ask(1, ACTIVATE, 0);
    let mut n = 0;
    while s.w.d.sliding() {
        s.letters(&[A]);
        n += 1;
        assert_eq!(s.typed(1).len(), n);
    }
    assert!(n > 50);
    s.super_space();
    assert!(s.w.d.sliding());
    s.letters(&[B]);
    assert_eq!(s.typed(1).last(), Some(&B));
    // The lock, another picture on the screen, and the end of the program.
    type End = fn(&mut Stage);
    let ends: [(&str, End); 4] = [
        ("lock", |s| s.lock(true)),
        ("prompt", |s| s.seat(false)),
        ("console", |s| s.seat(true)),
        ("end", |s| s.end()),
    ];
    for (name, end) in ends {
        for pulls in [false, true] {
            let mut s = moving();
            let places = s.w.others();
            if pulls {
                s.take_edge();
                s.pull(100);
            } else {
                s.w.go(CONVERSATION, 300);
                s.wait(40);
            }
            end(&mut s);
            s.w.turn();
            assert!(!s.w.d.sliding() && !s.w.d.pulling(), "{name}");
            let want = match (name, pulls) {
                ("lock" | "end", _) => 0,
                (_, true) => LOW,
                _ => 300,
            };
            assert_eq!(s.edge(), want, "{name} {pulls}");
            // What is shown is what is.
            let d = &s.w.d;
            assert_eq!(d.view(d.scene.unwrap()), d.scene.unwrap());
            if want == 0 {
                assert_eq!(s.w.others(), places);
            }
        }
    }
}
/// The hand is so high that letting go closes the sheet, and then something else is on the
/// screen. No release comes after that, so it counts as one.
#[test]
fn what_ends_a_drag_at_the_top_closes_the_sheet() {
    type End = fn(&mut Stage);
    let ends: [(&str, End); 3] = [
        ("lock", |s| s.lock(true)),
        ("prompt", |s| s.seat(false)),
        ("console", |s| s.seat(true)),
    ];
    for (name, end) in ends {
        for by_hand in [false, true] {
            let mut s = moving();
            let places = s.w.others();
            if by_hand {
                s.take_edge();
                s.pull(100);
                s.pull(-90);
            } else {
                s.super_space();
                s.settled();
                s.point(1700, s.edge() - 3);
                s.button(true);
                s.pull(20 - s.edge() as i32);
            }
            assert!(s.w.d.pulling() && s.edge() < LEAST && s.sheet_has_keys());
            end(&mut s);
            assert!(!s.w.d.pulling() && !s.w.d.sliding(), "{name}");
            s.lock(false);
            s.seat(true);
            s.settled();
            let now = (s.w.at(), s.w.d.keys(), s.w.others());
            assert_eq!(now, ((CLOSED, 0), Some(1), places), "{name} {by_hand}");
        }
    }
}
/// The person chose nothing by that, so a pause goes on, and the last choice is as old as
/// before. The sheet's own program cannot take the edge, but a window that fills the screen
/// can, and so can a bar that leaves no room.
#[test]
fn what_takes_the_edge_from_the_hand_is_no_choice() {
    type End = fn(&mut Stage);
    let ends: [(&str, End); 4] = [
        ("fullscreen", |s| {
            let g = s.w.d.request_fullscreen(&s.w.l, 1, true).unwrap();
            s.w.tell(1, g);
            s.turn();
        }),
        ("bar", |s| {
            s.w.l.height = 260;
            s.turn();
        }),
        ("lock", |s| s.lock(true)),
        // A key and the pause come between the new epoch and the turn that closes the sheet.
        ("console", |s| {
            s.epoch += 1;
            s.w.d.state(state(s.epoch, true)).unwrap();
            for mut e in batch(s.epoch, &[(KEY, C, 1), (KEY, C, 0)]).input.events {
                e.time_ns = s.now;
                let sight = s.w.d.sight();
                let _ = s.w.d.controls.keys.hear(&e, &sight);
            }
            s.w.d.controls.keys.lose(s.now);
            s.turn();
        }),
    ];
    for (name, end) in ends {
        let mut s = moving();
        s.w.go(CONVERSATION, 300);
        s.w.ask(1, ACTIVATE, 0);
        s.settled();
        s.point(1700, s.edge() - 3);
        s.button(true);
        s.pull(20 - s.edge() as i32);
        // The person types, and a pause begins.
        s.letters(&[C]);
        s.got.clear();
        s.w.d.controls.keys.lose(s.now);
        s.w.go(CLOSED, 0);
        assert!(s.w.d.pulling() && s.edge() < LEAST);
        end(&mut s);
        assert!(!s.w.d.pulling(), "{name}");
        assert_eq!(s.w.at().0, CLOSED, "{name}");
        s.lock(false);
        let c = &s.w.d.controls;
        assert!(!c.keys.whole(), "{name}");
        s.letters(&[A]);
        assert_eq!(s.heard(), [], "{name}");
        s.pause();
        s.letters(&[B]);
        assert_eq!(s.heard(), [(1, B)], "{name}");
    }
}
#[test]
fn a_fullscreen_window_ends_the_slide() {
    let mut s = moving();
    s.w.go(CONVERSATION, 300);
    s.wait(40);
    s.w.ask(1, ACTIVATE, 0);
    let g = s.w.d.request_fullscreen(&s.w.l, 1, true).unwrap();
    s.w.tell(1, g);
    s.turn();
    assert_eq!(
        (s.w.at(), s.w.d.sliding(), s.edge()),
        ((CLOSED, 0), false, 0)
    );
    // Over it the sheet slides, and no window does.
    let others = s.w.others();
    s.super_space();
    s.wait(40);
    assert!(s.w.d.sliding() && (1..300).contains(&s.edge()));
    assert_eq!((s.frame(ID).h, s.frame(1).h), (s.edge(), 1080));
    assert_eq!(s.w.others(), others);
}
/// Paints as `windowd` does, and compares that with the same picture made whole.
struct Screen {
    pixels: Vec<u32>,
    frames: usize,
}
impl Screen {
    fn frame(&mut self, s: &mut Stage) {
        let Some(frame) = s.w.d.paint(&s.w.l, &mut self.pixels).unwrap() else {
            return;
        };
        s.w.d
            .shown(SeatShown {
                submission: frame.submission,
                presented: true,
                time_ns: 42,
            })
            .unwrap();
        self.frames += 1;
    }
    fn is_whole(&self, s: &Stage, what: &str) {
        let whole = painted(s);
        let wrong = self.pixels.iter().zip(&whole).position(|(a, b)| a != b);
        let at = wrong.map(|i| (i % 400, i / 400, self.pixels[i], whole[i]));
        assert_eq!(at, None, "{what}, edge {}", s.edge());
    }
}
#[test]
fn damage_covers_every_frame_that_moved() {
    let mut s = striped();
    s.shows = false;
    s.w.open(2, frame(180, 150, 200, 150));
    stripes(&mut s, 2);
    let (w, h) = (s.w.l.stride, s.w.l.height);
    let mut screen = Screen {
        pixels: vec![0; (w * h) as usize],
        frames: 0,
    };
    let mut dice = walk::Dice(77);
    let mut moved = 0;
    for _ in 0..250 {
        let what = dice.roll(9);
        match what {
            0 => s.super_space(),
            1 => s.w.go(CONVERSATION, 100 + dice.roll(120)),
            2 => {
                let y = s.edge().saturating_sub(2);
                s.point(390, y);
                s.button(true);
            }
            3 => s.button(false),
            4 | 5 => s.pull(dice.roll(140) as i32 - 60),
            6 => {
                let id = 1 + u64::from(dice.roll(2));
                s.w.picture(id);
                stripes(&mut s, id);
            }
            _ => s.wait(u64::from(dice.roll(60))),
        }
        if s.w.d.spaces.layer(&s.w.d.scene.unwrap(), ID).is_some() {
            stripes(&mut s, ID);
        }
        let on_the_way = s.w.d.sliding() || s.w.d.pulling();
        screen.frame(&mut s);
        screen.is_whole(&s, &format!("step {what}"));
        moved += usize::from(on_the_way);
    }
    assert!(
        moved > 100 && screen.frames > 150,
        "{moved} {}",
        screen.frames
    );
}

/// Random evenings with the edge of the desktop. The rule: whatever slides, is
/// dragged, locked, covered, or ends, each window is where the person left it.
struct Evening {
    s: Stage,
    dice: walk::Dice,
    /// The place of each window in the full desktop, as the person left it.
    places: BTreeMap<u64, Saved>,
    next: u64,
    locked: bool,
    enabled: bool,
    log: Vec<String>,
    /// How often something ended a slide or a drag.
    ended: usize,
}
impl Evening {
    fn new(seed: u32) -> Self {
        let mut s = moving();
        s.w.d.set_motion(!seed.is_multiple_of(5));
        let mut e = Self {
            s,
            dice: walk::Dice(seed.wrapping_mul(0x9e37_79b9) | 1),
            places: BTreeMap::new(),
            next: 20,
            locked: false,
            enabled: true,
            log: vec![],
            ended: 0,
        };
        e.places = e.now();
        e
    }
    fn now(&self) -> BTreeMap<u64, Saved> {
        let ids = self.s.w.copies.keys().filter(|id| **id != ID);
        ids.map(|&id| (id, self.s.w.d.saved(id).unwrap())).collect()
    }
    /// Not a word of the state or the desktop, which commands may change.
    fn compare(&self) {
        let now = self.now();
        assert!(now.keys().eq(self.places.keys()));
        for (id, was) in &self.places {
            assert_eq!(now[id].normal, was.normal, "window {id}");
        }
    }
    fn window(&mut self) -> u64 {
        let all: Vec<u64> = self.places.keys().copied().collect();
        all[self.dice.roll(all.len() as u32) as usize]
    }
    fn owner(&self) -> bool {
        self.s.w.copies.contains_key(&ID)
    }
    fn step(&mut self) {
        let d = &self.s.w.d;
        let moving = d.sliding() || d.pulling();
        let what = self.dice.roll(24);
        self.log
            .push(format!("{what} at {} edge {}\n", self.s.now / MS, d.edge()));
        // The person moves a window by this one, and by no other.
        let mut moves = false;
        match what {
            0..=2 => self.s.super_space(),
            3 | 4 => {
                let down = self.s.edge().saturating_sub(1 + self.dice.roll(14));
                let x = self.dice.roll(1920);
                self.s.point(x, down);
                // It may be a title that is there.
                moves = !self.s.w.d.pulling();
                self.s.button(true);
                moves &= !self.s.w.d.pulling();
            }
            5..=7 => {
                moves = !self.s.w.d.pulling();
                let by = self.dice.roll(900) as i32 - 400;
                self.s.pull(by);
            }
            8 => self.s.button(false),
            9 => {
                self.s.button(false);
                let id = self.window();
                if let Some(l) = self.s.shown(id) {
                    let r = l.image.geometry.outer();
                    self.s.point(r.x + r.w / 2, r.y + 14);
                    self.s.button(true);
                    if self.owner() && self.dice.roll(3) == 0 {
                        // Its program closes the sheet meanwhile.
                        let _ = self.s.w.try_go(CLOSED, 0);
                    }
                    self.s.pull(self.dice.roll(200) as i32 - 100);
                    self.s.button(false);
                    moves = true;
                }
            }
            10 => {
                let (x, y) = (self.dice.roll(1920), self.dice.roll(1040));
                self.s.button(false);
                self.s.click(x, y);
            }
            11 => {
                let id = self.next;
                if self.places.len() < 13 && self.enabled {
                    self.next += 1;
                    self.s
                        .w
                        .open(id, frame(400, 300 + self.dice.roll(300), 300, 300));
                    self.places.insert(id, self.s.w.d.saved(id).unwrap());
                }
            }
            12 => {
                let id = self.window();
                if self.places.len() > 5 {
                    self.s.w.d.retire_surface(id, self.s.now);
                    self.s.w.copies.remove(&id);
                    self.places.remove(&id);
                    self.s.turn();
                }
            }
            13 if self.owner() => {
                self.locked = !self.locked;
                self.s.lock(self.locked);
            }
            14 => {
                self.enabled = !self.enabled;
                self.s.seat(self.enabled);
            }
            15 if self.owner() => {
                let to = [CLOSED, RUNNER, CONVERSATION, WINDOW][self.dice.roll(4) as usize];
                let height = 34 + self.dice.roll(700);
                let _ = self.s.w.try_go(to, height);
            }
            16 if self.dice.roll(3) == 0 => {
                if self.owner() {
                    self.s.end();
                    self.locked = false;
                } else {
                    self.s.w.owner();
                    self.s.w.d.lease(true);
                    if self.s.w.try_go(CLOSED, 60).is_err() {
                        self.s.end();
                    } else {
                        self.s.draws = true;
                        self.s.draw();
                        let _ = self.s.bind();
                    }
                }
            }
            17 => self.s.draws = self.dice.roll(3) != 0,
            18 => {
                let (id, state) = (self.window(), self.dice.roll(3));
                let state = [NORMAL, MAXIMIZED, MINIMIZED][state as usize];
                let _ = self.s.w.try_ask(Manage {
                    generation: 7,
                    operation: SET_STATE,
                    value: state,
                    target: id,
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                });
            }
            19 => {
                let id = self.window();
                let on = self.dice.roll(2) == 0;
                if let Ok(g) = self.s.w.d.request_fullscreen(&self.s.w.l, id, on) {
                    self.s.w.tell(id, g);
                }
            }
            20 => {
                let id = self.window();
                if self.s.w.d.on_desktop(id) {
                    self.s.w.picture(id);
                }
            }
            _ => {
                let ms = [1, 7, 40, 150, 320, 3100][self.dice.roll(6) as usize];
                self.s.wait(ms);
            }
        }
        self.s.turn();
        // One that hangs loses its place.
        self.locked &= self.owner();
        if moves {
            self.places = self.now();
        }
        self.compare();
        self.look();
        let d = &self.s.w.d;
        self.ended += usize::from(moving && !d.sliding() && !d.pulling() && what > 10);
    }
    fn look(&self) {
        let d = &self.s.w.d;
        let (view, last) = (d.view(d.scene.unwrap()), d.scene.unwrap());
        if !d.sliding() && !d.pulling() {
            assert_eq!(view, last);
        }
        assert!(
            self.enabled || view == last,
            "not while another is in front"
        );
        assert!(!self.locked || !d.sliding() && !d.pulling() && d.edge() == 0);
        let edge = d.edge();
        assert!(edge <= MOST);
        for l in view.layers.iter() {
            let (g, id) = (l.image.geometry, l.image.surface);
            let r = g.outer();
            assert!(r.y + r.h <= 1080);
            if g.role == desktop::SHEET {
                assert_eq!((r.y, r.h), (0, edge), "it fills the room");
            } else if g.role == 0 && g.mode != FULLSCREEN && d.top() != 0 {
                assert!(
                    r.y >= edge && r.y + r.h <= 1080 - BAR && r.h >= 132,
                    "{id} {r:?}"
                );
            }
            // Only the view moves. The rest of the layer is the last state.
            if let Some(l) = last.layers.iter().find(|l| l.image.surface == id) {
                let to = l.image.geometry;
                assert_eq!((to.content.x, to.content.w), (g.content.x, g.content.w));
            }
        }
        // Each app knows its last size at the end of each turn.
        for (id, g, _) in self.s.w.others() {
            if d.on_desktop(id) {
                assert_eq!(self.s.w.copies[&id], g, "{id}");
            }
        }
    }
    fn end(&mut self) {
        self.s.button(false);
        self.s.seat(true);
        if self.locked {
            self.s.lock(false);
        }
        if self.owner() {
            // It may close itself once it has shown a picture, or the press is undone.
            self.s.draws = true;
            self.s.key(ESCAPE, 0);
            self.s.turn();
            self.s.w.try_go(CLOSED, 0).unwrap();
            assert_eq!(self.s.w.at(), (CLOSED, 0));
        }
        self.s.wait(400);
        for &id in self.places.keys() {
            self.s.w.ask(id, ACTIVATE, 0);
        }
        self.compare();
        for (&id, saved) in &self.places {
            let g = self.s.w.geometry(id);
            if g.mode == NORMAL {
                let r = g.outer();
                let n = saved.normal;
                assert_eq!(
                    (r.x, r.y, r.w, r.h),
                    (n.x as u32, n.y as u32, n.w, n.h),
                    "{id}"
                );
            }
        }
    }
}
fn evenings(seeds: std::ops::Range<u32>, steps: usize) -> usize {
    let mut ended = 0;
    for seed in seeds {
        let walk = std::cell::RefCell::new(Evening::new(seed));
        let run = std::panic::AssertUnwindSafe(|| {
            for _ in 0..steps {
                walk.borrow_mut().step();
            }
            walk.borrow_mut().end();
        });
        if std::panic::catch_unwind(run).is_err() {
            let log = walk.try_borrow().map_or(vec![], |w| w.log.clone());
            let last = log[log.len().saturating_sub(24)..].concat();
            panic!("seed {seed} after {}:\n{last}", log.len());
        }
        ended += walk.borrow().ended;
    }
    ended
}
#[test]
fn every_window_is_where_the_person_left_it() {
    let ended = evenings(0..600, 80);
    assert!(ended > 200, "{ended}");
}
/// The same for a night: `cargo test -p windowd --lib -- --ignored a_night_at`.
#[test]
#[ignore = "takes minutes"]
fn a_night_at_the_edge() {
    evenings(1_000..20_000, 150);
}
