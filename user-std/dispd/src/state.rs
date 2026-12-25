//! `dispd`'s screens and keys, with no system calls (host-tested): what each event means,
//! as [`Action`]s for the program to carry out in order.
//!
//! - **Screens** 1–5 and 12 ([`SCREENS`]), each attached by at most one connection, with its
//!   ticket (16 random bytes the program makes, ruling H24), its mark and user (only from the
//!   marks connection: [`State::set_mark`], [`State::set_user`]) and its pending damage. One is
//!   in front, attached or not: the log screen at start, until screen 1 attaches, which brings
//!   1 forward unless a user switch, protected prompt, shutdown or
//!   [terminal recovery failure](State::show_recovery_log) prevents it.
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
//! - **The admin box** (plan 7d Task 5; `state/prompt.rs`): `privd` asks for it on a screen;
//!   while shown it takes every key of its screen that is not `dispd`'s own, marks the screen
//!   `■ admin`, brings the row back over a borrow and is drawn last in every pass, and taking
//!   the screen back leaves it.

use std::collections::{BTreeMap, VecDeque};

use sumi_proto::input::{self, InputEvent};
use sumi_proto::screen::{
    self, ASPECT_4_3, Borrow, LOG_SCREEN, MARK_ADMIN, MARK_LOGIN, MAX_INPUTS, MAX_RECTS, Rect,
    ScreenInput, Ticket,
};
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, OK, Status, UNSUPPORTED};

use crate::keys::{Modifiers, Own, own_key};
use crate::room::{Pauses, Typing};

mod borrow;
mod consent;
pub use consent::Consent;
mod desktop;
mod greeter;
pub use greeter::{Form, Phase, PowerForm};
mod pause;
mod prompt;
mod startup;
pub use desktop::DESKTOP;
// The last slot holds trusted prompts, never a console connection.
const SLOTS: [u8; SCREENS.len() + 1] = {
    let mut slots = [DESKTOP; SCREENS.len() + 1];
    let mut i = 0;
    while i < SCREENS.len() {
        slots[i] = SCREENS[i];
        i += 1;
    }
    slots
};

pub use prompt::{Answer, Asked, BOXES_MAX, BoxView, Password};

/// The screens there are, in the order the status row shows them.
pub const SCREENS: [u8; 6] = [1, 2, 3, 4, 5, LOG_SCREEN];

/// The most keys `dispd` remembers as held (a keyboard holds a few at once; a driver gone
/// wrong must not grow the map).
pub const HELD_MAX: usize = 128;

/// The slot of `n` in the console table extended by the trusted F6 prompt slot.
fn slot(n: u8) -> Option<usize> {
    SLOTS.iter().position(|&s| s == n)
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
    /// The person went away from the borrowed screen whose input goes to `conn`: what waits
    /// for it is thrown away.
    EmptyRoom { conn: u64 },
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
    /// Draw the admin box shown on `screen` (in front) as it is now, over everything.
    Box { screen: u8 },
    /// The admin box asked for as `id` is answered: reply to its asker.
    Answer { id: u64, answer: Answer },
    Consent {
        token: sumi_proto::app::consent::Token,
        choice: sumi_proto::app::consent::Choice,
    },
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
    /// Its admin boxes: the first is shown, the rest wait.
    boxes: VecDeque<prompt::Asking>,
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
    screens: [Screen; SLOTS.len()],
    desktop: desktop::Desktop,
    gate: Option<greeter::Gate>,
    startup: startup::Startup,
    consent: Option<Consent>,
    front: u8,
    /// A switch key, shutdown or terminal recovery failure disabled
    /// automatic console 1 selection (R97).
    suppress_auto_switch: bool,
    shutting_down: bool,
    require_prompt_ack: bool,
    visible_prompt: Option<(u64, u64)>,
    reveal: prompt::Reveal,
    output_blocked: bool,
    mods: Modifiers,
    /// Keys held: the screen that got the press, or `None` if no screen did (one of
    /// `dispd`'s own keys, or a key whose screen was switched away from and got its release).
    held: BTreeMap<u16, Option<u8>>,
    // Physical history survives switches; logical ownership does not. After
    // a driver restart a held control can look like a brand new press.
    /// Down when the keyboard closed, and not heard of since.
    blocked_keys: std::collections::BTreeSet<u16>,
    /// When the keyboard was opened again last.
    opened_ns: u64,
    buttons_down: u8,
    buttons_owned: u8,
    repeat_backspace: bool,
    /// The screens that hear no key until the person has paused.
    pauses: Pauses,
    typing: Typing,
    /// The box, sheet or form in front came by itself, and no key has counted for it yet.
    unread: bool,
    /// The log screen's count of unseen warnings (spec §7.4).
    unseen: u32,
    /// The time of the latest input event (for the releases an admin box sends).
    last_ns: u64,
    /// The program's clock ([`State::clock`]).
    now_ns: u64,
    out: Vec<Action>,
}

impl State {
    /// Screens 1–5 and 12, none attached; the log screen in front (R97).
    pub fn new(config: Config) -> State {
        State {
            config,
            screens: Default::default(),
            desktop: Default::default(),
            gate: None,
            startup: Default::default(),
            consent: None,
            front: LOG_SCREEN,
            suppress_auto_switch: false,
            shutting_down: false,
            require_prompt_ack: false,
            visible_prompt: None,
            reveal: prompt::Reveal::default(),
            output_blocked: false,
            mods: Modifiers::default(),
            held: BTreeMap::new(),
            blocked_keys: Default::default(),
            opened_ns: 0,
            buttons_down: 0,
            buttons_owned: 0,
            repeat_backspace: false,
            pauses: Pauses::default(),
            typing: Typing::default(),
            unread: true,
            unseen: 0,
            last_ns: 0,
            now_ns: 0,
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
        Some(SLOTS[i])
    }

    fn screen(&self, n: u8) -> Option<&Screen> {
        self.screens.get(slot(n)?)
    }

    /// A live, unprotected desktop or fullscreen console borrower owns
    /// the last row. Trusted prompts always reclaim it.
    pub fn row_hidden(&self) -> bool {
        if self.front == DESKTOP {
            return self
                .desktop_state()
                .is_some_and(|s| s.enabled && s.watch.is_none())
                && !self.stopping();
        }
        self.screen(self.front)
            .is_some_and(|s| s.borrow.is_some() && s.boxes.is_empty())
    }

    /// The screen whose borrow has the channel `id` (its control or input channel).
    fn borrowed_by(&self, id: u64) -> Option<u8> {
        let i = self.screens.iter().position(|s| {
            s.borrow
                .as_ref()
                .is_some_and(|b| b.ids.control == id || b.ids.input == id)
        })?;
        Some(SLOTS[i])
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
        Some((SLOTS[i], &mut self.screens[i]))
    }

    /// Screen `n`'s mark: `Admin` while an admin box is shown on it.
    pub fn mark(&self, n: u8) -> Mark {
        if n == DESKTOP && self.protected() {
            // The Shut down… box (phase 9.11 K1c) is `dispd`'s own admin box: `■ admin`.
            return if self.power_box() {
                Mark::Admin
            } else {
                Mark::Login
            };
        }
        match self.screen(n) {
            Some(s) if !s.boxes.is_empty() => Mark::Admin,
            Some(s) => s.mark,
            None => Mark::None,
        }
    }

    /// Screen `n`'s user (empty: none).
    pub fn user(&self, n: u8) -> &str {
        if n == DESKTOP {
            return self.login_user().unwrap_or("");
        }
        self.screen(n).map_or("", |s| s.user.as_str())
    }

    /// The log screen's count of unseen warnings and errors.
    pub fn unseen_count(&self) -> u32 {
        self.unseen
    }

    /// Attaches `conn` as screen `n` with `ticket`: `BUSY` if another connection is that
    /// screen or `conn` is a screen already. A screen attached while in front gets `Front`
    /// (once the program has the reply: the caller writes the reply before carrying out
    /// [`State::take`]'s actions). Screen 1 attaching is then shown, as a switch shows it,
    /// unless a user switch, shutdown, recovery failure or foreground prompt prevents it (R97).
    pub fn attach(&mut self, conn: u64, n: u8, ticket: Ticket) -> Status {
        if !screen::valid_screen(n) {
            return NOT_FOUND;
        }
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
            // A zero-ticket prompt belongs to the foreground slot, even
            // when the log producer has not yet attached to that slot.
            boxes: core::mem::take(&mut self.screens[i].boxes),
            ..Screen::default()
        };
        if in_front {
            self.out.push(Action::Send {
                conn,
                event: Event::Front,
            });
        } else if n == 1
            && self.front == LOG_SCREEN
            && !self.suppress_auto_switch
            && !self.boxed(self.front)
        {
            self.switch(1, self.last_ns);
        }
        OK
    }

    /// The connection `conn` is gone: the screen it was is free (its mark, user and ticket
    /// with it, and the keys it held are no one's). Returns that screen.
    pub fn detach(&mut self, conn: u64) -> Option<u8> {
        let n = self.screen_of(conn)?;
        self.end_borrow(n, Ended::ConsoleGone);
        self.cancel_boxes(n);
        self.screens[slot(n)?] = Screen::default();
        for owner in self.held.values_mut() {
            if *owner == Some(n) {
                *owner = None;
            }
        }
        if n == self.front {
            self.gone_by_itself();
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

    /// Route an ordered device message, with reset scoped to the reader
    /// that lost physical history. Both devices share one logical seat.
    pub fn device_message(&mut self, message: input::DeviceMessage, mouse: bool) {
        match message {
            input::DeviceMessage::Events(events) => {
                for e in &events.events {
                    self.input(e);
                }
            }
            input::DeviceMessage::Reset(_) => self.reset_reader(mouse),
        }
    }

    /// An input event from the keyboard or the mouse.
    pub fn input(&mut self, e: &InputEvent) {
        self.last_ns = e.time_ns;
        let blocked = self.output_blocked || self.awaiting_replacement(e.time_ns);
        let boxed = self.boxed(self.front) || self.reviewing();
        if e.kind != input::KEY {
            let login = self.front == DESKTOP && self.protected();
            if (blocked || login)
                && e.kind == input::BUTTON
                && e.value == 0
                && (1..=3).contains(&e.code)
            {
                // Consume releases from the previous owner without routing them.
                let bit = 1 << (e.code - 1);
                self.buttons_down &= !bit;
                self.buttons_owned &= !bit;
            }
            if blocked {
                return;
            }
            if login {
                self.login_pointer(e);
                return;
            }
            if e.kind == input::BUTTON {
                if !(1..=3).contains(&e.code) {
                    return;
                }
                let bit = 1 << (e.code - 1);
                match e.value {
                    1 if self.buttons_down & bit == 0 => {
                        self.buttons_down |= bit;
                        if !boxed {
                            self.buttons_owned |= bit;
                        }
                    }
                    0 => {
                        self.buttons_down &= !bit;
                        if self.buttons_owned & bit == 0 && !self.reviewing() {
                            return;
                        }
                        self.buttons_owned &= !bit;
                    }
                    _ => return,
                }
            }
            if self.reviewing() {
                self.review_pointer(e);
                return;
            }
            // The mouse does nothing to an admin box.
            if !boxed {
                self.forward(e, self.front);
            }
            return;
        }
        if e.value == 0 {
            self.key_up(e);
        }
        let quiet = self.typing.key(e);
        let old = self.old_key(e);
        if e.value != 0 {
            self.key_down(e, old);
        }
        if old {
            self.blocked_keys.remove(&e.code);
            // It is down, and no one's.
            if e.value != 0 && self.hold(e.code, None) {
                self.mods.update(e.code, 1);
            }
            return;
        }
        // Never set a modifier whose release cannot be tracked.
        if !self.held.contains_key(&e.code) && (e.value != 1 || self.held.len() >= HELD_MAX) {
            if e.value == 1 {
                self.missed(e.code);
            }
            return;
        }
        self.mods.update(e.code, e.value);
        let chord = sumi_proto::screen::mods::CTRL | sumi_proto::screen::mods::ALT;
        if e.value == 1
            && e.code == crate::keys::usage::ESCAPE
            && self.mods.bits() & chord == chord
            && self.watch().is_some()
        {
            self.hold(e.code, None);
            self.reset_desktop();
            return;
        }
        match e.value {
            1 => {
                if let Some(own) = own_key(e.code, self.mods.bits(), self.config.crash_key) {
                    self.hold(e.code, None);
                    match own {
                        Own::Switch(n) => {
                            self.suppress_auto_switch = true;
                            self.cancel_start();
                            self.switch(n, e.time_ns)
                        }
                        Own::Desktop => self.want_desktop(e.time_ns),
                        Own::TakeBack => self.take_back(),
                        Own::Crash => self.out.push(Action::Crash),
                    }
                    return;
                }
                if blocked {
                    self.hold(e.code, None);
                    if self.front_hears() {
                        // Even for a modifier: a chord must not go without its beginning.
                        self.pauses.begin(self.front, e.time_ns);
                    } else {
                        self.missed(e.code);
                    }
                    return;
                }
                // The device event can be queued during splash and read
                // just after the compositor registers. Keep Escape valid
                // across that boundary until the user begins signing in.
                if e.code == crate::keys::usage::ESCAPE
                    && self.mods.bits() == 0
                    && !boxed
                    && (self.start_deadline().is_some() || self.blank_greeter())
                {
                    self.hold(e.code, None);
                    self.cancel_start();
                    self.suppress_auto_switch = true;
                    self.switch(12, e.time_ns);
                    self.out.push(Action::Log("boot log selected".into()));
                    return;
                }
                if self.login_key(e, quiet) {
                    self.hold(e.code, None);
                    return;
                }
                if self.start_deadline().is_some() && !boxed {
                    self.hold(e.code, None);
                    self.missed(e.code);
                    if !crate::keys::is_modifier(e.code) {
                        // The rest of it can come there as well.
                        self.pauses.begin(DESKTOP, e.time_ns);
                    }
                    return;
                }
                let hears = if boxed {
                    self.box_hears(e.time_ns, quiet)
                } else {
                    !self.pauses.holds(self.front)
                };
                if !hears {
                    self.hold(e.code, None);
                    self.missed(e.code);
                    return;
                }
                if self.reviewing() {
                    if !self.held.contains_key(&e.code) {
                        self.hold(e.code, None);
                        self.review_key(e);
                    }
                    return;
                }
                if boxed {
                    self.hold(e.code, None);
                    self.box_key(e.code);
                    return;
                }
                let front = self.front;
                if self.hold(e.code, Some(front)) {
                    self.forward(e, front);
                }
            }
            value => {
                if value == 0 && e.code == crate::keys::usage::BACKSPACE {
                    self.repeat_backspace = false;
                }
                if value == 2 {
                    self.repeat_missed(e);
                }
                if value == 2
                    && boxed
                    && self.repeat_backspace
                    && e.code == crate::keys::usage::BACKSPACE
                {
                    self.box_key(e.code);
                }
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
        let event = ScreenInput {
            time_ns: e.time_ns,
            kind: e.kind,
            code: e.code,
            value: e.value,
            mods: self.mods.bits(),
        };
        if n == DESKTOP {
            self.desktop_input(event);
            return;
        }
        let Some(conn) = self.destination(n) else {
            // The next program there must not get a line without its beginning.
            if e.kind == input::KEY && e.value == 1 {
                self.missed(e.code);
            }
            return;
        };
        self.out.push(Action::Send {
            conn,
            event: Event::Input(vec![event]),
        });
    }

    /// Sends a release of every key still held for screen `n` to where its input goes now
    /// (its borrower or its program), and notes the keys as no one's.
    fn release_held(&mut self, n: u8, time_ns: u64) {
        if n == self.front {
            self.buttons_owned = 0;
            self.repeat_backspace = false;
        }
        self.release_keys(n, time_ns);
    }

    fn release_keys(&mut self, n: u8, time_ns: u64) {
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

    /// After a terminal recovery failure, console 1 may have detached
    /// while still in front. Select the log even if the detach has yet
    /// to arrive. A late attachment must not obscure the restart message.
    /// Preserve any private interaction and leave manual switching intact.
    pub fn show_recovery_log(&mut self, now: u64) -> Status {
        if self.shutting_down
            || self.reviewing()
            || self.boxed(self.front)
            || self.boxed(LOG_SCREEN)
            || self.front == DESKTOP && (self.protected() || self.stopping())
        {
            return BUSY;
        }
        self.suppress_auto_switch = true;
        self.cancel_start();
        self.switch(LOG_SCREEN, now);
        OK
    }

    /// The shutdown log takes priority even when already selected
    /// underneath a splash. A late registration may not reclaim it.
    pub fn going_down(&mut self, now: u64) {
        self.shutting_down = true;
        self.drop_review();
        self.cancel_all_boxes();
        self.suppress_auto_switch = true;
        self.cancel_start();
        self.switch(LOG_SCREEN, now);
    }

    /// Only the final notice commits the system to supervised teardown.
    pub fn shutting_down(&self) -> bool {
        self.shutting_down
    }

    /// Shows screen `n` (see the module docs).
    fn switch(&mut self, n: u8, time_ns: u64) {
        if self.shutting_down && n != LOG_SCREEN {
            return;
        }
        if n == self.front || slot(n).is_none() || (n == DESKTOP && !self.has_desktop()) {
            return;
        }
        if self.boxed(self.front) || self.front == DESKTOP && self.protected() {
            self.hide_private_input();
        }
        self.drop_review();
        self.visible_prompt = None;
        // The person asked for the screen, and not for what `dispd` shows on it.
        self.unread = true;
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
            let borrower = screen.borrow.as_ref().map(|b| b.ids);
            self.release_held(old, time_ns);
            if let Some(conn) = conn {
                self.out.push(Action::Send {
                    conn,
                    event: Event::Back,
                });
            }
            if let Some(ids) = borrower {
                self.out.push(Action::EmptyRoom { conn: ids.input });
                self.out.push(Action::Send {
                    conn: ids.control,
                    event: Event::Lost,
                });
            }
        }
        if old == DESKTOP {
            self.interrupt_login();
        }
        self.front = n;
        self.uncovered(time_ns);
        if n == DESKTOP || old == DESKTOP {
            if (1..=5).contains(&old) {
                self.desktop.previous = old;
            }
            self.reset_desktop();
        }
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
        self.take_for_display(false)
    }

    /// The splash must yield to any trusted foreground interaction.
    pub fn splash_visible(&self) -> bool {
        self.start_deadline().is_some()
            && self.front != DESKTOP
            && !self.stopping()
            && !self.boxed(self.front)
            && !self.reviewing()
    }

    /// The splash covers the log, but its producer still needs Shown to
    /// return its buffer. On cancellation the display restores the whole
    /// latest console. Keep the diagnostic copy for a pending pixel check.
    pub fn take_for_display(&mut self, splash: bool) -> Vec<Action> {
        let covered = splash && self.front == LOG_SCREEN && self.splash_visible();
        let hidden = covered || self.row_hidden();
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
            if SLOTS[i] != front {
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
            let n = SLOTS[i];
            let rects = core::mem::take(&mut screen.pending);
            let due = core::mem::take(&mut screen.check_due);
            screen.waiting = false;
            let Some(conn) = screen.conn else { continue };
            // A borrowed screen's own damage is answered, never copied: its buffer waits.
            if n == self.front && screen.borrow.is_none() {
                if !rects.is_empty() && (!covered || due) {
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
        if self.boxed(front) {
            self.box_over(&mut out);
        } else {
            out.retain(|a| !matches!(a, Action::Box { .. }));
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
mod tests;
