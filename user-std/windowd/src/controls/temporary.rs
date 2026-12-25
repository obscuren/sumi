//! Temporary keyboard routing only while a broker-authorised chooser
//! is active. The server owns cancellation, including after a lost keyup.
use super::*;
use chooser::*;

#[derive(Clone, Copy)]
pub(super) struct Active {
    owner: u64,
    key: u16,
    until: u64,
    pending: bool,
    /// Whether there was a window to choose from at the start.
    any_window: bool,
}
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
            until: now.saturating_add(120_000_000_000),
            pending: true,
            any_window: false,
        });
        // What waited since the click on the bar is lost: the launcher shows too late.
        self.controls.fail_bar();
        self.controls.overrule();
        self.controls.began = Some(SPACE);
        self.keep_hold();
        Ok(())
    }
    pub fn take_launcher_begin(&mut self) -> Option<(u64, Routing)> {
        let a = self.controls.active.as_mut()?;
        core::mem::take(&mut a.pending).then(|| notify(a.owner, BEGIN))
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
        self.closed.take_if(|id| *id == a.owner);
        self.active = Some(a);
    }
    /// The person ends it. If it ends in another way, `closed` does not know of it. It
    /// does not matter for the switcher, which never has the keys.
    fn close(&mut self) -> Option<Active> {
        let a = self.active.take()?;
        self.closed = Some(a.owner);
        Some(a)
    }
    /// Whether the person called this chooser. It can come when it is closed already.
    pub(crate) fn called(&self, id: u64) -> bool {
        self.active.is_some_and(|a| a.owner == id) || self.closing(id)
    }
    pub(crate) fn closing(&self, id: u64) -> bool {
        self.closed == Some(id)
    }
    /// A key goes down in a menu of the bar, which is `bar`, or a button beside it. Escape
    /// and such a click close it.
    pub(crate) fn in_menu(&mut self, bar: u64, closes: bool) {
        self.closed.take_if(|id| *id == bar);
        if closes {
            self.closed = Some(bar);
        }
        // The last key or click there started nothing.
        self.pause.started();
    }
    /// The bar has asked for something, so what was chosen in its menu starts no program.
    pub(crate) fn bar_acted(&mut self, bar: u64) {
        self.fail_bar();
        self.in_menu(bar, true);
    }
    /// A new seat epoch. Keys of the old one die with it. The switcher still
    /// answers what it was told before, so those choices stay counted.
    pub(crate) fn cancel_chooser(&mut self) {
        self.active = None;
        self.kept = None;
        self.failed_at = 0;
        self.pause.reset();
    }
    /// The person does something else now.
    pub(crate) fn cancel_active(&mut self) -> Option<(u64, Routing)> {
        Some(notify(self.close()?.owner, CANCEL))
    }
    /// A chooser is open, or the switcher has still to say what was chosen.
    pub(crate) fn busy(&self) -> bool {
        self.active.is_some() || self.awaits_answer()
    }
    pub(crate) fn drop_owner(&mut self, id: u64) {
        if self.active.is_some_and(|a| a.owner == id) {
            self.active = None;
        }
        self.abandon_choices(id);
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
                (KEY, 0x28, 1) if a.key == SPACE && self.pause.waits() => {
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
                self.close();
            }
            if a.key == SPACE && matches!(action, ACCEPT | ACCEPT_TERMINAL) {
                self.pause.start(e.time_ns, false);
            }
            // Without a window at the start the switcher has no answer.
            if action == ACCEPT && a.key == TAB && a.any_window {
                self.keep_for_switcher(a.owner, e.time_ns);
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
            self.overrule();
            self.chosen(e.time_ns);
            self.began = Some(e.code);
        }
        if e.code == 0x28 {
            self.pause.start(e.time_ns, false);
            out.push(notify(owner, TERMINAL));
            return true;
        }
        let ttl = if key == TAB {
            10_000_000_000
        } else {
            120_000_000_000
        };
        self.open(Active {
            owner,
            key,
            pending: false,
            any_window,
            until: e.time_ns.saturating_add(ttl),
        });
        out.push(notify(owner, BEGIN));
        true
    }
}
