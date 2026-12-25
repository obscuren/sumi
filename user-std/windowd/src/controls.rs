//! A pick consumes one physical click. The observer never receives the
//! raw button, pointer path or an unfiltered target.
use crate::{Action, Desk, Grab, Routing, Scene, observe::Grants};
use sumi_proto::{
    BUSY, Status, UNAVAILABLE,
    screen::{ScreenInput, mods},
    window::{AttachedDesktop, BUTTON, KEY, MOTION, desktop::*},
};
mod temporary;
#[derive(Default)]
pub(super) struct Controls {
    active: Option<temporary::Active>,
    pick: Option<(u64, u8)>,
    pub answers: std::collections::BTreeMap<u64, (u8, Option<u64>)>,
    chords: std::collections::BTreeMap<(u16, u16), (u64, u64)>,
    /// Keys that wait for the window the keyboard chose.
    pub kept: Option<crate::kept::Kept>,
    /// A key that was pressed before this time is for nobody: it was for a wait that has
    /// failed since, or is from before the person's last choice. 0: there is no such time.
    pub failed_at: u64,
    pub pause: crate::pause::Pause,
    #[cfg(feature = "desktop-tests")]
    pub why: Option<&'static str>,
    /// The time of this turn of the loop.
    pub now: u64,
    /// Who had the keys when `follow` looked last (owner.rs).
    pub owner: Option<crate::owner::Owner>,
    /// They came to that window without a choice of the person, and no frame has
    /// shown it in front since.
    pub unseen: bool,
    /// It opened or came to the front, and did not only get them back.
    pub came: bool,
    /// When a frame showed it. What was pressed before that was for another window.
    pub seen_at: u64,
    /// The chooser, after the person closed it or chose something in it, or the bar,
    /// after the person closed its menu or chose something there that starts no program.
    /// It goes in a moment. One that goes without this did so by itself.
    pub closed: Option<u64>,
    /// What the switcher has still to answer, oldest first.
    pub choices: Vec<crate::kept::Choice>,
    /// Super+Space, while it is the person's last choice.
    pub hold: Option<crate::start::Hold>,
    /// Since `keep_hold` looked last: a button went down, and the launcher was
    /// told of this key.
    pub clicked: bool,
    pub began: Option<u16>,
    /// Somebody has the place of the sheet, and has said that the screen is locked.
    pub leased: bool,
    pub locked: bool,
}
impl Desk {
    pub fn start_pick(&mut self, owner: u64, fields: u8) -> Result<(), Status> {
        if self.controls.active.is_some()
            || self.suspended
            || self.menu_open()
            || self.controls.pick.is_some()
            || self.controls.answers.contains_key(&owner)
            || !matches!(self.grab, Grab::None)
            || self.pointer.capture.is_some()
            || self.pointer.mode != 0
        {
            return Err(BUSY);
        }
        self.scene.as_mut().ok_or(UNAVAILABLE)?.picking = true;
        self.controls.pick = Some((owner, fields));
        Ok(())
    }
    pub fn cancel_pick(&mut self, owner: u64) -> Result<(), Status> {
        if self.controls.pick.is_none_or(|(id, _)| id != owner) {
            return Err(UNAVAILABLE);
        }
        self.end_pick();
        Ok(())
    }
    pub(super) fn end_pick(&mut self) {
        if let Some((id, f)) = self.controls.pick.take() {
            self.controls.answers.insert(id, (f, None));
        }
        if let Some(scene) = self.scene.as_mut() {
            scene.picking = false;
        }
    }
    pub fn unregister_controls(&mut self, id: u64) {
        let _ = self.cancel_pick(id);
        self.controls.answers.remove(&id);
        self.controls.unbind(id);
    }
    pub fn bind_key(&mut self, id: u64, rights: Grants, q: &Hotkey) -> Result<(), Status> {
        let pair = (q.key, q.mods);
        let extension =
            (4..=29).contains(&q.key) && q.key != 9 && q.mods == mods::SUPER | mods::SHIFT;
        let shell = matches!(q.key, chooser::TAB | chooser::SPACE)
            && q.mods == mods::SUPER
            && rights.role(OVERLAY)
            && matches!(q.action, 0 | chooser::BEGIN);
        let sheet = pair == (chooser::SPACE, mods::SUPER)
            && rights.role(SHEET)
            && self.spaces.sheet_id() == Some(id)
            && matches!(q.action, 0 | chooser::BEGIN);
        if !sheet && (rights.hotkey != Some(pair) || !(extension || shell)) {
            return Err(UNAVAILABLE);
        }
        if self
            .controls
            .chords
            .get(&pair)
            .is_some_and(|(owner, _)| *owner != id)
        {
            return Err(BUSY);
        }
        if q.action == 0 {
            self.controls.chords.remove(&pair);
            self.controls.drop_owner(id);
        } else {
            self.controls.chords.insert(pair, (id, q.action));
        }
        Ok(())
    }
    /// A client has fewer rights now. The key of the sheet comes with its place.
    pub fn keep_keys(&mut self, id: u64, rights: Grants) {
        if rights.hotkey.is_none() && !rights.role(SHEET) {
            self.controls.unbind(id);
        }
    }
}
impl Controls {
    pub fn unbind(&mut self, id: u64) {
        self.drop_owner(id);
        self.chords.retain(|_, (owner, _)| *owner != id);
    }
    /// Who has bound Super+Space.
    pub fn starter(&self) -> Option<u64> {
        let &(owner, _) = self.chords.get(&(chooser::SPACE, mods::SUPER))?;
        Some(owner)
    }
    pub fn picking(&self) -> bool {
        self.pick.is_some()
    }
    pub fn shortcut(&self, e: &ScreenInput) -> Option<(u64, Routing)> {
        if e.kind != KEY || e.value != 1 || e.mods == mods::SUPER {
            return None;
        }
        let &(owner, action) = self.chords.get(&(e.code, e.mods))?;
        Some((
            owner,
            Routing {
                geometry: None,
                actions: vec![Action::Shortcut(action)],
            },
        ))
    }
    pub fn intercept(&mut self, s: &mut Scene, l: &AttachedDesktop, e: &ScreenInput) -> bool {
        let Some((owner, fields)) = self.pick else {
            return false;
        };
        let selected = match (e.kind, e.code, e.value) {
            (KEY, 0x29, 1) | (BUTTON, 2 | 3, 1) => None,
            (BUTTON, 1, 1) => s
                .layers
                .iter()
                .rev()
                .find(|w| w.image.geometry.pick(s.x, s.y, false) != crate::state::Hit::Desk)
                .map(|w| w.image.geometry.owner(w.image.surface)),
            (MOTION, 0, dx) => {
                s.x = s.x.saturating_add_signed(dx).min(l.width - 1);
                return true;
            }
            (MOTION, 1, dy) => {
                s.y = s.y.saturating_add_signed(dy).min(l.height - 1);
                return true;
            }
            (MOTION | BUTTON, _, _) => return true,
            _ => return false,
        };
        self.answers.insert(owner, (fields, selected));
        self.pick = None;
        s.picking = false;
        true
    }
}
