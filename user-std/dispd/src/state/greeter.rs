//! Seat-local login and lock. No typed byte enters the window input
//! queue. A successful response is useful only on this connection, for
//! the current unbroken interaction, and while F6 is still in front.
//!
//! Shut down… (phase 9.11 K1c, owner decisions 1, 2 and 11): the form's
//! button left of Log in or Unlock opens `dispd`'s own Shut down… box
//! ([`Phase::Power`] and the phases after it), raised by nothing but this
//! button: Tab moves the focus User → Password → Shut down… (Shift+Tab
//! back; the User field is skipped while locked), and Enter on the button,
//! or a click on it, opens the box. The box has an editable User field for
//! an administrator's name and a Password field (Tab switches them), Cancel,
//! Restart and the default Shut down (← and → move the ring between Restart
//! and Shut down); Enter in the Password field answers with the ringed
//! action, Esc cancels. It takes keys only, shows `■ admin` and goes with
//! anything that interrupts the form. Its answer goes to `privd` on the
//! power route ([`State::power_message`]): the fixed action, the typed name
//! and the password, never the locked user's ticket.
use super::*;
use crate::keys::usage;
use sumi_input::layout::{Layout, Mods};
use sumi_proto::{
    accounts::{NAME_LEN_MAX, PASSWORD_MAX},
    screen::{
        login::{CAP, Kind, Message},
        mods,
        power::{ACTION_POWER_OFF, ACTION_REBOOT, Ask},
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
    /// The Shut down… box (phase 9.11 K1c, decision 11): an administrator's name and
    /// password, and Shut down or Restart.
    Power,
    /// Its answer is with `privd`.
    PowerChecking,
    /// `privd` refused it: one error for an unknown name, a non-administrator and a wrong
    /// password alike. The box stays up for another try.
    PowerRefused,
    /// No answer could be had (no power route, or it went, or the power request failed).
    PowerUnavailable,
    /// Granted: the machine is shutting down or restarting. No input.
    PowerGoing,
    /// Granted, but an application of the locked session holds it up: F asks whether to
    /// force it, Esc calls it off.
    PowerWaiting,
    /// Enter forces the locked session to end, whatever it has not saved. Esc goes on
    /// waiting.
    PowerForce,
    /// Called off, until `logind` has the locked session back. No input.
    PowerCancelling,
}

impl Phase {
    /// Whether the Shut down… box is up in this phase (`■ admin`, the rim).
    pub fn is_power(self) -> bool {
        matches!(
            self,
            Phase::Power
                | Phase::PowerChecking
                | Phase::PowerRefused
                | Phase::PowerUnavailable
                | Phase::PowerGoing
                | Phase::PowerWaiting
                | Phase::PowerForce
                | Phase::PowerCancelling
        )
    }
    /// Whether the form does something with a key. Else it only says what it waits for.
    fn takes_keys(self) -> bool {
        self.power_entry()
            || matches!(
                self,
                Phase::Entry
                    | Phase::Refused
                    | Phase::Confirm
                    | Phase::Link
                    | Phase::LinkFailed
                    | Phase::Waiting
                    | Phase::ForceConfirm
                    | Phase::PowerWaiting
                    | Phase::PowerForce
            )
    }
    /// Whether the Shut down… box takes a name and a password in this phase.
    fn power_entry(self) -> bool {
        matches!(
            self,
            Phase::Power | Phase::PowerRefused | Phase::PowerUnavailable
        )
    }
}

/// The Shut down… box as it is drawn (phase 9.11 K1c).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerForm<'a> {
    /// The administrator's name as typed (editable).
    pub admin: &'a str,
    /// The focus is on the User field (else on the Password field).
    pub on_admin: bool,
    /// The ring is on Restart (else on Shut down, the default).
    pub restart: bool,
}
pub struct Form<'a> {
    pub layout: &'static str,
    pub name: &'a str,
    pub phase: Phase,
    pub dots: usize,
    pub password: bool,
    pub locked: bool,
    /// Initial storage choice reported by the authenticated login
    /// service. The greeter can explain it but cannot change it.
    pub trial_boot: bool,
    pub pointer: Option<(u32, u32)>,
    /// A pointer button is held: the arrow's ink and paper swap, as on the desktop.
    pub held: bool,
    /// The focus is on the Shut down… button (Tab; phase 9.11 K1c): Enter opens the box.
    pub shutdown_focus: bool,
    /// The Shut down… box, while [`Phase::is_power`].
    pub power: Option<PowerForm<'a>>,
}
pub(super) struct Gate {
    pointer: Option<(u32, u32)>,
    held: bool,
    layout: &'static Layout,
    pressed: Option<u8>,
    serial: u64,
    phase: Phase,
    trial_boot: bool,
    user: Option<String>,
    ticket: [u8; 16],
    choice: Option<(&'static str, [u8; 16])>,
    name: Zeroizing<String>,
    secret: Zeroizing<String>,
    password: bool,
    armed: bool,
    lock_required: bool,
    /// The user asked for the lock as a vote began. An application that holds the end up
    /// calls it off, with no offer to force: whoever is there now need not be that user.
    lock_asked: bool,
    /// Escape called the logout off, and `logind` has yet to say so.
    called_off: bool,
    visible_since: Option<u64>,
    dirty: bool,
    until: Option<u64>,
    next: Option<Kind>,
    /// The Shut down… button has the focus (phase 9.11 K1c).
    shutdown_focus: bool,
    /// The Shut down… box: the administrator's name typed, whether the User field has the
    /// focus, whether Restart is ringed, an answer waiting to go to `privd`, and the `txid`
    /// of the last one sent.
    pub(super) admin: Zeroizing<String>,
    on_admin: bool,
    restart: bool,
    power_next: bool,
    power_serial: u32,
    /// `init` cancelled the power off since the last ask or schedule.
    power_cancelled: bool,
    /// The screen was left since the grant: an application that holds the shutdown up now
    /// ends it, with no offer to force.
    power_left: bool,
}
impl Gate {
    /// Whether the form is painted and does something with a key.
    fn takes_keys(&self) -> bool {
        self.armed && self.phase.takes_keys()
    }
    fn new() -> Self {
        Self {
            pointer: None,
            held: false,
            layout: Layout::by_name("us").unwrap(),
            pressed: None,
            serial: 0,
            phase: Phase::Offline,
            trial_boot: false,
            user: None,
            ticket: [0; 16],
            choice: None,
            name: Zeroizing::new(String::with_capacity(NAME_LEN_MAX)),
            secret: Zeroizing::new(String::with_capacity(PASSWORD_MAX)),
            password: false,
            armed: false,
            lock_required: false,
            lock_asked: false,
            called_off: false,
            visible_since: None,
            dirty: true,
            until: None,
            next: None,
            shutdown_focus: false,
            admin: Zeroizing::new(String::with_capacity(NAME_LEN_MAX)),
            on_admin: true,
            restart: false,
            power_next: false,
            power_serial: 0,
            power_cancelled: false,
            power_left: false,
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
        self.called_off = false;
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
        self.shutdown_focus = false;
        self.power_next = false;
        // The administrator's name lives only as long as the Shut down… box: kept for another
        // try after a refusal, gone with the box.
        if phase.is_power() {
            self.on_admin = self.admin.is_empty();
        } else {
            self.admin.zeroize();
            self.on_admin = true;
            self.restart = false;
        }
    }
    /// Opens the Shut down… box (decision 11): its User field empty and focused, Shut down
    /// ringed.
    fn open_power(&mut self, now: u64) {
        self.admin.zeroize();
        self.restart = false;
        self.enter(Phase::Power);
        self.until = Some(now.saturating_add(IDLE));
    }
    /// The box's answer is to go to `privd` (the password stays until it is encoded). The
    /// wait for `privd` is bounded by the form's idle time too: past it the box closes (and
    /// a late answer changes nothing in the form).
    fn power_request(&mut self, now: u64) {
        // A `txid` is never 0.
        self.power_serial = self.power_serial.wrapping_add(1).max(1);
        self.power_next = true;
        self.power_cancelled = false;
        self.power_left = false;
        self.phase = Phase::PowerChecking;
        self.until = Some(now.saturating_add(IDLE));
        self.armed = false;
        self.visible_since = None;
        self.dirty = true;
    }
    /// A key for the Shut down… box (keys only: the mouse does nothing to it, A7).
    fn power_key(&mut self, code: u16, held: u16, now: u64) {
        if held & (mods::CTRL | mods::ALT | mods::SUPER) != 0 {
            return;
        }
        // Typing clears the last error, as on the login form.
        self.phase = Phase::Power;
        self.dirty = true;
        self.until = Some(now.saturating_add(IDLE));
        match code {
            usage::ESCAPE => self.enter(Phase::Entry),
            usage::TAB => self.on_admin = !self.on_admin,
            usage::LEFT => self.restart = true,
            usage::RIGHT => self.restart = false,
            usage::ENTER | usage::KP_ENTER => {
                if self.admin.is_empty() {
                    self.on_admin = true;
                } else if self.on_admin {
                    self.on_admin = false;
                } else {
                    self.power_request(now);
                }
            }
            LAYOUT_KEY if held == 0 => {
                // As on the form: a partial password goes, and input waits for the new
                // mapping to be shown.
                self.secret.zeroize();
                self.layout = Layout::by_name(if self.layout.name() == "us" {
                    "us-dvorak"
                } else {
                    "us"
                })
                .unwrap();
                self.armed = false;
                self.visible_since = None;
            }
            _ => {
                let (s, max) = if self.on_admin {
                    (&mut self.admin, NAME_LEN_MAX)
                } else {
                    (&mut self.secret, PASSWORD_MAX)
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
    /// Tab on the login form: User (unless locked) → Password → Shut down… and round, Shift
    /// backwards.
    fn tab(&mut self, back: bool) {
        const NAME: u8 = 0;
        const PASSWORD: u8 = 1;
        const BUTTON: u8 = 2;
        let order: &[u8] = if self.user.is_none() {
            &[NAME, PASSWORD, BUTTON]
        } else {
            &[PASSWORD, BUTTON]
        };
        let now = if self.shutdown_focus {
            BUTTON
        } else if self.password {
            PASSWORD
        } else {
            NAME
        };
        let i = order.iter().position(|&f| f == now).unwrap_or(0);
        let n = order.len();
        let next = order[if back { (i + n - 1) % n } else { (i + 1) % n }];
        self.shutdown_focus = next == BUTTON;
        if next != BUTTON {
            self.password = next == PASSWORD;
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
            // Whoever comes back may not be the administrator who gave the password: their
            // say in this shutdown goes with the box.
            Phase::PowerWaiting | Phase::PowerForce => {
                self.next = Some(Kind::Abort);
                self.enter(Phase::PowerCancelling);
            }
            Phase::PowerGoing => self.power_left = true,
            // The Shut down… box goes with anything that interrupts the form; a late answer
            // to it finds another phase and counts for nothing in the form.
            Phase::Power | Phase::PowerChecking | Phase::PowerRefused | Phase::PowerUnavailable => {
                self.enter(Phase::Entry)
            }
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
        if matches!(
            self.phase,
            Phase::Waiting | Phase::ForceConfirm | Phase::PowerWaiting | Phase::PowerForce
        ) {
            match (self.phase, code) {
                (Phase::PowerWaiting, usage::ESCAPE) => {
                    self.next = Some(Kind::Abort);
                    self.enter(Phase::PowerCancelling)
                }
                (Phase::PowerWaiting, 0x09) if held == 0 => self.enter(Phase::PowerForce),
                (Phase::PowerForce, usage::ESCAPE) => self.enter(Phase::PowerWaiting),
                (Phase::PowerForce, usage::ENTER | usage::KP_ENTER) if held == 0 => {
                    self.next = Some(Kind::Force);
                    self.enter(Phase::PowerGoing)
                }
                (Phase::Waiting, usage::ESCAPE) => {
                    self.next = Some(Kind::Abort);
                    self.enter(Phase::Ending);
                    self.called_off = true;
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
        if self.phase.power_entry() {
            self.power_key(code, held, now);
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
            usage::TAB => self.tab(held & mods::SHIFT != 0),
            usage::ENTER | usage::KP_ENTER if self.shutdown_focus => self.open_power(now),
            _ if self.shutdown_focus => {}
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
        self.drop_review();
        self.cancel_desktop_boxes();
        self.gate = Some(Gate::new());
        self.reset_desktop();
    }
    pub fn protected(&self) -> bool {
        self.gate.as_ref().is_some_and(|g| g.phase != Phase::Open)
    }
    /// Whether a form is in front that takes no key yet: it is not painted, or `logind` has
    /// not answered.
    pub(super) fn form_waits(&self) -> bool {
        self.front == DESKTOP
            && self.protected()
            && self.gate.as_ref().is_some_and(|g| !g.takes_keys())
    }
    pub(super) fn desktop_ticket(&self, ticket: &[u8; 16]) -> bool {
        *ticket != [0; 16] && self.gate.as_ref().is_some_and(|g| &g.ticket == ticket)
    }
    pub fn login_user(&self) -> Option<&str> {
        self.gate.as_ref()?.user.as_deref()
    }
    /// Since when the form can be seen.
    pub(super) fn form_since(&self) -> Option<u64> {
        self.gate.as_ref()?.visible_since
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
        if protected {
            // What is typed on would be the end of a password without its beginning.
            self.form_came();
        }
        if protected && !self.protected() {
            self.switch_form();
            if self.front == DESKTOP {
                self.gone_by_itself();
            }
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
            trial_boot: g.trial_boot,
            pointer: g.pointer,
            held: g.held,
            shutdown_focus: g.shutdown_focus,
            power: g.phase.is_power().then(|| PowerForm {
                admin: &g.admin,
                on_admin: g.on_admin,
                restart: g.restart,
            }),
        })
    }
    /// Whether the Shut down… box is up (phase 9.11 K1c): on F6 it shows `■ admin` and the
    /// red rim, as the admin box does (A7).
    pub fn power_box(&self) -> bool {
        self.gate.as_ref().is_some_and(|g| g.phase.is_power())
    }
    /// The Shut down… box's answer, once, for the power route: its `txid` and the length of
    /// the [`Ask`] encoded into `buf` (the fixed action, the typed name, the password). The password is
    /// cleared from the form once encoded, whatever the outcome.
    pub fn power_message(&mut self, buf: &mut [u8]) -> Option<(u32, Result<usize, Status>)> {
        let g = self.gate.as_mut()?;
        if !std::mem::take(&mut g.power_next) {
            return None;
        }
        let ask = Ask {
            action: if g.restart {
                ACTION_REBOOT
            } else {
                ACTION_POWER_OFF
            },
            name: &g.admin,
            password: g.secret.as_bytes(),
        };
        let txid = g.power_serial;
        let result = ask
            .encode(buf)
            .and_then(|n| sumi_proto::header::set_txid(&mut buf[..n], txid).map(|()| n));
        g.secret.zeroize();
        Some((txid, result))
    }
    /// `privd`'s answer to the Shut down… box's ask `txid`, at `now`: `OK` (going),
    /// `ACCESS_DENIED` (the one error), anything else (unavailable). An answer to anything but
    /// the ask waiting changes nothing. After a refusal or an unavailable answer the box stays
    /// up for another try, and closes (name and password cleared) after the form's idle time
    /// with no key. Whether the form changed.
    pub fn power_reply(&mut self, txid: u32, status: Status, now: u64) -> bool {
        let Some(g) = self.gate.as_mut() else {
            return false;
        };
        if g.phase != Phase::PowerChecking || txid != g.power_serial {
            return false;
        }
        g.enter(match status {
            // `init`'s cancel can overtake `privd`'s answer.
            sumi_proto::OK if g.power_cancelled => Phase::PowerUnavailable,
            sumi_proto::OK => Phase::PowerGoing,
            sumi_proto::screen::power::DENIED => Phase::PowerRefused,
            _ => Phase::PowerUnavailable,
        });
        if g.phase != Phase::PowerGoing {
            g.until = Some(now.saturating_add(IDLE));
        }
        true
    }
    /// `init` scheduled a power off or a restart, or `cancelled` it, at `now`. A cancelled
    /// one no longer holds the box: it closes after the form's idle time, as after a refusal.
    pub fn power_notice(&mut self, cancelled: bool, now: u64) {
        let Some(g) = self.gate.as_mut() else { return };
        g.power_cancelled = cancelled;
        if cancelled
            && matches!(
                g.phase,
                Phase::PowerGoing | Phase::PowerWaiting | Phase::PowerForce
            )
        {
            g.enter(Phase::PowerUnavailable);
            g.until = Some(now.saturating_add(IDLE));
            self.form_came();
        }
    }
    /// The power route went at `now` (`privd` ended): an ask waiting for its answer is
    /// unavailable (the box then closes after the form's idle time, as after a refusal).
    pub fn power_route_lost(&mut self, now: u64) {
        if let Some(g) = self.gate.as_mut()
            && g.phase == Phase::PowerChecking
        {
            g.enter(Phase::PowerUnavailable);
            g.until = Some(now.saturating_add(IDLE));
        }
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
                // `logind` ended the wait: from here on the box closes as after a refusal.
                if phase == Phase::PowerUnavailable && g.until.is_none() {
                    g.until = Some(now.saturating_add(IDLE));
                }
            }
            g.armed = true;
            return true;
        }
        false
    }
    /// The form is on the screen, and the person has read it.
    #[cfg(test)]
    pub fn login_painted(&mut self) {
        if let Some(phase) = self.form().map(|f| f.phase) {
            self.login_drawn();
            self.login_displayed(phase, 0);
            self.has_been_read();
        }
    }
    pub(super) fn lock_output(&mut self) {
        if let Some(g) = self.gate.as_mut()
            && g.user.is_some()
            && !matches!(
                g.phase,
                Phase::Entry | Phase::Checking | Phase::Refused | Phase::Offline
            )
            && !g.phase.is_power()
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
        let feels = self.box_feels(e.time_ns);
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
        // The form's own geometry (phase 9.11 K1): the fields, the default button and, in
        // the slot the layout left (decision 1), Shut down… (K1c). The layout moved to the
        // bar (F8 only).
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
        } else if inside(crate::login::SHUTDOWN_BUTTON) {
            Some(3)
        } else {
            None
        };
        g.dirty = true;
        match (e.kind, e.code, e.value) {
            (input::BUTTON, 1, 1) => {
                g.held = true;
                g.pressed = hit.filter(|_| feels)
            }
            (input::BUTTON, 1, 0) => {
                g.held = false;
                if g.pressed.take() == hit {
                    match hit {
                        Some(0) => {
                            g.shutdown_focus = false;
                            g.password = false
                        }
                        Some(1) => {
                            g.shutdown_focus = false;
                            g.password = true
                        }
                        Some(2) => {
                            g.shutdown_focus = false;
                            g.password = true;
                            g.key(usage::ENTER, 0, e.time_ns);
                        }
                        Some(3) => {
                            g.open_power(e.time_ns);
                            self.unread = false;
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
    /// `quiet`: there was a pause before this key.
    pub(super) fn login_key(&mut self, e: &InputEvent, quiet: bool) -> bool {
        if self.front != DESKTOP {
            return false;
        }
        let hears = self.protected() && self.box_hears(e.time_ns, quiet);
        let held = self.mods.bits();
        let Some(g) = self.gate.as_mut() else {
            return false;
        };
        if g.phase != Phase::Open && g.visible_since.is_some_and(|t| e.time_ns <= t) {
            self.missed(e.code);
            return true;
        }
        let previous = g.phase;
        let hears = hears && g.takes_keys();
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
        } else if matches!(previous, Phase::Link | Phase::LinkFailed) && hears && held == 0 {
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
        } else if hears {
            g.key(e.code, held, e.time_ns);
        } else {
            // The answer can open the desktop at any moment.
            self.missed(e.code);
            return true;
        }
        if previous != g.phase
            && matches!(
                g.phase,
                Phase::Confirm | Phase::Link | Phase::Locking | Phase::Ending | Phase::Open
            )
        {
            self.switch_form();
        }
        if previous == Phase::Open {
            // These keys mean nothing else, so the person waits for the form. The boxes that
            // went away for it came by themselves, one after the other.
            self.unread = false;
        }
        true
    }
    // Both brokers and keyboard shortcuts can change the protected form.
    // Once hidden, an armed approval must never accept another keystroke.
    fn switch_form(&mut self) {
        if self.front == DESKTOP {
            self.hide_private_input();
        }
        self.drop_review();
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
        let mut alone = false;
        // The answer to what the person did in this form is no new one.
        let answer = matches!(
            (g.phase, m.kind),
            (Phase::Checking | Phase::PowerCancelling, Kind::Refused)
                | (Phase::Linking, Kind::Linked | Kind::Refused)
                | (Phase::Locking, Kind::Locked)
        );
        match (g.phase, m.kind) {
            // Only the initial handshake can mark this boot. A
            // reconnect creates a fresh Gate, clearing any stale signal.
            (Phase::Offline, Kind::Ready | Kind::TrialReady) => {
                g.trial_boot = m.kind == Kind::TrialReady;
                g.enter(Phase::Entry);
            }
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
            // The same, for a request that crossed with it. The lock is due when it is over.
            (Phase::Locking, Kind::Shutdown) => {
                g.lock_required = true;
                g.lock_asked = true;
                g.enter(Phase::Ending);
            }
            (Phase::Linking, Kind::Shutdown) => g.enter(Phase::Ending),
            (Phase::Linking, Kind::RequestLock) => g.lock_required = true,
            (Phase::Ending, Kind::RequestLock) => {
                g.lock_required = true;
                g.lock_asked = true;
            }
            (Phase::Waiting | Phase::ForceConfirm, Kind::RequestLock) => {
                g.lock_required = true;
                g.lock_asked = true;
                g.next = Some(Kind::Abort);
                g.enter(Phase::Ending);
            }
            (Phase::Ending, Kind::Waiting) if g.lock_asked => g.next = Some(Kind::Abort),
            (Phase::Ending, Kind::Waiting) => g.enter(Phase::Waiting),
            (Phase::Waiting | Phase::ForceConfirm | Phase::Ending, Kind::Refused) => {
                alone = !g.called_off;
                g.enter(Phase::Open)
            }
            // The administrator who just gave their password on the lock screen may force the
            // locked session to end.
            (Phase::PowerGoing, Kind::Waiting) if g.power_left => {
                g.next = Some(Kind::Abort);
                g.enter(Phase::PowerCancelling);
            }
            (Phase::PowerGoing, Kind::Waiting) => g.enter(Phase::PowerWaiting),
            // Nobody here answered for this shutdown (a schedule came due): call it off
            // rather than lose the absent user's work.
            (
                Phase::Entry
                | Phase::Refused
                | Phase::Power
                | Phase::PowerRefused
                | Phase::PowerUnavailable,
                Kind::Waiting,
            ) if g.user.is_some() => {
                g.next = Some(Kind::Abort);
                g.enter(Phase::Entry);
            }
            (Phase::Checking | Phase::PowerChecking, Kind::Waiting) if g.user.is_some() => {
                g.next = Some(Kind::Abort);
                return Ok(true);
            }
            (Phase::PowerGoing | Phase::PowerWaiting | Phase::PowerForce, Kind::Refused) => {
                g.enter(Phase::PowerUnavailable)
            }
            (Phase::PowerCancelling, Kind::Refused) => g.enter(Phase::Entry),
            // The locked session ended for the shutdown: no login form while the machine
            // goes down.
            (
                Phase::PowerGoing
                | Phase::PowerWaiting
                | Phase::PowerForce
                | Phase::PowerCancelling,
                Kind::Ended,
            ) if !g.power_cancelled => {
                g.lock_required = false;
                g.ticket = [0; 16];
                g.user = None;
                g.enter(Phase::PowerGoing);
            }
            (Phase::Locking, Kind::Locked) => {
                g.lock_required = false;
                g.lock_asked = false;
                g.enter(Phase::Entry);
            }
            (_, Kind::Ended) => {
                g.lock_required = false;
                g.lock_asked = false;
                g.ticket = [0; 16];
                g.user = None;
                g.enter(Phase::Entry);
            }
            _ => return Ok(false),
        }
        if !answer {
            self.form_came();
        }
        self.switch_form();
        if alone && self.front == DESKTOP {
            self.gone_by_itself();
        }
        Ok(true)
    }
}
