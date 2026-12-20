//! Seat-local login and lock. No typed byte enters the window input
//! queue. A successful response is useful only on this connection, for
//! the current unbroken interaction, and while F6 is still in front.
use super::*;
use crate::keys::usage;
use sumi_input::layout::{Layout, Mods};
use sumi_proto::{
    accounts::{NAME_LEN_MAX, PASSWORD_MAX},
    screen::{
        login::{CAP, Kind, Message},
        mods,
    },
};
use zeroize::{Zeroize, Zeroizing};

const LAYOUT_KEY: u16 = 0x41; // F8
const IDLE: u64 = 60_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Offline,
    Entry,
    Checking,
    Refused,
    Open,
    Locking,
    Confirm,
    Link,
    Linking,
    LinkFailed,
    Ending,
    Waiting,
    ForceConfirm,
    /// The installation needs its first administrator (KuraFS 6M-3b-2: `logind` said
    /// `Setup`): the form points to console 1 and takes no input until `Ready`.
    Setup,
}
pub struct Form<'a> {
    pub layout: &'static str,
    pub name: &'a str,
    pub phase: Phase,
    pub dots: usize,
    pub password: bool,
    pub locked: bool,
    pub pointer: Option<(u32, u32)>,
    /// A pointer button is held: the arrow's ink and paper swap, as on the desktop.
    pub held: bool,
}
pub(super) struct Gate {
    pointer: Option<(u32, u32)>,
    held: bool,
    layout: &'static Layout,
    pressed: Option<u8>,
    serial: u64,
    phase: Phase,
    user: Option<String>,
    ticket: [u8; 16],
    choice: Option<(&'static str, [u8; 16])>,
    name: Zeroizing<String>,
    secret: Zeroizing<String>,
    password: bool,
    armed: bool,
    lock_required: bool,
    visible_since: Option<u64>,
    dirty: bool,
    until: Option<u64>,
    next: Option<Kind>,
}
impl Gate {
    fn new() -> Self {
        Self {
            pointer: None,
            held: false,
            layout: Layout::by_name("us").unwrap(),
            pressed: None,
            serial: 0,
            phase: Phase::Offline,
            user: None,
            ticket: [0; 16],
            choice: None,
            name: Zeroizing::new(String::with_capacity(NAME_LEN_MAX)),
            secret: Zeroizing::new(String::with_capacity(PASSWORD_MAX)),
            password: false,
            armed: false,
            lock_required: false,
            visible_since: None,
            dirty: true,
            until: None,
            next: None,
        }
    }
    fn enter(&mut self, phase: Phase) {
        // A late link or logout reply cannot reopen an authenticated
        // session after display loss. Finish that IPC before asking logind
        // for its lock, preserving the original serial.
        if self.lock_required && matches!(phase, Phase::Open | Phase::LinkFailed) {
            self.request(Kind::Lock, Phase::Locking);
            return;
        }
        self.layout = Layout::by_name("us").unwrap();
        self.phase = phase;
        self.pressed = None;
        self.held = false;
        self.secret.zeroize();
        self.until = None;
        self.armed = false;
        self.visible_since = None;
        self.dirty = true;
        self.password = self.user.is_some();
        if self.user.is_none() {
            self.name.zeroize();
        }
    }
    fn interrupt(&mut self) {
        self.armed = false;
        self.visible_since = None;
        self.dirty = true;
        match self.phase {
            Phase::Checking => {
                self.next = Some(Kind::Cancel);
                self.enter(Phase::Entry);
            }
            Phase::Refused | Phase::Entry => self.enter(Phase::Entry),
            Phase::Confirm | Phase::Link | Phase::LinkFailed => self.enter(Phase::Open),
            Phase::ForceConfirm => self.enter(Phase::Waiting),
            _ => {}
        }
    }
    fn request(&mut self, kind: Kind, phase: Phase) {
        let Some(n) = self.serial.checked_add(1) else {
            self.enter(Phase::Offline);
            return;
        };
        self.serial = n;
        self.next = Some(kind);
        self.phase = phase;
        self.until = None;
        self.armed = false;
        self.visible_since = None;
        self.dirty = true;
    }
    fn key(&mut self, code: u16, held: u16, now: u64) {
        if !self.armed {
            return;
        }
        // Replies to a blocked attempt retain its serial. A racing
        // completion therefore always ends the original interaction.
        if matches!(self.phase, Phase::Waiting | Phase::ForceConfirm) {
            match (self.phase, code) {
                (Phase::Waiting, usage::ESCAPE) => {
                    self.next = Some(Kind::Abort);
                    self.enter(Phase::Ending)
                }
                (Phase::Waiting, 0x09) if held == 0 => self.enter(Phase::ForceConfirm),
                (Phase::ForceConfirm, usage::ESCAPE) => self.enter(Phase::Waiting),
                (Phase::ForceConfirm, usage::ENTER | usage::KP_ENTER) if held == 0 => {
                    self.next = Some(Kind::Force);
                    self.enter(Phase::Ending)
                }
                _ => {}
            }
            return;
        }
        if self.phase == Phase::Confirm {
            match code {
                usage::ESCAPE => self.enter(Phase::Open),
                usage::ENTER | usage::KP_ENTER => self.request(Kind::Logout, Phase::Ending),
                _ => {}
            }
            return;
        }
        if !matches!(self.phase, Phase::Entry | Phase::Refused) {
            return;
        }
        self.phase = Phase::Entry;
        self.dirty = true;
        if held & (mods::CTRL | mods::ALT | mods::SUPER) != 0 {
            return;
        }
        self.until = Some(now.saturating_add(IDLE));
        match code {
            usage::ESCAPE => self.enter(Phase::Entry),
            LAYOUT_KEY if held == 0 => {
                // Keep focus on the same field. Discard a partial password
                // and fence input until the new mapping is visible.
                self.secret.zeroize();
                self.layout = Layout::by_name(if self.layout.name() == "us" {
                    "us-dvorak"
                } else {
                    "us"
                })
                .unwrap();
                self.pressed = None;
                self.armed = false;
                self.visible_since = None;
            }
            0x2b if self.user.is_none() => self.password = !self.password,
            usage::ENTER | usage::KP_ENTER => {
                if self.user.is_none() && self.name.is_empty() {
                    self.password = false;
                } else if self.password {
                    self.request(Kind::Verify, Phase::Checking)
                } else {
                    self.password = true;
                }
            }
            _ => {
                let (s, max) = if self.password {
                    (&mut self.secret, PASSWORD_MAX)
                } else if self.user.is_none() {
                    (&mut self.name, NAME_LEN_MAX)
                } else {
                    return;
                };
                if code == usage::BACKSPACE {
                    s.pop();
                    return;
                }
                let shift = if held & mods::SHIFT != 0 {
                    Mods::SHIFT
                } else {
                    Mods::NONE
                };
                if let Some(c) = self.layout.char_for(code, shift)
                    && !c.is_control()
                    && s.len() + c.len_utf8() <= max
                {
                    s.push(c);
                }
            }
        }
    }
}
impl State {
    pub fn require_login(&mut self) {
        self.cancel_review();
        self.cancel_desktop_boxes();
        self.gate = Some(Gate::new());
        self.reset_desktop();
    }
    pub fn protected(&self) -> bool {
        self.gate.as_ref().is_some_and(|g| g.phase != Phase::Open)
    }
    pub(super) fn desktop_ticket(&self, ticket: &[u8; 16]) -> bool {
        *ticket != [0; 16] && self.gate.as_ref().is_some_and(|g| &g.ticket == ticket)
    }
    pub fn login_user(&self) -> Option<&str> {
        self.gate.as_ref()?.user.as_deref()
    }
    pub fn login_deadline(&self) -> Option<u64> {
        self.gate.as_ref()?.until
    }
    pub fn poll_login(&mut self, now: u64) {
        if self.login_deadline().is_some_and(|t| t <= now) {
            self.interrupt_form();
        }
    }
    /// A timeout or a lost reader may dismiss a protected form without
    /// switching screens. Fence ordinary input until its replacement is
    /// visible and tell the caller whether we already reset the seat.
    pub(super) fn interrupt_form(&mut self) -> bool {
        let protected = self.protected();
        self.interrupt_login();
        if protected && !self.protected() {
            self.switch_form();
            return true;
        }
        false
    }
    /// The protected form while it needs painting (see [`State::greeter`]).
    pub fn form(&self) -> Option<Form<'_>> {
        self.greeter()
            .filter(|_| self.gate.as_ref().is_some_and(|g| g.dirty))
    }
    /// The protected form while it is up on F6 in front, painted or not: the login screen's
    /// bar follows it (phase 9.11 K1).
    pub fn greeter(&self) -> Option<Form<'_>> {
        let g = self.gate.as_ref()?;
        (self.front == DESKTOP && g.phase != Phase::Open).then(|| Form {
            layout: g.layout.name(),
            name: g.user.as_deref().unwrap_or(&g.name),
            phase: g.phase,
            dots: g.secret.chars().count(),
            password: g.password,
            locked: g.user.is_some(),
            pointer: g.pointer,
            held: g.held,
        })
    }
    /// Consume only the dirtiness painted into this upload. Input arriving
    /// after dispatch can dirty the same phase again before completion.
    pub fn login_drawn(&mut self) {
        if let Some(g) = self.gate.as_mut()
            && self.front == DESKTOP
        {
            g.dirty = false;
        }
    }
    pub fn login_displayed(&mut self, phase: Phase, now: u64) -> bool {
        if let Some(g) = self.gate.as_mut()
            && self.front == DESKTOP
            && g.phase == phase
            // Escape can replace a password with a name field in the
            // same phase and epoch. Only its own draw clears dirtiness.
            // Edits on an already visible form may remain queued.
            && (g.armed || !g.dirty)
            && !self.output_blocked
        {
            if !g.armed {
                g.visible_since = Some(now);
            }
            g.armed = true;
            return true;
        }
        false
    }
    #[cfg(test)]
    pub fn login_painted(&mut self) {
        if let Some(phase) = self.form().map(|f| f.phase) {
            self.login_drawn();
            self.login_displayed(phase, 0);
        }
    }
    pub(super) fn lock_output(&mut self) {
        if let Some(g) = self.gate.as_mut()
            && g.user.is_some()
            && !matches!(
                g.phase,
                Phase::Entry | Phase::Checking | Phase::Refused | Phase::Offline
            )
        {
            g.lock_required = true;
            if g.phase == Phase::Open {
                g.request(Kind::Lock, Phase::Locking);
            }
        }
    }
    pub(super) fn interrupt_login(&mut self) {
        if let Some(g) = self.gate.as_mut() {
            g.interrupt()
        }
    }
    pub(super) fn login_pointer(&mut self, e: &InputEvent) {
        let Some(g) = self.gate.as_mut() else { return };
        let (w, h) = (self.config.width, self.config.full_height);
        if g.visible_since.is_some_and(|t| e.time_ns <= t)
            || w < 420
            || h < 500
            || !g.armed
            || !matches!(g.phase, Phase::Entry | Phase::Refused)
        {
            return;
        }
        let (x, y) = g.pointer.get_or_insert((w / 2, h / 2));
        // The form's own geometry (phase 9.11 K1): the fields and the default button. The
        // layout moved to the bar (F8 only); the slot left of the button stays empty.
        let (left, top) = crate::login::origin(w, h);
        let at = (x.saturating_sub(left), y.saturating_sub(top));
        let inside = |(rx, ry, rw, rh): (u32, u32, u32, u32)| {
            (rx..rx + rw).contains(&at.0) && (ry..ry + rh).contains(&at.1)
        };
        let hit = if inside(crate::login::USER_FIELD) && g.user.is_none() {
            Some(0)
        } else if inside(crate::login::PASSWORD_FIELD) {
            Some(1)
        } else if inside(crate::login::DEFAULT_BUTTON) {
            Some(2)
        } else {
            None
        };
        g.dirty = true;
        match (e.kind, e.code, e.value) {
            (input::BUTTON, 1, 1) => {
                g.held = true;
                g.pressed = hit
            }
            (input::BUTTON, 1, 0) => {
                g.held = false;
                if g.pressed.take() == hit {
                    match hit {
                        Some(0) => g.password = false,
                        Some(1) => g.password = true,
                        Some(2) => {
                            g.password = true;
                            g.key(usage::ENTER, 0, e.time_ns);
                        }
                        _ => {}
                    }
                }
            }
            (input::REL, 0, v) => *x = x.saturating_add_signed(v).min(w - 16),
            (input::REL, 1, v) => {
                *y = y
                    .saturating_add_signed(v)
                    .min(self.config.height.saturating_sub(16))
            }
            _ => {}
        }
    }

    pub(super) fn blank_greeter(&self) -> bool {
        self.front == DESKTOP
            && self.gate.as_ref().is_some_and(|g| {
                g.serial == 0
                    && g.user.is_none()
                    && matches!(g.phase, Phase::Offline | Phase::Entry)
                    && g.name.is_empty()
                    && !g.password
            })
    }
    pub(super) fn login_key(&mut self, e: &InputEvent) -> bool {
        if self.front != DESKTOP {
            return false;
        }
        let held = self.mods.bits();
        let Some(g) = self.gate.as_mut() else {
            return false;
        };
        if g.phase != Phase::Open && g.visible_since.is_some_and(|t| e.time_ns <= t) {
            return true;
        }
        let previous = g.phase;
        if g.phase == Phase::Open {
            if held != mods::CTRL | mods::ALT {
                return false;
            }
            match e.code {
                0x0f => g.request(Kind::Lock, Phase::Locking),
                0x14 => g.enter(Phase::Confirm),
                0x0a => {
                    g.enter(Phase::Link);
                    g.until = Some(e.time_ns.saturating_add(IDLE));
                }
                _ => return false,
            }
        } else if matches!(previous, Phase::Link | Phase::LinkFailed) && g.armed && held == 0 {
            if e.code == usage::ESCAPE {
                g.enter(Phase::Open);
            } else if previous == Phase::Link {
                let n = match e.code {
                    0x1e..=0x22 => (e.code - 0x1d) as u8,
                    0x27 => 0,
                    _ => return true,
                };
                let ticket = if n == 0 {
                    [0; 16]
                } else {
                    let screen = &self.screens[slot(n).unwrap()];
                    if screen.conn.is_none()
                        || screen.ticket == [0; 16]
                        || screen.user.is_empty()
                        || Some(&screen.user) != g.user.as_ref()
                    {
                        g.enter(Phase::LinkFailed);
                        return true;
                    }
                    screen.ticket
                };
                g.choice = Some((["0", "1", "2", "3", "4", "5"][n as usize], ticket));
                g.request(Kind::Link, Phase::Linking);
            }
        } else {
            g.key(e.code, held, e.time_ns);
        }
        if previous != g.phase
            && matches!(
                g.phase,
                Phase::Confirm | Phase::Link | Phase::Locking | Phase::Ending | Phase::Open
            )
        {
            self.switch_form();
        }
        true
    }
    // Both brokers and keyboard shortcuts can change the protected form.
    // Once hidden, an armed approval must never accept another keystroke.
    fn switch_form(&mut self) {
        if self.front == DESKTOP {
            self.hide_private_input();
        }
        self.cancel_review();
        self.cancel_desktop_boxes();
        self.reset_desktop();
        if self.front == DESKTOP {
            self.out.push(Action::Clear);
            self.out.push(Action::Row);
        }
    }
    pub fn login_message(&mut self, buf: &mut [u8; CAP]) -> Result<Option<usize>, Status> {
        let Some(g) = self.gate.as_mut() else {
            return Ok(None);
        };
        let Some(kind) = g.next.take() else {
            return Ok(None);
        };
        let mut m = Message::signal(kind, g.serial);
        if kind == Kind::Verify {
            m.name = g.user.as_deref().unwrap_or(&g.name);
            m.secret = g.secret.as_bytes();
        }
        if kind == Kind::Link {
            (m.name, m.ticket) = g.choice.take().ok_or(sumi_proto::BAD_MESSAGE)?;
        }
        let result = m.encode(buf);
        g.secret.zeroize();
        g.name.zeroize();
        result.map(Some)
    }
    pub fn login_reply(&mut self, m: Message<'_>) -> Result<bool, Status> {
        let g = self.gate.as_mut().ok_or(sumi_proto::UNAVAILABLE)?;
        if m.serial != g.serial {
            return Ok(false);
        }
        match (g.phase, m.kind) {
            (Phase::Offline, Kind::Ready) => g.enter(Phase::Entry),
            // KuraFS 6M-3b-2: no login until the first administrator exists.
            (Phase::Offline, Kind::Setup) => g.enter(Phase::Setup),
            (Phase::Setup, Kind::Ready) => g.enter(Phase::Entry),
            (Phase::Checking, Kind::Refused) => g.enter(Phase::Refused),
            (Phase::Checking, Kind::Accepted)
                if m.ticket != [0; 16]
                    && self.front == DESKTOP
                    && g.user.as_deref().is_none_or(|u| u == m.name) =>
            {
                g.ticket = m.ticket;
                g.user = Some(m.name.to_owned());
                g.enter(Phase::Open);
            }
            (Phase::Linking, Kind::Linked) => g.enter(Phase::Open),
            (Phase::Linking, Kind::Refused) => g.enter(Phase::LinkFailed),
            (Phase::Open, Kind::RequestLock) => g.request(Kind::Lock, Phase::Locking),
            (Phase::Open, Kind::RequestLogout) => g.enter(Phase::Confirm),
            (Phase::Open | Phase::Confirm | Phase::Link | Phase::LinkFailed, Kind::Shutdown) => {
                g.enter(Phase::Ending)
            }
            (Phase::Ending, Kind::Waiting) => g.enter(Phase::Waiting),
            (Phase::Waiting | Phase::ForceConfirm | Phase::Ending, Kind::Refused) => {
                g.enter(Phase::Open)
            }
            (Phase::Locking, Kind::Locked) => {
                g.lock_required = false;
                g.enter(Phase::Entry);
            }
            (_, Kind::Ended) => {
                g.lock_required = false;
                g.ticket = [0; 16];
                g.user = None;
                g.enter(Phase::Entry);
            }
            _ => return Ok(false),
        }
        self.switch_form();
        Ok(true)
    }
}
