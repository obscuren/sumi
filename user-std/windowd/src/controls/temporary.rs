//! Temporary keyboard routing only while a broker-authorised chooser
//! is active. The server owns cancellation, including after a lost keyup.
use super::*;
use crate::keys::Choice;
use chooser::*;

#[derive(Clone, Copy)]
pub(super) struct Active {
    owner: u64,
    key: u16,
    until: u64,
    pending: bool,
    /// Whether there was a window to choose from at the start.
    any_window: bool,
    /// The person has seen it.
    seen: bool,
}
/// The launcher has two minutes to show.
const LAUNCHER_NS: u64 = 120_000_000_000;
fn notify(owner: u64, code: u64) -> (u64, Routing) {
    (
        owner,
        Routing {
            geometry: None,
            actions: vec![Action::Shortcut(code)],
        },
    )
}
impl Desk {
    /// The issuer's panel may invoke the live Super+Space binding. This
    /// does not forge a key event or create input proof. It never closes a sheet.
    pub fn request_start(&mut self, l: &AttachedDesktop, now: u64) -> Result<(), Status> {
        let owner = self.controls.starter();
        if owner.is_none() || owner != self.spaces.sheet_id() {
            return self.request_launcher(now);
        }
        self.can_request()?;
        if self.controls.locked {
            return Err(UNAVAILABLE);
        }
        self.request_sheet(l, now);
        Ok(())
    }
    fn can_request(&self) -> Result<(), Status> {
        let scene = self.scene.as_ref().ok_or(UNAVAILABLE)?;
        if self.controls.active.is_some()
            || !matches!(self.grab, Grab::None)
            || self.pointer.capture.is_some()
            || self.pointer.mode != 0
            || self.controls.picking()
            || scene.menu.is_some()
            || scene.layers.top().is_some_and(|l| {
                l.image
                    .geometry
                    .relative
                    .is_some_and(|r| r.role == sumi_proto::window::POPUP)
            })
        {
            return Err(BUSY);
        }
        Ok(())
    }
    pub fn request_launcher(&mut self, now: u64) -> Result<(), Status> {
        self.can_request()?;
        let Some(&(owner, BEGIN)) = self.controls.chords.get(&(SPACE, mods::SUPER)) else {
            return Err(UNAVAILABLE);
        };
        self.controls.open(Active {
            owner,
            key: SPACE,
            until: now.saturating_add(LAUNCHER_NS),
            pending: true,
            any_window: false,
            seen: false,
        });
        // What waited since the click on the bar is lost: the launcher shows too late.
        self.controls.began = Some(SPACE);
        self.keep_hold();
        let s = self.sight();
        self.controls.keys.launcher_comes(&s);
        Ok(())
    }
    pub fn take_launcher_begin(&mut self) -> Option<(u64, Routing)> {
        let a = self.controls.active.as_mut()?;
        core::mem::take(&mut a.pending).then(|| notify(a.owner, BEGIN))
    }

    /// The launcher has its picture on the screen.
    pub(crate) fn launcher_drew(&mut self) {
        let s = self.sight();
        if let Some(a) = &mut self.controls.active
            && (a.key, a.seen, s.in_view) == (SPACE, false, true)
            && s.owner.is_some_and(|o| o.root == a.owner)
        {
            a.seen = true;
            let since = a.until.saturating_sub(LAUNCHER_NS);
            self.controls.launcher_after = Some(s.now.saturating_sub(since));
        }
    }
    /// For the log, as [`take_sheet_shown`](Self::take_sheet_shown).
    pub fn take_launcher_shown(&mut self) -> Option<u64> {
        self.controls.launcher_after.take()
    }

    pub fn chooser_deadline(&self) -> u64 {
        self.controls.active.map_or(u64::MAX, |a| a.until)
    }
    pub fn expire_chooser(&mut self, now: u64) -> Option<(u64, Routing)> {
        let a = self.controls.active?;
        if now < a.until {
            return None;
        }
        self.controls.active = None;
        Some(notify(a.owner, CANCEL))
    }
    pub fn choosing(&self, id: u64) -> bool {
        self.controls.active.is_some_and(|a| a.owner == id)
    }
}
impl Controls {
    fn open(&mut self, a: Active) {
        self.keys.called(a.owner);
        self.active = Some(a);
    }
    /// The person ends it. The switcher never has the keys, so nobody waits for its end.
    fn close(&mut self, a: Active) {
        self.active = None;
        if a.key == SPACE {
            let (id, goes) = (a.owner, true);
            self.did.push(Did::SendAway { id, goes });
        }
    }
    pub(crate) fn chooser_id(&self) -> Option<u64> {
        self.active.map(|a| a.owner)
    }
    pub(crate) fn cancel_chooser(&mut self) {
        self.active = None;
    }
    /// The person does something else now.
    pub(crate) fn cancel_active(&mut self) -> Option<(u64, Routing)> {
        Some(notify(self.active.take()?.owner, CANCEL))
    }
    fn lose_key(&mut self, e: &ScreenInput) {
        self.keys.lose_key(e, self.now);
    }
    /// A chooser is open, or the switcher has still to say what was chosen.
    pub(crate) fn busy(&self) -> bool {
        self.active.is_some() || self.keys.awaits_answer()
    }
    pub(crate) fn drop_owner(&mut self, id: u64) {
        if self.active.is_some_and(|a| a.owner == id) {
            self.active = None;
        }
        self.keys.abandon(id, self.now);
    }
    pub(crate) fn chooser(
        &mut self,
        s: &Scene,
        e: &ScreenInput,
        can_start: bool,
        any_window: bool,
        out: &mut Vec<(u64, Routing)>,
    ) -> bool {
        if let Some(a) = self.active {
            // Only the visible launcher may receive a row selection.
            // Swallow the press here so an outside click cannot reach
            // a window underneath the chooser. Enter remains the only
            // acceptance gesture, including after a right click.
            if a.key == SPACE
                && e.kind == BUTTON
                && matches!(e.code, 1 | 2)
                && e.value == 1
                && e.mods == 0
                && let Some(layer) = s.layers.top().filter(|l| l.image.surface == a.owner)
            {
                let g = layer.image.geometry;
                if g.pick(s.x, s.y, false) == crate::state::Hit::Content {
                    let mut r = Routing::default();
                    r.send(
                        e,
                        Some((
                            s.x as i32 - g.content.x as i32,
                            s.y as i32 - g.content.y as i32,
                        )),
                    );
                    out.push((a.owner, r));
                    return true;
                }
            }
            let (action, eat) = match (e.kind, e.code, e.value) {
                (BUTTON, _, 1) => (CANCEL, true),
                (KEY, 0x28, 1) if a.key == SPACE && !self.keys.whole() => {
                    // The text before it has a hole.
                    self.lose_key(e);
                    return true;
                }
                (KEY, 0x29, 1) => (CANCEL, true),
                (KEY, 0xe3 | 0xe7, 0) if a.key == TAB && e.mods & mods::SUPER == 0 => {
                    (ACCEPT, false)
                }
                (KEY, TAB, 1) if a.key == TAB && e.mods == mods::SUPER => (ADVANCE, true),
                (KEY, 0x28, 1) if a.key == SPACE && e.mods == mods::SHIFT => {
                    (ACCEPT_TERMINAL, true)
                }
                (KEY, 0x28, 1) if a.key == SPACE && e.mods == 0 => (ACCEPT, true),
                (KEY, _, 1) if a.key == TAB => {
                    // The first letter of a line that was typed before Super was up.
                    self.lose_key(e);
                    (CANCEL, true)
                }
                (KEY, _, 1) if e.mods & mods::SUPER != 0 => (CANCEL, true),
                (KEY, _, _)
                    if a.key == SPACE
                        && s.layers.top().is_some_and(|l| l.image.surface == a.owner) =>
                {
                    return false;
                }
                (KEY, _, _) => {
                    // The launcher does not show yet.
                    self.lose_key(e);
                    return e.value != 0;
                }
                _ => return false,
            };
            if action != ADVANCE {
                self.close(a);
            }
            if a.key == SPACE && matches!(action, ACCEPT | ACCEPT_TERMINAL) {
                self.did.push(Did::Start);
            }
            // Without a window at the start the switcher has no answer.
            if action == ACCEPT && a.key == TAB && a.any_window {
                self.did.push(Did::Choose(Choice::Switcher(a.owner)));
            }
            out.push(notify(a.owner, action));
            return eat;
        }
        if !can_start
            || s.menu.is_some()
            || e.kind != KEY
            || e.mods != mods::SUPER
            || e.value != 1
            || !matches!(e.code, TAB | SPACE | 0x28)
        {
            return false;
        }
        let key = if e.code == 0x28 { SPACE } else { e.code };
        let Some(&(owner, BEGIN)) = self.chords.get(&(key, mods::SUPER)) else {
            return false;
        };
        if key == SPACE {
            self.did.push(Did::Choose(Choice::Launcher));
            self.began = Some(e.code);
        }
        if e.code == 0x28 {
            self.did.push(Did::Start);
            out.push(notify(owner, TERMINAL));
            return true;
        }
        let ttl = if key == TAB {
            10_000_000_000
        } else {
            LAUNCHER_NS
        };
        self.open(Active {
            owner,
            key,
            pending: false,
            any_window,
            seen: false,
            until: e.time_ns.saturating_add(ttl),
        });
        out.push(notify(owner, BEGIN));
        true
    }
}
