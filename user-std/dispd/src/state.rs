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
//! - **A borrow** (spec §9; plan 7c Task 7): a console's program borrows the whole screen
//!   ([`State::plan_borrow`], [`State::start_borrow`]). Its picture is scaled by
//!   `borrow_scale` against the whole framebuffer and centred, with bars in `ANSI[0]`
//!   ([`Action::Bars`]); the status row is hidden while it is in front ([`State::row_hidden`]).
//!   Keys and mouse for that screen go to the borrower's input channel, never to the console
//!   (D7); the console's own damage is answered `Shown` and never copied, so its buffer is
//!   kept as it was. [`State::present`] copies a presented buffer's rectangles
//!   ([`Action::Present`]) and answers `Presented`, only while in front: switching away sends
//!   `Lost` and stops the copies, switching back shows the latest buffer, sends `Regained` and
//!   the `Presented` a present made meanwhile is owed. **Ending is one path**
//!   ([`State::borrow_closed`], Ctrl+Alt+Backspace, the console's `TakeBack`, the console going
//!   away): the borrow is dropped ([`Action::EndBorrow`]) and, in front, the console's buffer
//!   is copied whole, the row drawn and the console sent `Front`, whose whole-screen answer is
//!   checked (invariant D11). Ctrl+Alt+Backspace also sends the console `TakeBack`.

use std::collections::BTreeMap;

use sumi_proto::input::{self, InputEvent};
use sumi_proto::screen::{
    self, ASPECT_4_3, Borrow, LOG_SCREEN, MARK_ADMIN, MARK_LOGIN, MAX_INPUTS, MAX_RECTS, Rect,
    ScreenInput, Ticket,
};
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, OK, Status, UNSUPPORTED};

use crate::keys::{Modifiers, Own, own_key};

/// The screens there are, in the order the status row shows them.
pub const SCREENS: [u8; 6] = [1, 2, 3, 4, 5, LOG_SCREEN];

/// The most keys `dispd` remembers as held (a keyboard holds a few at once; a driver gone
/// wrong must not grow the map).
pub const HELD_MAX: usize = 128;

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

/// An event `dispd` sends: on a screen connection (`Input`, `Shown`, `Front`, `Back`,
/// `TakeBack`), a borrow's input channel (`Input`) or its control channel (`Presented`,
/// `Lost`, `Regained`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(Vec<ScreenInput>),
    Shown,
    Front,
    Back,
    TakeBack,
    Presented,
    Lost,
    Regained,
}

/// A borrow's channels, by the keys the program gave them (never a screen connection's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BorrowIds {
    pub control: u64,
    pub input: u64,
}

/// Where a borrowed picture is shown: `width` × `height` pixels, each `scale_x` × `scale_y`
/// on the framebuffer, the picture's top left at (`x`, `y`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub width: u32,
    pub height: u32,
    pub scale_x: u32,
    pub scale_y: u32,
    pub x: u32,
    pub y: u32,
}

/// Why a borrow ended (the test log's words).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The borrower closed a channel: it ended, crashed or was killed.
    ChannelsClosed,
    /// Ctrl+Alt+Backspace.
    TakenBack,
    /// Its console asked (the job that borrowed ended).
    ByTheConsole,
    /// Its console's connection is gone.
    ConsoleGone,
}

impl Ended {
    pub fn words(self) -> &'static str {
        match self {
            Ended::ChannelsClosed => "channels closed",
            Ended::TakenBack => "taken back",
            Ended::ByTheConsole => "ended by the console",
            Ended::ConsoleGone => "console gone",
        }
    }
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
    /// Draw the status row again (never while the screen in front is borrowed).
    Row,
    /// Fill the whole framebuffer, the row's strip too, with `ANSI[0]`: the bars around a
    /// borrowed picture.
    Bars,
    /// Copy these rectangles (inside the picture) of buffer `buffer` of the borrow whose
    /// control channel is `control`, scaled, to the framebuffer.
    Present {
        control: u64,
        buffer: u8,
        rects: Vec<Rect>,
    },
    /// The borrow whose control channel is `control` is over: close `dispd`'s ends of its
    /// channels and let go of its buffers.
    EndBorrow { control: u64 },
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
    /// The framebuffer's whole height (the screen area and the row): a borrow fills it.
    pub full_height: u32,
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
    /// The borrow of this screen, if any.
    borrow: Option<Borrowed>,
}

/// A borrow of a screen.
#[derive(Clone, Debug)]
struct Borrowed {
    ids: BorrowIds,
    geometry: Geometry,
    /// The buffer presented last (shown again on `Regained`).
    latest: Option<u8>,
    /// A `Present` came while lost: its `Presented` goes with `Regained`.
    owed: bool,
    /// The presents of this pass, in front, not copied yet (review I1).
    pending: Option<Pending>,
}

/// The presents a borrow made in one pass, as one copy: the latest buffer, the rectangles
/// merged (at most `MAX_RECTS`, else their bounding box; the whole picture once if they
/// cover as much), and a `Presented` owed for each.
#[derive(Clone, Debug)]
struct Pending {
    buffer: u8,
    rects: Vec<Rect>,
    answers: u32,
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

    /// Whether the screen in front is borrowed: the status row is hidden.
    pub fn row_hidden(&self) -> bool {
        self.screen(self.front).is_some_and(|s| s.borrow.is_some())
    }

    /// The screen whose borrow has the channel `id` (its control or input channel).
    fn borrowed_by(&self, id: u64) -> Option<u8> {
        let i = self.screens.iter().position(|s| {
            s.borrow
                .as_ref()
                .is_some_and(|b| b.ids.control == id || b.ids.input == id)
        })?;
        Some(SCREENS[i])
    }

    /// Where input for screen `n` goes: its borrower's input channel, else its program.
    fn destination(&self, n: u8) -> Option<u64> {
        let screen = self.screen(n)?;
        match &screen.borrow {
            Some(b) => Some(b.ids.input),
            None => screen.conn,
        }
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
        self.end_borrow(n, Ended::ConsoleGone);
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
                        // The desktop's key (phase 8).
                        Own::Nothing => {}
                        Own::TakeBack => self.take_back(),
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

    /// Sends `e` to screen `n`: to its borrower if it is borrowed, else to its program, if
    /// one is attached as it.
    fn forward(&mut self, e: &InputEvent, n: u8) {
        let Some(conn) = self.destination(n) else {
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

    /// Sends a release of every key still held for screen `n` to where its input goes now
    /// (its borrower or its program), and notes the keys as no one's.
    fn release_held(&mut self, n: u8, time_ns: u64) {
        let to = self.destination(n);
        let mut released = Vec::new();
        for (&code, owner) in &mut self.held {
            if *owner == Some(n) {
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
        let Some(conn) = to else { return };
        for event in released {
            self.out.push(Action::Send {
                conn,
                event: Event::Input(vec![event]),
            });
        }
    }

    /// Shows screen `n` (see the module docs).
    fn switch(&mut self, n: u8, time_ns: u64) {
        if n == self.front || slot(n).is_none() {
            return;
        }
        let old = self.front;
        // Presents not copied yet are not copied over the next screen: their `Presented` waits
        // for `Regained`, with the latest buffer shown then.
        if let Some(b) = slot(old).and_then(|i| self.screens[i].borrow.as_mut())
            && b.pending.take().is_some()
        {
            b.owed = true;
        }
        if let Some(screen) = self.screen(old) {
            let conn = screen.conn;
            let control = screen.borrow.as_ref().map(|b| b.ids.control);
            self.release_held(old, time_ns);
            if let Some(conn) = conn {
                self.out.push(Action::Send {
                    conn,
                    event: Event::Back,
                });
            }
            if let Some(control) = control {
                self.out.push(Action::Send {
                    conn: control,
                    event: Event::Lost,
                });
            }
        }
        self.front = n;
        let whole = self.whole();
        let log_frames = self.config.log_frames;
        let Some(screen) = slot(n).map(|i| &mut self.screens[i]) else {
            return;
        };
        if let Some(b) = screen.borrow.as_mut() {
            // The borrowed picture: bars, the buffer presented last, `Regained`, and the
            // `Presented` owed for a present made while lost. Its console is told it is in
            // front, and its answer is not copied (nor checked).
            screen.check = false;
            screen.check_due = false;
            let (control, latest, owed) = (b.ids.control, b.latest, b.owed);
            b.owed = false;
            let conn = screen.conn;
            self.out.push(Action::Bars);
            if let Some(buffer) = latest {
                self.out.push(Action::Present {
                    control,
                    buffer,
                    rects: vec![picture(&b.geometry)],
                });
            }
            self.out.push(Action::Send {
                conn: control,
                event: Event::Regained,
            });
            if owed {
                self.out.push(Action::Send {
                    conn: control,
                    event: Event::Presented,
                });
            }
            if let Some(conn) = conn {
                self.out.push(Action::Send {
                    conn,
                    event: Event::Front,
                });
            }
            return;
        }
        match screen.conn {
            Some(conn) => {
                screen.check = log_frames;
                screen.check_due = false;
                self.out.push(Action::Copy {
                    screen: n,
                    rects: vec![whole],
                });
                self.out.push(Action::Send {
                    conn,
                    event: Event::Front,
                });
            }
            None => self.out.push(Action::Clear),
        }
        self.out.push(Action::Row);
    }

    /// Whether screen connection `conn` may borrow the whole screen with `req`, and where
    /// its picture goes: `NOT_FOUND` if `conn` is no screen, `UNSUPPORTED` for the log screen
    /// or a picture that fits the framebuffer at no scale, `BUSY` if the screen is borrowed.
    /// A size of 0 × 0 is the framebuffer's own.
    pub fn plan_borrow(&self, conn: u64, req: &Borrow) -> Result<(u8, Geometry), Status> {
        let n = self.screen_of(conn).ok_or(NOT_FOUND)?;
        if n == LOG_SCREEN {
            return Err(UNSUPPORTED);
        }
        if self.screen(n).is_some_and(|s| s.borrow.is_some()) {
            return Err(BUSY);
        }
        let (fw, fh) = (self.config.width, self.config.full_height);
        let (width, height) = if req.width == 0 {
            (fw, fh)
        } else {
            (req.width, req.height)
        };
        let (scale_x, scale_y) =
            sumi_blit::borrow_scale(width, height, fw, fh, req.aspect == ASPECT_4_3);
        if scale_x == 0 || scale_y == 0 {
            return Err(UNSUPPORTED);
        }
        // `borrow_scale` keeps `width · scale_x ≤ fw` and `height · scale_y ≤ fh`.
        Ok((
            n,
            Geometry {
                width,
                height,
                scale_x,
                scale_y,
                x: (fw - width * scale_x) / 2,
                y: (fh - height * scale_y) / 2,
            },
        ))
    }

    /// Screen `n` is borrowed (as [`State::plan_borrow`] said it may be) through the channels
    /// `ids`. The keys held for it are released to its program; in front, the bars are drawn
    /// and the row hidden; behind, the borrower is sent `Lost` at once.
    pub fn start_borrow(&mut self, n: u8, ids: BorrowIds, geometry: Geometry) {
        let Some(i) = slot(n) else { return };
        if self.screens[i].conn.is_none() || self.screens[i].borrow.is_some() {
            return;
        }
        self.release_held(n, 0);
        let screen = &mut self.screens[i];
        screen.check = false;
        screen.check_due = false;
        screen.borrow = Some(Borrowed {
            ids,
            geometry,
            latest: None,
            owed: false,
            pending: None,
        });
        if self.config.log_frames {
            let g = geometry;
            self.out.push(Action::Log(format!(
                "borrow on {n}: {}x{} x {},{}",
                g.width, g.height, g.scale_x, g.scale_y
            )));
        }
        if n == self.front {
            self.out.push(Action::Bars);
        } else {
            self.out.push(Action::Send {
                conn: ids.control,
                event: Event::Lost,
            });
        }
    }

    /// `Present` on the control channel `control`: buffer `buffer`'s rectangles (none: the
    /// whole picture), cut to the picture. In front they are copied and `Presented` follows,
    /// at the end of the pass ([`State::take`]) and merged with the pass's other presents into
    /// one copy, so a borrower presenting at any rate costs at most one picture per pass and
    /// never delays the keys (review I1); while lost nothing is copied, and `Presented` waits
    /// for `Regained`.
    pub fn present(&mut self, control: u64, buffer: u8, rects: &[Rect]) {
        let Some(n) = self.borrowed_by(control) else {
            return;
        };
        let front = n == self.front;
        let Some(b) = slot(n).and_then(|i| self.screens[i].borrow.as_mut()) else {
            return;
        };
        if b.ids.control != control || buffer >= screen::BUFFERS {
            return;
        }
        b.latest = Some(buffer);
        if !front {
            b.owed = true;
            return;
        }
        let g = b.geometry;
        let whole = picture(&g);
        let p = b.pending.get_or_insert_with(|| Pending {
            buffer,
            rects: Vec::new(),
            answers: 0,
        });
        p.buffer = buffer;
        p.answers = p.answers.saturating_add(1);
        if p.rects == [whole] {
            return;
        }
        let new: Vec<Rect> = if rects.is_empty() {
            vec![whole]
        } else {
            rects
                .iter()
                .filter_map(|&r| clip(r, g.width, g.height))
                .collect()
        };
        for r in new {
            p.rects.push(r);
            if p.rects.len() > MAX_RECTS {
                let b = bounding_box(&p.rects);
                p.rects.clear();
                p.rects.push(b);
            }
        }
        let area: u64 = p
            .rects
            .iter()
            .map(|r| u64::from(r.w) * u64::from(r.h))
            .sum();
        if area >= u64::from(whole.w) * u64::from(whole.h) {
            p.rects = vec![whole];
        }
    }

    /// A channel of a borrow (`id`: its control or input channel) closed: the borrower ended,
    /// crashed or was killed. The borrow ends. False if no borrow has that channel.
    pub fn borrow_closed(&mut self, id: u64) -> bool {
        match self.borrowed_by(id) {
            Some(n) => self.end_borrow(n, Ended::ChannelsClosed),
            None => false,
        }
    }

    /// `TakeBack` from the screen connection `conn`: its borrow, if any, ends.
    pub fn screen_ends_borrow(&mut self, conn: u64) {
        if let Some(n) = self.screen_of(conn) {
            self.end_borrow(n, Ended::ByTheConsole);
        }
    }

    /// Ctrl+Alt+Backspace: the screen in front, if borrowed, is taken back, and its console
    /// told (it interrupts the job in front, spec §9.5).
    fn take_back(&mut self) {
        let n = self.front;
        let conn = self.screen(n).and_then(|s| s.conn);
        if self.end_borrow(n, Ended::TakenBack)
            && let Some(conn) = conn
        {
            self.out.push(Action::Send {
                conn,
                event: Event::TakeBack,
            });
        }
    }

    /// Ends screen `n`'s borrow, if it has one (see the module docs): whether it had.
    fn end_borrow(&mut self, n: u8, why: Ended) -> bool {
        let Some(i) = slot(n) else { return false };
        let Some(b) = self.screens[i].borrow.take() else {
            return false;
        };
        // Keys the borrower got the press of are no one's now.
        for owner in self.held.values_mut() {
            if *owner == Some(n) {
                *owner = None;
            }
        }
        if self.config.log_frames {
            self.out.push(Action::Log(format!(
                "borrow on {n} ended ({})",
                why.words()
            )));
        }
        self.out.push(Action::EndBorrow {
            control: b.ids.control,
        });
        let screen = &mut self.screens[i];
        if n == self.front
            && why != Ended::ConsoleGone
            && let Some(conn) = screen.conn
        {
            // The console's own buffer, never touched, shown whole at once; its answer to
            // `Front` is checked (ruling H6).
            screen.check = self.config.log_frames;
            screen.check_due = false;
            let whole = Rect {
                x: 0,
                y: 0,
                w: self.config.width,
                h: self.config.height,
            };
            self.out.push(Action::Copy {
                screen: n,
                rects: vec![whole],
            });
            self.out.push(Action::Row);
            self.out.push(Action::Send {
                conn,
                event: Event::Front,
            });
        }
        true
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
    /// With `test_log_frames` it logs `screen N user NAME` (`screen N no user` for none;
    /// ruling K21).
    pub fn set_user(&mut self, ticket: &Ticket, name: &str) -> Status {
        let log_frames = self.config.log_frames;
        let Some((n, screen)) = self.by_ticket(ticket) else {
            return NOT_FOUND;
        };
        screen.user = name.to_string();
        if log_frames {
            self.out.push(Action::Log(if name.is_empty() {
                format!("screen {n} no user")
            } else {
                format!("screen {n} user {name}")
            }));
        }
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
        let hidden = self.row_hidden();
        let mut out: Vec<Action> = Vec::with_capacity(self.out.len());
        for action in self.out.drain(..) {
            if hidden && action == Action::Row {
                continue;
            }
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
        // The pass's presents, after everything else in it: one copy per borrow in front.
        let front = self.front;
        for (i, screen) in self.screens.iter_mut().enumerate() {
            let Some(b) = screen.borrow.as_mut() else {
                continue;
            };
            let Some(p) = b.pending.take() else { continue };
            if SCREENS[i] != front {
                b.owed = true;
                continue;
            }
            let control = b.ids.control;
            if !p.rects.is_empty() {
                out.push(Action::Present {
                    control,
                    buffer: p.buffer,
                    rects: p.rects,
                });
            }
            for _ in 0..p.answers {
                out.push(Action::Send {
                    conn: control,
                    event: Event::Presented,
                });
            }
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
            // A borrowed screen's own damage is answered, never copied: its buffer waits.
            if n == self.front && screen.borrow.is_none() {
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

/// The whole of a borrowed picture.
fn picture(g: &Geometry) -> Rect {
    Rect {
        x: 0,
        y: 0,
        w: g.width,
        h: g.height,
    }
}

/// The part of `r` inside a `w` × `h` picture, if any.
fn clip(r: Rect, w: u32, h: u32) -> Option<Rect> {
    let c = sumi_blit::Rect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    }
    .clip(w, h)?;
    Some(Rect {
        x: c.x,
        y: c.y,
        w: c.w,
        h: c.h,
    })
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
    use sumi_proto::screen::{ASPECT_SQUARE, FORMAT_32, MARK_NONE, mods};

    const W: u32 = 1920;
    const H: u32 = 1170;
    const FULL_H: u32 = 1200;

    fn state(log_frames: bool) -> State {
        State::new(Config {
            width: W,
            height: H,
            full_height: FULL_H,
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

    /// With `test_log_frames`, a user set on a screen is logged as `screen N user NAME` (and
    /// one cleared as `screen N no user`; ruling K21), and only then; an unknown ticket logs
    /// nothing.
    #[test]
    fn user_lines_with_test_log_frames() {
        let mut s = attached(true);
        let _ = s.take();
        assert_eq!(s.set_user(&ticket(2), "test"), OK);
        assert!(s.take().contains(&Action::Log("screen 2 user test".into())));
        assert_eq!(s.set_user(&ticket(2), ""), OK);
        assert!(s.take().contains(&Action::Log("screen 2 no user".into())));
        assert_eq!(s.set_user(&ticket(7), "test"), NOT_FOUND);
        assert!(!s.take().iter().any(|a| matches!(a, Action::Log(_))));
        let mut quiet = attached(false);
        let _ = quiet.take();
        assert_eq!(quiet.set_user(&ticket(2), "test"), OK);
        assert!(!quiet.take().iter().any(|a| matches!(a, Action::Log(_))));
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

    const IDS: BorrowIds = BorrowIds {
        control: 501,
        input: 502,
    };

    fn req(width: u32, height: u32, aspect: u8) -> Borrow {
        Borrow {
            width,
            height,
            format: FORMAT_32,
            aspect,
        }
    }

    /// Every screen attached, screen 1 (in front) borrowed for a 320×200 picture through
    /// [`IDS`]; the actions taken.
    fn borrowed(log_frames: bool) -> State {
        let mut s = attached(log_frames);
        let (n, g) = s.plan_borrow(101, &req(320, 200, ASPECT_SQUARE)).unwrap();
        s.start_borrow(n, IDS, g);
        s.take();
        s
    }

    fn geometry(width: u32, height: u32, scale: (u32, u32), at: (u32, u32)) -> Geometry {
        Geometry {
            width,
            height,
            scale_x: scale.0,
            scale_y: scale.1,
            x: at.0,
            y: at.1,
        }
    }

    fn picture_rect(w: u32, h: u32) -> Rect {
        Rect { x: 0, y: 0, w, h }
    }

    /// Spec §9.4 at 1920×1200: 320×200 is ×6 edge to edge (offset (0, 0)), ×5 by ×6 with 4:3,
    /// centred; native is ×1. While borrowed the row is not drawn (bars instead), keys and
    /// the mouse go to the borrower and never to the console, the console's own damage is
    /// answered and not copied, and a present is copied, cut to the picture, then
    /// `Presented`.
    #[test]
    fn borrow_hides_row_and_scales() {
        let mut s = attached(true);
        assert_eq!(
            s.plan_borrow(101, &req(320, 200, ASPECT_SQUARE)),
            Ok((1, geometry(320, 200, (6, 6), (0, 0))))
        );
        assert_eq!(
            s.plan_borrow(103, &req(320, 200, ASPECT_4_3)),
            Ok((3, geometry(320, 200, (5, 6), (160, 0))))
        );
        assert_eq!(
            s.plan_borrow(102, &req(0, 0, ASPECT_SQUARE)),
            Ok((2, geometry(W, FULL_H, (1, 1), (0, 0))))
        );
        assert_eq!(
            s.plan_borrow(101, &req(640, 480, ASPECT_SQUARE)),
            Ok((1, geometry(640, 480, (2, 2), (320, 120))))
        );
        assert_eq!(s.plan_borrow(101, &req(4000, 10, 0)), Err(UNSUPPORTED));
        assert_eq!(s.plan_borrow(112, &req(320, 200, 0)), Err(UNSUPPORTED));
        assert_eq!(s.plan_borrow(999, &req(320, 200, 0)), Err(NOT_FOUND));

        // `A` is held on console 1 when the borrow starts: its release goes to the console.
        s.input(&key(0x04, 1));
        s.take();
        let (n, g) = s.plan_borrow(101, &req(320, 200, 0)).unwrap();
        s.start_borrow(n, IDS, g);
        assert_eq!(s.plan_borrow(101, &req(320, 200, 0)), Err(BUSY));
        assert!(s.row_hidden());
        let actions = s.take();
        assert!(actions.contains(&Action::Log("borrow on 1: 320x200 x 6,6".into())));
        assert!(actions.contains(&Action::Bars));
        assert!(!actions.contains(&Action::Row), "{actions:?}");
        assert_eq!(keys_to(&actions, 101), [(0x04, 0)]);
        s.input(&key(0x04, 0));
        assert!(
            keys_to(&s.take(), 502).is_empty(),
            "its press was not the borrower's"
        );
        // The row stays hidden.
        s.unseen(112, 4);
        assert_eq!(s.set_mark(&ticket(1), MARK_LOGIN), OK);
        assert!(!s.take().contains(&Action::Row));
        // Keys and the mouse: the borrower's (D7).
        chord(&mut s, &[usage::LEFT_SHIFT, 0x05]);
        s.input(&InputEvent {
            time_ns: 1,
            kind: input::REL,
            code: 0,
            value: 4,
        });
        let actions = s.take();
        assert_eq!(
            keys_to(&actions, 502),
            [
                (usage::LEFT_SHIFT, 1),
                (0x05, 1),
                (0x05, 0),
                (usage::LEFT_SHIFT, 0)
            ]
        );
        assert!(keys_to(&actions, 101).is_empty());
        assert!(!actions.iter().any(|a| matches!(
            a,
            Action::Send {
                conn: 101,
                event: Event::Input(_)
            }
        )));
        // The console's damage is answered, never copied over the picture.
        s.damage(101, &[s.whole()]);
        let actions = s.take();
        assert!(!actions.iter().any(|a| matches!(a, Action::Copy { .. })));
        assert!(!actions.iter().any(|a| matches!(a, Action::Check { .. })));
        assert!(sent(&actions, 101, &Event::Shown));
        // A present: copied (the whole picture), then `Presented`.
        s.present(501, 0, &[]);
        assert_eq!(
            s.take(),
            [
                Action::Present {
                    control: 501,
                    buffer: 0,
                    rects: vec![picture_rect(320, 200)]
                },
                Action::Send {
                    conn: 501,
                    event: Event::Presented
                }
            ]
        );
        // Rectangles are cut to the picture; one wholly outside is dropped.
        let r = |x, y, w, h| Rect { x, y, w, h };
        s.present(501, 1, &[r(310, 190, 100, 100), r(320, 0, 5, 5)]);
        assert_eq!(
            s.take(),
            [
                Action::Present {
                    control: 501,
                    buffer: 1,
                    rects: vec![r(310, 190, 10, 10)]
                },
                Action::Send {
                    conn: 501,
                    event: Event::Presented
                }
            ]
        );
        // A buffer past B, or a channel that is no borrow's: nothing.
        s.present(501, 2, &[]);
        s.present(502, 0, &[]);
        s.present(777, 0, &[]);
        assert_eq!(s.take(), vec![]);
    }

    /// Switching away sends `Lost` and stops the copies: no `Presented` while lost. Switching
    /// back shows the bars and the buffer presented last, sends `Regained` and then the
    /// `Presented` a present made meanwhile is owed; the row stays hidden. A borrow begun
    /// behind is lost from the start.
    #[test]
    fn lost_stops_presented() {
        let mut s = borrowed(true);
        s.present(501, 0, &[]);
        s.take();
        chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x3B]);
        let actions = s.take();
        assert_eq!(s.front(), 2);
        assert!(sent(&actions, 501, &Event::Lost));
        assert!(sent(&actions, 101, &Event::Back));
        assert!(actions.contains(&Action::Row), "screen 2's row");
        assert!(!s.row_hidden());
        // Ctrl and Alt were pressed while 1 was the borrower's: their releases went to it.
        let mut keys = keys_to(&actions, 502);
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                (usage::LEFT_CTRL, 0),
                (usage::LEFT_CTRL, 1),
                (usage::LEFT_ALT, 0),
                (usage::LEFT_ALT, 1)
            ]
        );
        // Presents while lost: nothing copied, nothing answered; keys on 2 are 2's.
        s.present(501, 1, &[]);
        chord(&mut s, &[0x05]);
        let actions = s.take();
        assert!(!actions.iter().any(|a| matches!(a, Action::Present { .. })));
        assert!(!sent(&actions, 501, &Event::Presented));
        assert!(keys_to(&actions, 502).is_empty());
        assert_eq!(keys_to(&actions, 102), [(0x05, 1), (0x05, 0)]);
        // Back to 1.
        chord(&mut s, &[usage::LEFT_SUPER, 0x3A]);
        let actions = s.take();
        let at = |want: &Action| actions.iter().position(|a| a == want);
        let bars = at(&Action::Bars);
        let shown = at(&Action::Present {
            control: 501,
            buffer: 1,
            rects: vec![picture_rect(320, 200)],
        });
        let regained = at(&Action::Send {
            conn: 501,
            event: Event::Regained,
        });
        let presented = at(&Action::Send {
            conn: 501,
            event: Event::Presented,
        });
        assert!(
            bars.is_some() && bars < shown && shown < regained && regained < presented,
            "{actions:?}"
        );
        assert!(!actions.contains(&Action::Row));
        assert!(sent(&actions, 101, &Event::Front));
        assert!(s.row_hidden());
        // The console's answer to that `Front` is not checked: it is not what is shown.
        s.damage(101, &[s.whole()]);
        assert!(!s.take().iter().any(|a| matches!(a, Action::Check { .. })));
        // Presented again only for the next present.
        s.present(501, 0, &[]);
        let actions = s.take();
        assert_eq!(
            actions
                .iter()
                .filter(|a| matches!(
                    a,
                    Action::Send {
                        event: Event::Presented,
                        ..
                    }
                ))
                .count(),
            1
        );
        // A borrow begun on a screen behind: `Lost` at once, no bars.
        let (n, g) = s.plan_borrow(103, &req(320, 200, 0)).unwrap();
        let ids = BorrowIds {
            control: 601,
            input: 602,
        };
        s.start_borrow(n, ids, g);
        let actions = s.take();
        assert!(sent(&actions, 601, &Event::Lost));
        assert!(!actions.contains(&Action::Bars));
    }

    /// Ending is one path (invariant D11): a closed channel ends the borrow, and in front the
    /// console's own buffer is copied whole, the row drawn and the console sent `Front`, whose
    /// whole-screen answer is checked. Ctrl+Alt+Backspace ends it the same way and tells the
    /// console (`TakeBack`); it never reaches the borrower or the console. The console asking,
    /// or going away, ends it too.
    #[test]
    fn channel_close_restores_console() {
        let mut s = borrowed(true);
        s.present(501, 0, &[]);
        s.take();
        s.borrow_closed(502);
        let actions = s.take();
        let whole = s.whole();
        assert_eq!(
            actions,
            [
                Action::Log("borrow on 1 ended (channels closed)".into()),
                Action::EndBorrow { control: 501 },
                Action::Copy {
                    screen: 1,
                    rects: vec![whole]
                },
                Action::Row,
                Action::Send {
                    conn: 101,
                    event: Event::Front
                }
            ]
        );
        assert!(!s.row_hidden());
        s.damage(101, &[whole]);
        let actions = s.take();
        assert!(
            actions.contains(&Action::Check { screen: 1 }),
            "{actions:?}"
        );
        // The ended borrow's channels and presents change nothing; keys are the console's.
        s.borrow_closed(501);
        s.present(501, 0, &[]);
        assert_eq!(s.take(), vec![]);
        chord(&mut s, &[0x05]);
        assert_eq!(keys_to(&s.take(), 101), [(0x05, 1), (0x05, 0)]);

        // Ctrl+Alt+Backspace.
        let ids = BorrowIds {
            control: 601,
            input: 602,
        };
        let (n, g) = s.plan_borrow(101, &req(320, 200, 0)).unwrap();
        s.start_borrow(n, ids, g);
        s.take();
        chord(
            &mut s,
            &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE],
        );
        let actions = s.take();
        assert!(actions.contains(&Action::Log("borrow on 1 ended (taken back)".into())));
        assert!(actions.contains(&Action::EndBorrow { control: 601 }));
        assert!(sent(&actions, 101, &Event::TakeBack));
        assert!(sent(&actions, 101, &Event::Front));
        assert!(actions.contains(&Action::Row));
        assert!(
            keys_to(&actions, 602)
                .iter()
                .all(|&(code, _)| code != usage::BACKSPACE)
        );
        assert!(keys_to(&actions, 101).is_empty(), "{actions:?}");
        // With nothing borrowed it does nothing.
        chord(
            &mut s,
            &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE],
        );
        let actions = s.take();
        assert!(!sent(&actions, 101, &Event::TakeBack));
        assert!(
            keys_to(&actions, 101)
                .iter()
                .all(|&(code, _)| code != usage::BACKSPACE)
        );

        // The console ends a borrow made for it; a borrow behind ends without a restore.
        let (n, g) = s.plan_borrow(102, &req(320, 200, 0)).unwrap();
        s.start_borrow(n, ids, g);
        s.take();
        s.screen_ends_borrow(102);
        let actions = s.take();
        assert_eq!(
            actions,
            [
                Action::Log("borrow on 2 ended (ended by the console)".into()),
                Action::EndBorrow { control: 601 }
            ]
        );
        // The console gone: its borrow ends with it, and the screen is cleared.
        let (n, g) = s.plan_borrow(101, &req(320, 200, 0)).unwrap();
        s.start_borrow(n, ids, g);
        s.take();
        s.detach(101);
        let actions = s.take();
        assert!(actions.contains(&Action::EndBorrow { control: 601 }));
        assert!(actions.contains(&Action::Clear));
        assert!(actions.contains(&Action::Row));
        assert!(!actions.iter().any(|a| matches!(a, Action::Copy { .. })));
    }

    /// Review I1: presents coalesce. However many a borrower sends in one pass (here 64, each
    /// of 64 whole-picture rectangles), one copy is made, of the latest buffer, the whole
    /// picture once, after everything else in the pass; each is answered `Presented` after it.
    /// A take-back or a switch in the same pass wins: no copy at all.
    #[test]
    fn presents_coalesce_and_never_delay_the_keys() {
        let mut s = borrowed(true);
        let whole = picture_rect(320, 200);
        let many = vec![whole; MAX_RECTS];
        for i in 0..64u8 {
            s.present(501, i % 2, &many);
        }
        let actions = s.take();
        let presents: Vec<&Action> = actions
            .iter()
            .filter(|a| matches!(a, Action::Present { .. }))
            .collect();
        assert_eq!(
            presents,
            [&Action::Present {
                control: 501,
                buffer: 1,
                rects: vec![whole]
            }]
        );
        let first = actions
            .iter()
            .position(|a| matches!(a, Action::Present { .. }));
        let answers: Vec<usize> = actions
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                matches!(
                    a,
                    Action::Send {
                        conn: 501,
                        event: Event::Presented
                    }
                )
            })
            .map(|(i, _)| i)
            .collect();
        assert_eq!(answers.len(), 64);
        assert!(answers.iter().all(|&i| Some(i) > first), "{actions:?}");

        // Small rectangles are merged too: the 65th makes them their bounding box.
        for i in 0..65u32 {
            let r = Rect {
                x: i,
                y: i,
                w: 1,
                h: 1,
            };
            s.present(501, 0, &[r]);
        }
        let actions = s.take();
        assert!(actions.contains(&Action::Present {
            control: 501,
            buffer: 0,
            rects: vec![Rect {
                x: 0,
                y: 0,
                w: 65,
                h: 65
            }]
        }));

        // A flood, then Ctrl+Alt+Backspace in the same pass: the borrow ends, nothing is
        // copied from it, and the console is shown.
        for i in 0..64u8 {
            s.present(501, i % 2, &many);
        }
        chord(
            &mut s,
            &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE],
        );
        let actions = s.take();
        assert!(!actions.iter().any(|a| matches!(a, Action::Present { .. })));
        assert!(actions.contains(&Action::EndBorrow { control: 501 }));
        assert!(actions.contains(&Action::Copy {
            screen: 1,
            rects: vec![s.whole()]
        }));

        // A flood, then a switch away in the same pass: nothing copied over screen 2; back
        // on 1, the latest buffer is shown once and one `Presented` is owed.
        let mut s = borrowed(true);
        for i in 0..64u8 {
            s.present(501, i % 2, &many);
        }
        chord(&mut s, &[usage::LEFT_SUPER, 0x3B]);
        let actions = s.take();
        assert!(!actions.iter().any(|a| matches!(a, Action::Present { .. })));
        assert!(sent(&actions, 501, &Event::Lost));
        chord(&mut s, &[usage::LEFT_SUPER, 0x3A]);
        let actions = s.take();
        let presents = actions
            .iter()
            .filter(|a| matches!(a, Action::Present { .. }))
            .count();
        assert_eq!(presents, 1, "{actions:?}");
        assert!(sent(&actions, 501, &Event::Regained));
        assert!(sent(&actions, 501, &Event::Presented));
    }
}
