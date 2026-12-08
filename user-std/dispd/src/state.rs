//! `dispd`'s screens and keys, with no system calls (host-tested): what each event means,
//! as [`Action`]s for the program to carry out in order.
//!
//! - **Screens** 1–5 and 12 ([`SCREENS`]), each attached by at most one connection, with its
//!   ticket (16 random bytes the program makes, ruling H24), its mark and user (only from the
//!   marks connection: [`State::set_mark`], [`State::set_user`]) and its pending damage. One is
//!   in front (1 at start), attached or not.
//! - **Damage** ([`State::damage`]) is cut to the screen and kept until [`State::take`]: a
//!   screen's damage arriving before its `Shown` is merged, at most 64 rectangles, else their
//!   bounding box. `take` then copies the front screen's ([`Action::Copy`]) and answers every
//!   screen with damage `Shown`; a screen not in front gets `Shown` and nothing is copied
//!   (spec §6.3).
//! - **Keys** ([`State::input`]): `dispd` keeps the modifiers itself ([`Modifiers`]), acts on
//!   its own keys ([`own_key`]: neither their press nor their release reaches a screen) and
//!   forwards the rest to the screen in front, each with the modifiers held. It remembers which
//!   screen got each key still held, so a release or repeat goes only to the screen that got
//!   the press, and only while it is in front.
//! - **A switch** sends the old screen a release of every key still down there (plan 7c
//!   Review Focus 1: Shift held on 1, Ctrl+Alt+F2, Shift released on 2, and 1 never thinks
//!   Shift is down) and `Back`, then copies the new screen whole, sends it `Front` and redraws
//!   the row; a screen with no program is shown as the terminal background ([`Action::Clear`]).
//!   With `test_log_frames`, the new screen's answer to `Front` (its whole-screen damage,
//!   ruling H6) is compared once it is copied ([`Action::Check`]), before its `Shown`, when by
//!   Review Focus 2 nothing draws into it.

use std::collections::BTreeMap;

use sumi_proto::input::{self, InputEvent};
use sumi_proto::screen::{
    self, LOG_SCREEN, MARK_ADMIN, MARK_LOGIN, MAX_INPUTS, MAX_RECTS, Rect, ScreenInput, Ticket,
};
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, OK, Status};

use crate::keys::{Modifiers, Own, own_key};

/// The screens there are, in the order the status row shows them.
pub const SCREENS: [u8; 6] = [1, 2, 3, 4, 5, LOG_SCREEN];

/// The most keys `dispd` remembers as held (a keyboard holds a few at once; a driver gone
/// wrong must not grow the map).
const HELD_MAX: usize = 128;

/// The slot of screen `n` in [`SCREENS`].
fn slot(n: u8) -> Option<usize> {
    SCREENS.iter().position(|&s| s == n)
}

/// A screen's mark on the status row (spec §16.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    /// `■ login`: `logind` holds the screen's input.
    Login,
    /// `■ admin`: `privd` does.
    Admin,
}

impl Mark {
    /// The word `dispd`'s test log uses.
    pub fn word(self) -> &'static str {
        match self {
            Mark::None => "none",
            Mark::Login => "login",
            Mark::Admin => "admin",
        }
    }
}

/// An event `dispd` sends a screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(Vec<ScreenInput>),
    Shown,
    Front,
    Back,
}

/// What `dispd` does, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Send `event` on the screen connection `conn`.
    Send { conn: u64, event: Event },
    /// Copy these rectangles (inside the screen) of `screen`'s pixel object to the
    /// framebuffer, at the same place.
    Copy { screen: u8, rects: Vec<Rect> },
    /// Fill the screen area with the terminal background: the screen in front has no program.
    Clear,
    /// Compare the framebuffer's screen area with `screen`'s object and log whether they
    /// match (`test_log_frames`).
    Check { screen: u8 },
    /// Draw the status row again.
    Row,
    /// Log this line.
    Log(String),
    /// Crash on purpose (`test_crash_key`).
    Crash,
}

/// What a [`State`] is set up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// The screen area above the status row, in pixels.
    pub width: u32,
    pub height: u32,
    /// `test_log_frames = yes`.
    pub log_frames: bool,
    /// `test_crash_key = f11`.
    pub crash_key: bool,
}

/// One screen.
#[derive(Clone, Debug, Default)]
struct Screen {
    /// The connection attached as this screen.
    conn: Option<u64>,
    ticket: Ticket,
    mark: Mark,
    user: String,
    /// Damage not yet copied (at most [`MAX_RECTS`] rectangles, inside the screen).
    pending: Vec<Rect>,
    /// Whether it sent damage since its last `Shown` (even damage wholly outside the screen
    /// is answered).
    waiting: bool,
    /// Whether its next whole-screen damage is compared ([`Action::Check`]).
    check: bool,
    /// Whether the damage waiting holds that whole-screen damage.
    check_due: bool,
}

/// `dispd`'s screens and keys (see the module docs).
pub struct State {
    config: Config,
    screens: [Screen; 6],
    front: u8,
    mods: Modifiers,
    /// Keys held: the screen that got the press, or `None` if no screen did (one of
    /// `dispd`'s own keys, or a key whose screen was switched away from and got its release).
    held: BTreeMap<u16, Option<u8>>,
    /// The log screen's count of unseen warnings (spec §7.4).
    unseen: u32,
    out: Vec<Action>,
}

impl State {
    /// Screens 1–5 and 12, none attached; 1 in front.
    pub fn new(config: Config) -> State {
        State {
            config,
            screens: Default::default(),
            front: 1,
            mods: Modifiers::default(),
            held: BTreeMap::new(),
            unseen: 0,
            out: Vec::new(),
        }
    }

    /// The whole screen area.
    pub fn whole(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.config.width,
            h: self.config.height,
        }
    }

    /// The screen in front.
    pub fn front(&self) -> u8 {
        self.front
    }

    /// The screen the connection `conn` is attached as.
    pub fn screen_of(&self, conn: u64) -> Option<u8> {
        let i = self.screens.iter().position(|s| s.conn == Some(conn))?;
        Some(SCREENS[i])
    }

    fn screen(&self, n: u8) -> Option<&Screen> {
        self.screens.get(slot(n)?)
    }

    /// The attached screen whose ticket is `ticket`.
    fn by_ticket(&mut self, ticket: &Ticket) -> Option<(u8, &mut Screen)> {
        let i = self
            .screens
            .iter()
            .position(|s| s.conn.is_some() && s.ticket == *ticket)?;
        Some((SCREENS[i], &mut self.screens[i]))
    }

    /// Screen `n`'s mark.
    pub fn mark(&self, n: u8) -> Mark {
        self.screen(n).map_or(Mark::None, |s| s.mark)
    }

    /// Screen `n`'s user (empty: none).
    pub fn user(&self, n: u8) -> &str {
        self.screen(n).map_or("", |s| s.user.as_str())
    }

    /// The log screen's count of unseen warnings and errors.
    pub fn unseen_count(&self) -> u32 {
        self.unseen
    }

    /// Attaches `conn` as screen `n` with `ticket`: `BUSY` if another connection is that
    /// screen or `conn` is a screen already. A screen attached while in front gets `Front`
    /// (once the program has the reply: the caller writes the reply before carrying out
    /// [`State::take`]'s actions).
    pub fn attach(&mut self, conn: u64, n: u8, ticket: Ticket) -> Status {
        let Some(i) = slot(n) else {
            return NOT_FOUND;
        };
        if self.screens[i].conn.is_some() || self.screen_of(conn).is_some() {
            return BUSY;
        }
        let in_front = n == self.front;
        self.screens[i] = Screen {
            conn: Some(conn),
            ticket,
            check: in_front && self.config.log_frames,
            ..Screen::default()
        };
        if in_front {
            self.out.push(Action::Send {
                conn,
                event: Event::Front,
            });
        }
        OK
    }

    /// The connection `conn` is gone: the screen it was is free (its mark, user and ticket
    /// with it, and the keys it held are no one's). Returns that screen.
    pub fn detach(&mut self, conn: u64) -> Option<u8> {
        let n = self.screen_of(conn)?;
        self.screens[slot(n)?] = Screen::default();
        for owner in self.held.values_mut() {
            if *owner == Some(n) {
                *owner = None;
            }
        }
        if n == self.front {
            self.out.push(Action::Clear);
            self.out.push(Action::Row);
        }
        Some(n)
    }

    /// Damage from `conn`: kept, cut to the screen, until [`State::take`]. From a connection
    /// that is no screen: nothing.
    pub fn damage(&mut self, conn: u64, rects: &[Rect]) {
        let Some(n) = self.screen_of(conn) else {
            return;
        };
        let whole = self.whole();
        let (w, h) = (whole.w, whole.h);
        let Some(screen) = slot(n).map(|i| &mut self.screens[i]) else {
            return;
        };
        screen.waiting = true;
        for &r in rects {
            let Some(r) = sumi_blit::Rect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            }
            .clip(w, h) else {
                continue;
            };
            let r = Rect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            };
            if r == whole && screen.check {
                screen.check = false;
                screen.check_due = true;
            }
            screen.pending.push(r);
            if screen.pending.len() > MAX_RECTS {
                let b = bounding_box(&screen.pending);
                screen.pending.clear();
                screen.pending.push(b);
            }
        }
    }

    /// An input event from the keyboard or the mouse.
    pub fn input(&mut self, e: &InputEvent) {
        if e.kind != input::KEY {
            self.forward(e, self.front);
            return;
        }
        self.mods.update(e.code, e.value);
        match e.value {
            1 => {
                if let Some(own) = own_key(e.code, self.mods.bits(), self.config.crash_key) {
                    self.hold(e.code, None);
                    match own {
                        Own::Switch(n) => self.switch(n, e.time_ns),
                        // The desktop's key (phase 8) and the take-back (plan 7c Task 7).
                        Own::Nothing | Own::TakeBack => {}
                        Own::Crash => self.out.push(Action::Crash),
                    }
                    return;
                }
                let front = self.front;
                if self.hold(e.code, Some(front)) {
                    self.forward(e, front);
                }
            }
            value => {
                let owner = if value == 0 {
                    self.held.remove(&e.code)
                } else {
                    self.held.get(&e.code).copied()
                };
                // Only the screen that got the press, and only while it is in front.
                if let Some(Some(n)) = owner
                    && n == self.front
                {
                    self.forward(e, n);
                }
            }
        }
    }

    /// Notes `code` as pressed for `owner`; false if too many keys are held to note another.
    fn hold(&mut self, code: u16, owner: Option<u8>) -> bool {
        if self.held.len() >= HELD_MAX && !self.held.contains_key(&code) {
            return false;
        }
        self.held.insert(code, owner);
        true
    }

    /// Sends `e` to screen `n`, if a program is attached as it.
    fn forward(&mut self, e: &InputEvent, n: u8) {
        let Some(conn) = self.screen(n).and_then(|s| s.conn) else {
            return;
        };
        let event = ScreenInput {
            time_ns: e.time_ns,
            kind: e.kind,
            code: e.code,
            value: e.value,
            mods: self.mods.bits(),
        };
        self.out.push(Action::Send {
            conn,
            event: Event::Input(vec![event]),
        });
    }

    /// Shows screen `n` (see the module docs).
    fn switch(&mut self, n: u8, time_ns: u64) {
        if n == self.front || slot(n).is_none() {
            return;
        }
        let old = self.front;
        if let Some(conn) = self.screen(old).and_then(|s| s.conn) {
            let mut released = Vec::new();
            for (&code, owner) in &mut self.held {
                if *owner == Some(old) {
                    *owner = None;
                    released.push(ScreenInput {
                        time_ns,
                        kind: input::KEY,
                        code,
                        value: 0,
                        mods: 0,
                    });
                }
            }
            for event in released {
                self.out.push(Action::Send {
                    conn,
                    event: Event::Input(vec![event]),
                });
            }
            self.out.push(Action::Send {
                conn,
                event: Event::Back,
            });
        }
        self.front = n;
        let whole = self.whole();
        let log_frames = self.config.log_frames;
        match slot(n).map(|i| &mut self.screens[i]) {
            Some(screen) if screen.conn.is_some() => {
                screen.check = log_frames;
                screen.check_due = false;
                let conn = screen.conn.unwrap_or_default();
                self.out.push(Action::Copy {
                    screen: n,
                    rects: vec![whole],
                });
                self.out.push(Action::Send {
                    conn,
                    event: Event::Front,
                });
            }
            _ => self.out.push(Action::Clear),
        }
        self.out.push(Action::Row);
    }

    /// Sets the mark of the screen with `ticket` (`MARK_NONE`, `MARK_LOGIN` or `MARK_ADMIN`):
    /// `NOT_FOUND` if no attached screen has it.
    pub fn set_mark(&mut self, ticket: &Ticket, mark: u8) -> Status {
        let mark = match mark {
            MARK_LOGIN => Mark::Login,
            MARK_ADMIN => Mark::Admin,
            screen::MARK_NONE => Mark::None,
            _ => return BAD_MESSAGE,
        };
        let log_frames = self.config.log_frames;
        let Some((n, screen)) = self.by_ticket(ticket) else {
            return NOT_FOUND;
        };
        screen.mark = mark;
        if log_frames {
            self.out
                .push(Action::Log(format!("screen {n} mark {}", mark.word())));
        }
        if n == self.front {
            self.out.push(Action::Row);
        }
        OK
    }

    /// Sets the user of the screen with `ticket`: `NOT_FOUND` if no attached screen has it.
    pub fn set_user(&mut self, ticket: &Ticket, name: &str) -> Status {
        let Some((n, screen)) = self.by_ticket(ticket) else {
            return NOT_FOUND;
        };
        screen.user = name.to_string();
        if n == self.front {
            self.out.push(Action::Row);
        }
        OK
    }

    /// `Unseen { count }` from `conn`: heard only from the log screen.
    pub fn unseen(&mut self, conn: u64, count: u32) {
        if self.screen_of(conn) != Some(LOG_SCREEN) || count == self.unseen {
            return;
        }
        self.unseen = count;
        if self.config.log_frames {
            self.out.push(Action::Log(if count > 0 {
                format!("unseen {count}")
            } else {
                "log seen".to_string()
            }));
        }
        self.out.push(Action::Row);
    }

    /// What to do now: everything the events since the last call asked for, then the pending
    /// damage (copied for the screen in front, `Shown` for every screen that sent some).
    /// Consecutive inputs for one screen go in one `Input` of at most 64 events.
    pub fn take(&mut self) -> Vec<Action> {
        let mut out: Vec<Action> = Vec::with_capacity(self.out.len());
        for action in self.out.drain(..) {
            if let Action::Send {
                conn,
                event: Event::Input(events),
            } = &action
                && let Some(Action::Send {
                    conn: last,
                    event: Event::Input(batch),
                }) = out.last_mut()
                && last == conn
                && batch.len() + events.len() <= MAX_INPUTS
            {
                batch.extend_from_slice(events);
                continue;
            }
            out.push(action);
        }
        for (i, screen) in self.screens.iter_mut().enumerate() {
            if !screen.waiting {
                continue;
            }
            let n = SCREENS[i];
            let rects = core::mem::take(&mut screen.pending);
            let due = core::mem::take(&mut screen.check_due);
            screen.waiting = false;
            let Some(conn) = screen.conn else { continue };
            if n == self.front {
                if !rects.is_empty() {
                    out.push(Action::Copy { screen: n, rects });
                }
                if due {
                    out.push(Action::Check { screen: n });
                }
            }
            out.push(Action::Send {
                conn,
                event: Event::Shown,
            });
        }
        out
    }
}

/// The smallest rectangle holding all of `rects` (none empty).
fn bounding_box(rects: &[Rect]) -> Rect {
    let x0 = rects.iter().map(|r| r.x).min().unwrap_or(0);
    let y0 = rects.iter().map(|r| r.y).min().unwrap_or(0);
    let x1 = rects.iter().map(|r| r.x + r.w).max().unwrap_or(0);
    let y1 = rects.iter().map(|r| r.y + r.h).max().unwrap_or(0);
    Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::usage;
    use sumi_proto::screen::{MARK_NONE, mods};

    const W: u32 = 1920;
    const H: u32 = 1170;

    fn state(log_frames: bool) -> State {
        State::new(Config {
            width: W,
            height: H,
            log_frames,
            crash_key: true,
        })
    }

    fn ticket(n: u8) -> Ticket {
        [n; 16]
    }

    /// Screens 1–5 and 12 attached as connections 101–105 and 112; the actions taken.
    fn attached(log_frames: bool) -> State {
        let mut s = state(log_frames);
        for n in SCREENS {
            assert_eq!(s.attach(100 + u64::from(n), n, ticket(n)), OK);
        }
        s.take();
        s
    }

    fn key(code: u16, value: i32) -> InputEvent {
        InputEvent {
            time_ns: 7,
            kind: input::KEY,
            code,
            value,
        }
    }

    /// Presses `codes` in order, then releases them in reverse.
    fn chord(s: &mut State, codes: &[u16]) {
        for &c in codes {
            s.input(&key(c, 1));
        }
        for &c in codes.iter().rev() {
            s.input(&key(c, 0));
        }
    }

    /// The key events (code, value) sent to `conn` in `actions`.
    fn keys_to(actions: &[Action], conn: u64) -> Vec<(u16, i32)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Send {
                    conn: c,
                    event: Event::Input(events),
                } if *c == conn => Some(events),
                _ => None,
            })
            .flatten()
            .filter(|e| e.kind == input::KEY)
            .map(|e| (e.code, e.value))
            .collect()
    }

    fn sent(actions: &[Action], conn: u64, event: &Event) -> bool {
        actions
            .iter()
            .any(|a| matches!(a, Action::Send { conn: c, event: e } if *c == conn && e == event))
    }

    #[test]
    fn attach_once_per_screen() {
        let mut s = state(false);
        assert_eq!(s.front(), 1);
        assert_eq!(s.attach(1, 2, ticket(2)), OK);
        assert_eq!(s.attach(2, 2, ticket(9)), BUSY, "screen 2 is taken");
        assert_eq!(s.attach(1, 3, ticket(3)), BUSY, "connection 1 is a screen");
        assert_eq!(s.screen_of(1), Some(2));
        assert_eq!(s.screen_of(2), None);
        // Not in front: no `Front`.
        assert!(!sent(&s.take(), 1, &Event::Front));
        // In front: `Front`, once the reply is out.
        assert_eq!(s.attach(3, 1, ticket(1)), OK);
        assert!(sent(&s.take(), 3, &Event::Front));
        assert_eq!(s.detach(1), Some(2));
        assert_eq!(s.detach(1), None);
        assert_eq!(s.attach(2, 2, ticket(9)), OK, "free again");
    }

    /// Review Focus 1: Shift held on 1, Ctrl+Alt+F2, Shift released on 2: screen 1 gets a
    /// release of every key still down there (Shift, Ctrl, Alt) with `Back`, and screen 2 never
    /// gets a press or release of a key pressed on 1; it gets the modifiers held in `mods`.
    #[test]
    fn switch_releases_held_keys() {
        let mut s = attached(false);
        s.input(&key(usage::LEFT_SHIFT, 1));
        s.input(&key(0x04, 1)); // `A`, held too
        s.input(&key(usage::LEFT_CTRL, 1));
        s.input(&key(usage::LEFT_ALT, 1));
        let before = s.take();
        assert_eq!(
            keys_to(&before, 101),
            [
                (usage::LEFT_SHIFT, 1),
                (0x04, 1),
                (usage::LEFT_CTRL, 1),
                (usage::LEFT_ALT, 1)
            ]
        );
        s.input(&key(0x3B, 1)); // F2
        let switch = s.take();
        assert_eq!(s.front(), 2);
        let mut released = keys_to(&switch, 101);
        released.sort_unstable();
        assert_eq!(
            released,
            [
                (0x04, 0),
                (usage::LEFT_CTRL, 0),
                (usage::LEFT_SHIFT, 0),
                (usage::LEFT_ALT, 0)
            ]
        );
        // The releases come before `Back`, and `Front` goes to 2.
        let back = switch.iter().position(|a| {
            matches!(
                a,
                Action::Send {
                    conn: 101,
                    event: Event::Back
                }
            )
        });
        let input = switch.iter().position(|a| {
            matches!(
                a,
                Action::Send {
                    conn: 101,
                    event: Event::Input(_)
                }
            )
        });
        assert!(input < back && back.is_some(), "{switch:?}");
        assert!(sent(&switch, 102, &Event::Front));
        assert!(switch.contains(&Action::Copy {
            screen: 2,
            rects: vec![s.whole()]
        }));
        assert!(switch.contains(&Action::Row));
        assert!(keys_to(&switch, 102).is_empty(), "F2 is dispd's");
        // Everything is let go on 2, and a key typed there: 2 sees only that key, with the
        // Shift it still holds in `mods`.
        s.input(&key(0x3B, 0));
        s.input(&key(0x05, 1));
        s.input(&key(0x05, 0));
        s.input(&key(usage::LEFT_ALT, 0));
        s.input(&key(usage::LEFT_CTRL, 0));
        s.input(&key(0x04, 2)); // a repeat of `A`, held since screen 1
        s.input(&key(0x04, 0));
        s.input(&key(usage::LEFT_SHIFT, 0));
        let after = s.take();
        assert_eq!(keys_to(&after, 102), [(0x05, 1), (0x05, 0)]);
        assert!(
            keys_to(&after, 101).is_empty(),
            "1 got its releases already"
        );
        let shifted = after.iter().find_map(|a| match a {
            Action::Send {
                conn: 102,
                event: Event::Input(e),
            } => Some(e[0].mods),
            _ => None,
        });
        assert_eq!(shifted, Some(mods::SHIFT | mods::CTRL | mods::ALT));
        // Back on 1: Shift is not down there.
        chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x3A]);
        s.take();
        assert_eq!(s.front(), 1);
        s.input(&key(0x06, 1));
        let typed = s.take();
        let m = typed.iter().find_map(|a| match a {
            Action::Send {
                conn: 101,
                event: Event::Input(e),
            } => Some(e[0].mods),
            _ => None,
        });
        assert_eq!(m, Some(0));
    }

    /// Ctrl+Alt+F1–F5, F12, Super+F1–F5, Ctrl+Alt+F6 and Ctrl+Alt+Backspace reach no screen
    /// (neither press nor release, nor repeat); F6 with its chord changes nothing; plain F6 is
    /// a program's.
    #[test]
    fn own_keys_never_forwarded() {
        let mut s = attached(false);
        let fkeys = [0x3A, 0x3B, 0x3C, 0x3D, 0x3E, usage::F12];
        let mut combos: Vec<Vec<u16>> = Vec::new();
        for f in fkeys {
            combos.push(vec![usage::LEFT_CTRL, usage::LEFT_ALT, f]);
            combos.push(vec![usage::RIGHT_SUPER, f]);
        }
        combos.push(vec![usage::LEFT_CTRL, usage::RIGHT_ALT, usage::F6]);
        combos.push(vec![usage::LEFT_SUPER, usage::F6]);
        combos.push(vec![usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE]);
        for combo in combos {
            let own = *combo.last().unwrap();
            let before = s.front();
            for &c in &combo {
                s.input(&key(c, 1));
            }
            s.input(&key(own, 2));
            for &c in combo.iter().rev() {
                s.input(&key(c, 0));
            }
            let actions = s.take();
            for n in SCREENS {
                let got = keys_to(&actions, 100 + u64::from(n));
                assert!(
                    got.iter().all(|&(code, _)| code != own),
                    "{combo:x?} reached screen {n}: {got:x?}"
                );
            }
            if own == usage::F6 || own == usage::BACKSPACE {
                assert_eq!(s.front(), before, "{combo:x?} changes nothing");
                assert!(!actions.iter().any(|a| matches!(a, Action::Copy { .. })));
            }
        }
        // Plain F6 goes to the screen in front.
        let front = 100 + u64::from(s.front());
        chord(&mut s, &[usage::F6]);
        assert_eq!(keys_to(&s.take(), front), [(usage::F6, 1), (usage::F6, 0)]);
        // The crash key: only with the setting.
        chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F11]);
        assert!(s.take().contains(&Action::Crash));
        let mut plain = State::new(Config {
            crash_key: false,
            ..s.config
        });
        plain.attach(101, 1, ticket(1));
        plain.take();
        chord(&mut plain, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F11]);
        let actions = plain.take();
        assert!(!actions.contains(&Action::Crash));
        assert!(keys_to(&actions, 101).contains(&(usage::F11, 1)));
    }

    #[test]
    fn mouse_goes_to_the_front_screen() {
        let mut s = attached(false);
        let motion = InputEvent {
            time_ns: 1,
            kind: input::REL,
            code: 0,
            value: -3,
        };
        s.input(&motion);
        let actions = s.take();
        assert!(sent(
            &actions,
            101,
            &Event::Input(vec![ScreenInput {
                time_ns: 1,
                kind: input::REL,
                code: 0,
                value: -3,
                mods: 0
            }])
        ));
        // 100 events: two messages, 64 and 36, in order.
        for i in 0..100 {
            s.input(&InputEvent { value: i, ..motion });
        }
        let actions = s.take();
        let batches: Vec<&Vec<ScreenInput>> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Send {
                    event: Event::Input(e),
                    ..
                } => Some(e),
                _ => None,
            })
            .collect();
        assert_eq!(batches.len(), 2);
        assert_eq!((batches[0].len(), batches[1].len()), (MAX_INPUTS, 36));
        assert_eq!(batches[1][35].value, 99);
    }

    /// Damage arriving before `Shown` is merged: two damages, one copy and one `Shown`;
    /// 65 rectangles become their bounding box; a screen not in front gets `Shown` and no copy;
    /// damage past the screen's edge is cut.
    #[test]
    fn damage_merged_while_waiting() {
        let mut s = attached(false);
        let r = |x, y, w, h| Rect { x, y, w, h };
        s.damage(101, &[r(0, 0, 10, 10)]);
        s.damage(101, &[r(20, 20, 5, 5), r(1900, 1160, 100, 100)]);
        s.damage(103, &[r(0, 0, 1, 1)]);
        s.damage(999, &[r(0, 0, 1, 1)]);
        let actions = s.take();
        let copies: Vec<&Action> = actions
            .iter()
            .filter(|a| matches!(a, Action::Copy { .. }))
            .collect();
        assert_eq!(
            copies,
            [&Action::Copy {
                screen: 1,
                rects: vec![r(0, 0, 10, 10), r(20, 20, 5, 5), r(1900, 1160, 20, 10)]
            }]
        );
        let shown = |c| {
            actions
                .iter()
                .filter(|a| matches!(a, Action::Send { conn, event: Event::Shown } if *conn == c))
                .count()
        };
        assert_eq!((shown(101), shown(103), shown(102)), (1, 1, 0));
        // The copy comes before its `Shown`.
        let copy = actions
            .iter()
            .position(|a| matches!(a, Action::Copy { .. }));
        let shown_at = actions.iter().position(|a| {
            matches!(
                a,
                Action::Send {
                    conn: 101,
                    event: Event::Shown
                }
            )
        });
        assert!(copy < shown_at);
        // Nothing pending: nothing to do.
        assert_eq!(s.take(), vec![]);
        // 65 rectangles: their bounding box.
        for i in 0..65 {
            s.damage(101, &[r(i * 10, i, 2, 2)]);
        }
        let actions = s.take();
        assert!(actions.contains(&Action::Copy {
            screen: 1,
            rects: vec![r(0, 0, 642, 66)]
        }));
        // Wholly outside the screen, or empty: nothing to copy, but still `Shown`.
        s.damage(101, &[r(W, 0, 5, 5), r(0, 0, 0, 9)]);
        let actions = s.take();
        assert!(!actions.iter().any(|a| matches!(a, Action::Copy { .. })));
        assert!(sent(&actions, 101, &Event::Shown));
    }

    /// With `test_log_frames`, the front screen's first whole-screen damage after `Front` is
    /// checked, after its copy and before its `Shown`; later damage is not.
    #[test]
    fn whole_damage_after_front_is_checked() {
        let mut s = attached(true);
        chord(&mut s, &[usage::LEFT_SUPER, 0x3C]);
        s.take();
        assert_eq!(s.front(), 3);
        s.damage(
            103,
            &[Rect {
                x: 0,
                y: 0,
                w: 5,
                h: 5,
            }],
        );
        assert!(
            !s.take().contains(&Action::Check { screen: 3 }),
            "not whole"
        );
        s.damage(103, &[s.whole()]);
        let actions = s.take();
        let copy = actions
            .iter()
            .position(|a| matches!(a, Action::Copy { screen: 3, .. }));
        let check = actions
            .iter()
            .position(|a| *a == Action::Check { screen: 3 });
        let shown = actions.iter().position(|a| {
            matches!(
                a,
                Action::Send {
                    conn: 103,
                    event: Event::Shown
                }
            )
        });
        assert!(
            copy < check && check < shown && copy.is_some(),
            "{actions:?}"
        );
        s.damage(103, &[s.whole()]);
        assert!(!s.take().contains(&Action::Check { screen: 3 }), "once");
        // Without the setting: never.
        let mut quiet = attached(false);
        chord(&mut quiet, &[usage::LEFT_SUPER, 0x3C]);
        quiet.take();
        quiet.damage(103, &[quiet.whole()]);
        assert!(
            !quiet
                .take()
                .iter()
                .any(|a| matches!(a, Action::Check { .. }))
        );
        // A screen with no program in front is cleared.
        let mut empty = state(true);
        chord(&mut empty, &[usage::LEFT_SUPER, 0x3B]);
        assert!(empty.take().contains(&Action::Clear));
    }

    /// Only the marks connection's tickets set marks and users; an unknown ticket is
    /// `NOT_FOUND`; a screen's ticket dies with its connection.
    #[test]
    fn marks_by_ticket() {
        let mut s = attached(true);
        assert_eq!(s.set_mark(&ticket(2), MARK_LOGIN), OK);
        assert_eq!(s.mark(2), Mark::Login);
        let actions = s.take();
        assert!(actions.contains(&Action::Log("screen 2 mark login".into())));
        assert!(!actions.contains(&Action::Row), "2 is not in front");
        assert_eq!(s.set_mark(&ticket(1), MARK_LOGIN), OK);
        assert!(s.take().contains(&Action::Row), "1 is");
        assert_eq!(s.set_mark(&ticket(2), MARK_ADMIN), OK);
        assert_eq!(s.set_mark(&ticket(2), MARK_NONE), OK);
        assert!(s.take().contains(&Action::Log("screen 2 mark none".into())));
        assert_eq!(s.set_mark(&ticket(7), MARK_LOGIN), NOT_FOUND);
        assert_eq!(s.set_user(&ticket(2), "jeff"), OK);
        assert_eq!(s.user(2), "jeff");
        assert_eq!(s.set_user(&ticket(7), "jeff"), NOT_FOUND);
        s.detach(102);
        assert_eq!(s.set_mark(&ticket(2), MARK_LOGIN), NOT_FOUND);
        assert_eq!((s.mark(2), s.user(2)), (Mark::None, ""));
    }

    /// `Unseen` counts only from the log screen; the test log says `unseen N` for N > 0 and
    /// `log seen` when it returns to 0 (ruling H9).
    #[test]
    fn unseen_from_the_log_screen_only() {
        let mut s = attached(true);
        s.unseen(101, 5);
        assert_eq!(s.unseen_count(), 0);
        s.unseen(112, 3);
        assert_eq!(s.unseen_count(), 3);
        let actions = s.take();
        assert!(actions.contains(&Action::Log("unseen 3".into())));
        assert!(actions.contains(&Action::Row));
        s.unseen(112, 3);
        assert_eq!(s.take(), vec![], "no change, nothing to do");
        s.unseen(112, 0);
        assert!(s.take().contains(&Action::Log("log seen".into())));
    }
}
