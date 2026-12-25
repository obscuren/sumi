//! Kokoro starts with the desktop, closed, and the launcher stands in for it. What follows from what is
//! decided in `appd::starter`. Nothing here ends the session, or holds up a login.
use super::*;
use appd::starter::{Handover, Starter};

/// `windowd` has closed the connection of the sheet's place.
pub(super) const SHEET: u64 = ending::KEY - 12;
const LAUNCHER: usize = Component::Launcher as usize - Component::Panel as usize;

pub(super) struct Sheet {
    pub(super) rule: Handover,
    /// What `windowd` was told last: whether the sheet has to stay shut.
    told: Option<bool>,
}
impl Sheet {
    pub(super) fn new() -> Self {
        let programs = system::sheet().is_some_and(|app| app.rights.programs);
        Self {
            rule: Handover::new(programs),
            told: None,
        }
    }
    /// The launcher comes with the desktop, unless Kokoro is to start the programs.
    pub(super) fn at_login(&self, c: Component) -> bool {
        c != Component::Launcher || self.rule.starter() == Starter::Launcher
    }
}
impl Driver {
    /// Once in a turn: starts Kokoro if it is due, and starts or ends the launcher.
    pub(in crate::driver) fn settle_starter(&mut self) {
        let mut live = self.broker.running();
        let ready = live.any(|(i, _, ready)| ready && self.broker.sheet == Some(i));
        drop(live);
        let Some(d) = &mut self.desktop else { return };
        if ready {
            d.sheet.rule.ready();
        }
        // Not in a session that is locked or ends. One that the person started has no such place, and
        // there is only one Kokoro.
        if d.sheet.rule.due() && self.broker.check_launch().is_ok() && !self.kokoro_runs() {
            self.start_sheet();
        }
        self.tell_sheet();
        let Some(d) = &mut self.desktop else { return };
        let wanted = d.sheet.rule.starter() == Starter::Launcher;
        if wanted && d.parts[LAUNCHER].is_none() {
            // If there is no room for it, the next turn tries again.
            if let Ok(part) = self.start_component(Component::Launcher)
                && let Some(d) = &mut self.desktop
            {
                d.parts[LAUNCHER] = Some(part);
            }
        } else if !wanted && d.parts[LAUNCHER].is_some() {
            self.end_component(Component::Launcher);
        }
    }
    fn kokoro_runs(&self) -> bool {
        let mut live = self.children.values();
        live.any(|c| c.system().is_some_and(|app| app.rights.sheet))
    }
    fn start_sheet(&mut self) {
        let Some(d) = &mut self.desktop else { return };
        d.sheet.rule.started();
        d.sheet.told = None;
        if self.open_sheet().is_err() {
            self.broker.sheet = None;
            if let Some(d) = &mut self.desktop {
                d.sheet.rule.ended(clock_get());
            }
        }
    }
    fn open_sheet(&mut self) -> Result<(), Code> {
        let d = self.desktop.as_mut().ok_or(Code::Denied)?;
        let sealed = system::sheet().and_then(|app| system::find(&d.sealed, app));
        let sealed = sealed.ok_or(Code::Stale)?;
        let until = deadline_after(STARTUP);
        let ready = pinned(sealed, self.root, &self.registry, until)?;
        let to = Destination::Bundle(sealed.profile(), None);
        let now = clock_get();
        let ticket = self.broker.admit(to, Intent::Launch, now, until, None)?;
        d.panel_tickets.push(ticket.id);
        let i = ticket.instance;
        self.broker.sheet = Some(i);
        let opened = self.open_window(ready, ticket, true, until);
        let port = raw(&self.port);
        let child = self.children.get(&i).ok_or(Error::Invalid);
        let watched = opened.and_then(|_| child?.place()?.watch(port, SHEET));
        watched.map_err(|_| {
            self.children.remove(&i);
            self.broker.reject(i, Outcome::Replied(Reply::Failed));
            Code::Failed
        })
    }
    /// Says `locked` for the place of the sheet: at the lock and at the unlock. The person can pull Kokoro
    /// down also while the launcher starts the programs. What `windowd` does not hear in time is said again at the next turn.
    pub(super) fn tell_sheet(&mut self) {
        let Some(d) = &mut self.desktop else { return };
        let shut = d.locked;
        let child = self.broker.sheet.and_then(|i| self.children.get(&i));
        if let Some(Ok(place)) = child.map(ChildJob::place)
            && d.sheet.told != Some(shut)
            && place.locked(shut, deadline_after(FRONT_NS)).is_ok()
        {
            d.sheet.told = Some(shut);
        }
    }
    /// The person has asked for this instance, or one of its kind.
    pub(super) fn sheet_opened(&mut self, i: Instance) {
        if let Some(d) = self
            .desktop
            .as_mut()
            .filter(|_| self.broker.sheet == Some(i))
        {
            d.sheet.rule.opened();
        }
    }
    /// What came of the launcher's request to open this one.
    pub(in crate::driver) fn sheet_answers(&mut self, serial: u64, late: bool) {
        if let Some(i) = self.broker.sheet.filter(|i| i.serial == serial)
            && let Some(d) = &mut self.desktop
            && d.sheet.rule.late(late)
        {
            self.retire(i);
        }
    }
    /// `windowd` takes the place from a program that draws nothing for 3 s, and from one that is gone.
    pub(super) fn sheet_event(&mut self) {
        let Some(i) = self.broker.sheet else { return };
        let Some(child) = self.children.get(&i) else {
            return;
        };
        // What comes from the place of an earlier one is not for this one.
        if !child.place().is_ok_and(Lease::lost) {
            return;
        }
        if child.alive() {
            self.sheet_hangs(i);
        }
        self.retire(i);
    }
    /// It is ended because it does not answer.
    pub(in crate::driver) fn sheet_hangs(&mut self, i: Instance) {
        if let Some(d) = self
            .desktop
            .as_mut()
            .filter(|_| self.broker.sheet == Some(i))
        {
            d.sheet.rule.hangs();
        }
    }
    pub(in crate::driver) fn sheet_ended(&mut self, i: Instance) {
        if let Some(d) = self
            .desktop
            .as_mut()
            .filter(|_| self.broker.sheet == Some(i))
        {
            self.broker.sheet = None;
            d.sheet.rule.ended(clock_get());
        }
    }
    /// Before the session asks its programs whether it may end.
    pub(in crate::driver) fn put_sheet_away(&mut self) {
        if let Some(d) = &mut self.desktop
            && d.sheet.rule.put_away()
            && let Some(i) = self.broker.sheet.take()
        {
            self.retire(i);
        }
    }
    /// Whether this one waits for its first use. Then it is no running app for the person.
    pub(in crate::driver) fn sheet_waits(&self, i: Instance) -> bool {
        let d = self
            .desktop
            .as_ref()
            .filter(|_| self.broker.sheet == Some(i));
        d.is_some_and(|d| d.sheet.rule.idle())
    }
}
