//! What a person still types for a [`Password`] that no longer has the keys. The app takes it away, and
//! the focus goes to a field in which everybody can read. Or it opens a dialog, where a Space or a Return
//! presses a button. The person looks at the keyboard and types on. So these keys go nowhere until they
//! have gone somewhere themselves, or have pressed no key for a while.
//!
//! All rules are here, and the table of them is in `docs/internals/kami/rows-and-clicks.md`.
use super::*;
use sumi_window::{hold::LOOK_NS, strip::Seen};

/// How long nobody presses a key before one counts again, if the password is gone. Some people look for
/// each key, and in a field everybody could read what they type.
const GONE_NS: u64 = 2_000_000_000;

/// For which password the person types, and what has the keys instead of it.
#[derive(Default)]
pub(crate) struct Hands {
    /// The password for which they type. It is there, and they have not left it themselves.
    secret: Option<Id>,
    /// It took their Return, so they are done with it until they press another key or go into it again.
    done: Option<Id>,
    /// That Return can still be down, and its repeats do nothing.
    held: bool,
    away: Option<Away>,
    /// When the last key was pressed, also Shift or another modifier.
    last_key: u64,
}
/// Something else has the keys, and the person has not gone there. If the password is there and no dialog
/// is over it, the app has asked for the focus. Then the keys go there. Else they go nowhere.
struct Away {
    /// The dialog that is open over the password, or that opened after it was gone.
    dialog: Option<Id>,
    gone: bool,
    /// The first picture in which it is so.
    seen: Seen,
    /// The pause was over when a modifier was pressed. That is a key too, but it does nothing, so the
    /// next one counts.
    rested: bool,
}
impl Away {
    fn holds(&self) -> bool {
        self.dialog.is_some() || self.gone
    }
    /// Whether that picture has been on the screen for so long.
    fn shown_for(&self, time: u64, now: u64) -> bool {
        let since = self.seen.since();
        since.is_some_and(|at| now >= at.saturating_add(time))
    }
}
/// The password that gets the letters now: it has the focus, or a text or an area has it, and the
/// password had it before that.
fn gets_letters(tree: &Tree, controls: &Controls) -> Option<Id> {
    let kind = |id| controls.views.get(&id).map(|v| v.kind);
    let beside = |on| matches!(kind(on), Some(Kind::Paragraph | Kind::Scroll));
    let id = tree.last_typed()?;
    // One behind a dialog is not active.
    let secret = kind(id) == Some(Kind::Secret) && tree.active(id);
    let here = tree.focused().is_none_or(|on| on == id || beside(on));
    (secret && here).then_some(id)
}
impl Hands {
    /// Before a layout: notes for which password the person types. It does not change when Kami or the
    /// app moves the focus, as nobody has left the password by that.
    pub(crate) fn before(&mut self, tree: &Tree, controls: &Controls) {
        self.secret = self.types_for(tree, controls).or(self.secret)
    }
    fn types_for(&self, tree: &Tree, controls: &Controls) -> Option<Id> {
        gets_letters(tree, controls).filter(|id| self.done != Some(*id))
    }
    /// The password for which the person types, if it can take the keys. If Kami itself has to choose where
    /// they go, it chooses this one, as the person has not left it.
    pub(crate) fn password(&self, tree: &Tree) -> Option<Id> {
        self.secret.filter(|id| tree.active(*id))
    }
    /// After it. `asked` is the element for which the app has just asked for the focus, and `opened` says
    /// that there is a new dialog.
    pub(crate) fn after(
        &mut self,
        tree: &Tree,
        controls: &Controls,
        asked: Option<Id>,
        opened: bool,
    ) {
        let was = self.away.take();
        if self.secret.is_none() && !was.as_ref().is_some_and(Away::holds) {
            return;
        }
        let there = |id: &Id| controls.views.contains_key(id);
        let active = self.password(tree).is_some();
        let behind =
            !active && controls.dialog.is_some() && self.secret.as_ref().is_some_and(there);
        if !active && !behind {
            // The dialog can have a password of its own.
            self.secret = self.types_for(tree, controls)
        }
        let gone = self.secret.is_none();
        let dialog_before = was.as_ref().and_then(|was| was.dialog);
        let dialog = controls
            .dialog
            .filter(|id| opened || behind || dialog_before == Some(*id));
        // In a password nobody can read the letters. But a Return for the old one would send this one, if
        // it is in a dialog.
        if dialog.is_none() && gets_letters(tree, controls).is_some() {
            return;
        }
        let moved = asked.is_some() && asked == tree.focused();
        let unchanged = was.filter(|was| (was.dialog, was.gone) == (dialog, gone) && !moved);
        self.away = unchanged.or(Some(Away {
            dialog,
            gone,
            seen: Seen::Due,
            rested: false,
        }))
    }
    /// The person has gone to this element, with a click or with Tab. So they have left a password.
    pub(crate) fn chose(&mut self, tree: &Tree, controls: &Controls, id: Id) {
        let Some(v) = controls.views.get(&id) else {
            return;
        };
        let text = matches!(v.kind, Kind::Paragraph | Kind::Scroll);
        // A menu bar and a tool bar leave the focus where it is.
        let stays = text || v.bar || v.toolbar.is_some() || !tree.takes_focus(id);
        if runtime::takes_text(v) || tree.field_of(id).is_some() || !stays {
            (self.secret, self.done, self.away) = (None, None, None)
        }
    }
    /// The password that has the focus took a Return.
    pub(crate) fn return_taken(&mut self, id: Id) {
        (self.secret, self.done, self.held) = (None, Some(id), true)
    }
    /// Whether nobody has pressed a key for a while, and the person had time to see what has the keys.
    /// Without a time nobody knows.
    fn have_rested(&self, away: &Away, now: Option<u64>) -> bool {
        let quiet = if away.gone { GONE_NS } else { LOOK_NS };
        let shown = if away.holds() { quiet } else { 0 };
        let since_key = |now| now >= self.last_key.saturating_add(quiet);
        away.rested || now.is_some_and(|now| away.shown_for(shown, now) && since_key(now))
    }
    /// Whether what is typed now can still be for a password.
    pub(crate) fn are_astray(&self, now: Option<u64>) -> bool {
        let away = self.away.as_ref().filter(|away| away.holds());
        away.is_some_and(|away| !self.have_rested(away, now))
    }
    /// Whether Tab is a choice now. A dialog must have been there for a while, or it can be for what is
    /// behind it.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn may_tab(&self, now: Option<u64>) -> bool {
        let over = |away: &&Away| away.dialog.is_some();
        let shown = |away: &Away| now.is_some_and(|now| away.shown_for(LOOK_NS, now));
        self.away.as_ref().filter(over).is_none_or(shown)
    }
    /// Shift or another modifier is pressed, or repeats as it is held. It ends nothing, but whoever
    /// presses it has not stopped typing.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn modifier_pressed(&mut self, now: u64) {
        let rested = |away: &Away| self.have_rested(away, Some(now));
        let rested = self.away.as_ref().is_some_and(rested);
        if let Some(away) = &mut self.away {
            away.rested = rested
        }
        self.last_key = self.last_key.max(now)
    }
    /// Another key is pressed. Returns whether it goes nowhere. If it is held and `repeats`, its press may
    /// have been for the password, and a keyboard begins to repeat after about half a second.
    pub(crate) fn key_pressed(&mut self, now: Option<u64>, repeats: bool) -> bool {
        let rested = |away: &Away| self.have_rested(away, now);
        let rested = !repeats && self.away.as_ref().is_some_and(rested);
        self.last_key = self.last_key.max(now.unwrap_or(0));
        if rested {
            // They have looked up, and type for what they see.
            (self.secret, self.away) = (None, None)
        }
        if !repeats {
            (self.done, self.held) = (None, false)
        }
        self.held || self.away.as_ref().is_some_and(Away::holds)
    }
    pub(crate) fn picture_sent(&mut self) {
        if let Some(away) = &mut self.away {
            away.seen.sent()
        }
    }
    pub(crate) fn picture_ended(&mut self, shown: bool, now: u64) {
        if let Some(away) = &mut self.away {
            away.seen.ended(shown, now)
        }
    }
}
impl Scene {
    pub(crate) fn chose(&mut self, id: Id) {
        self.hands.chose(&self.tree, &self.controls, id)
    }
    pub(crate) fn is_astray(&self) -> bool {
        self.hands.are_astray(self.pressed.or(self.time))
    }
    pub(crate) fn strays(&mut self, repeats: bool) -> bool {
        self.hands.key_pressed(self.pressed.or(self.time), repeats)
    }
}
