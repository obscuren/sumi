//! Keys typed while the keyboard moves the focus to another window. The
//! shell's switcher answers a moment after Super is up, and a covered window
//! takes no input before a frame has shown it. A key pressed in between is
//! meant for the new window, so it waits here for that window.
//!
//! The same holds after the person closed the window in front with the
//! keyboard, for the keys pressed once it is gone. Nobody tells windowd that a
//! program refuses to close, or asks first. So the close counts for two seconds
//! from its key, and the wait ends with them. While the window is still there,
//! the next press of any key or button ends it as well: whoever types on in
//! that window has not chosen the one behind it. A window that goes by itself
//! leaves the next one nothing, and neither does a program that ends without
//! giving its window back, so a crash after the close key is no close.
//!
//! The person's last choice wins. A button press, the start of the launcher
//! or a shortcut that picks a window or a desktop ends the wait: the keys that
//! waited are dropped, and the switcher's answer to the older choice is
//! refused. Only a shortcut that leaves in front the very window the keys wait
//! for changes nothing. Another Super+Tab drops them when its choice is made,
//! not when Tab goes down, and the keys after it wait for its own answer.
//!
//! The 65th key drops all of them. So do two seconds since the choice, a
//! refused switch, the end of the switcher before its answer, the loss of the
//! new window or of its focus, and a new seat epoch: what is typed around a
//! lock screen or an admin box is not theirs.
//!
//! The protocol does not number the answers. They are counted, and a choice
//! that has no answer after two seconds is forgotten at the next choice. If
//! its answer still comes then, it is taken for the answer to that next one.
//! The next choice's own answer then has nothing to be checked against, and is
//! carried out even if the person has overruled that choice.
use super::{controls::Controls, *};
use crate::observe::Grants;
use sumi_proto::{
    screen::ScreenInput,
    window::desktop::{ACTIVATE, Manage},
};

/// Presses and repeats. Each press can add one release.
const MAX_KEYS: usize = 64;
const LIMIT_NS: u64 = 2_000_000_000;

/// A choice that the switcher has still to answer. It answers in order.
pub(super) struct Choice {
    owner: u64,
    until: u64,
    /// The person chose something else since.
    overruled: bool,
}
/// The person closed this window with the keyboard. It may still be there.
pub(super) struct Closing {
    pub id: u64,
    /// The time of the key.
    pub at: u64,
}
/// Why a surface goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gone {
    /// Its program gave it back.
    Destroyed,
    /// windowd took it away, as the person asked: Detach, or a popup dismissed.
    Dismissed,
    /// Its program ended, broke a rule or was ended. The person did not do that,
    /// even if it comes right after a close key.
    Lost,
}
impl Gone {
    pub fn of(destroyed: bool, dismissed: bool) -> Self {
        match (destroyed, dismissed) {
            (true, _) => Self::Destroyed,
            (_, true) => Self::Dismissed,
            _ => Self::Lost,
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Goal {
    /// The window that this switcher's last answer will name.
    Answer(u64),
    Window(u64),
}
pub(super) struct Kept {
    goal: Goal,
    until: u64,
    /// Older presses were for the window that is gone.
    from: u64,
    events: Vec<ScreenInput>,
    /// Keys whose press waits here and whose release has not come yet.
    held: [u64; 4],
    keys: usize,
}
impl Kept {
    fn new(goal: Goal, now: u64) -> Self {
        Self {
            goal,
            until: now.saturating_add(LIMIT_NS),
            from: 0,
            events: Vec::new(),
            held: [0; 4],
            keys: 0,
        }
    }
}

impl Controls {
    /// The switcher was told to activate its choice.
    pub(super) fn keep_for_switcher(&mut self, owner: u64, now: u64) {
        let until = now.saturating_add(LIMIT_NS);
        self.choices.retain(|c| now < c.until);
        self.choices.push(Choice {
            owner,
            until,
            overruled: false,
        });
        self.kept = Some(Kept::new(Goal::Answer(owner), now));
    }
    /// A shortcut gave the focus to this window, which is not on screen yet.
    /// None ends an earlier wait.
    pub(super) fn keep_for(&mut self, window: Option<u64>, now: u64) {
        self.kept = window.map(|id| Kept::new(Goal::Window(id), now));
    }
    /// The person chose something else. The answers that are due stay counted,
    /// so that none of them is taken for the answer to a later choice.
    pub(super) fn overrule(&mut self) {
        self.kept = None;
        self.closing = None;
        self.overrule_choices();
    }
    /// A shortcut picked a window or a desktop. If that left the focus where
    /// it was, keys that wait for the window in front still belong to it.
    pub(super) fn overrule_choices(&mut self) {
        for c in &mut self.choices {
            c.overruled = true;
        }
        self.kept.take_if(|k| matches!(k.goal, Goal::Answer(_)));
    }
    /// The switcher is gone, so it will not answer.
    pub(super) fn abandon_choices(&mut self, id: u64) {
        self.choices.retain(|c| c.owner != id);
        self.kept.take_if(|k| k.goal == Goal::Answer(id));
    }
    /// Whether this key waits, or is dropped with those that waited. `held`
    /// has the keys that are down in the window in front.
    pub(super) fn keep(&mut self, e: &ScreenInput, front: Option<u64>, held: &[u64; 4]) -> bool {
        let Some(kept) = &mut self.kept else {
            return false;
        };
        if e.time_ns >= kept.until || matches!(kept.goal, Goal::Window(id) if front != Some(id)) {
            self.kept = None;
            return false;
        }
        if e.value == 1 && e.time_ns < kept.from {
            // As if it had come in time: it ends the wait.
            self.kept = None;
            return true;
        }
        let (i, bit) = (e.code as usize / 64, 1u64 << (e.code % 64));
        let Some(word) = kept.held.get_mut(i) else {
            return true;
        };
        let waits = *word & bit != 0;
        match e.value {
            0 if waits => {
                *word &= !bit;
                kept.events.push(*e);
            }
            // The window that saw the press gets the release.
            0 => return held[i] & bit == 0,
            2 if !waits => (),
            _ => {
                // Past the limit nothing is kept until the switch is over:
                // text with a hole in it is worse than no text.
                kept.keys = kept.keys.saturating_add(1);
                if kept.keys > MAX_KEYS {
                    kept.held = [0; 4];
                    kept.events.clear();
                } else {
                    *word |= bit;
                    kept.events.push(*e);
                }
            }
        }
        true
    }
    /// An open menu takes the releases, so they are due now.
    pub(super) fn release_kept(&mut self, e: &ScreenInput) {
        let Some(kept) = &mut self.kept else {
            return;
        };
        for code in 0..256u16 {
            if kept.held[code as usize / 64] & 1 << (code % 64) != 0 {
                kept.events.push(ScreenInput {
                    time_ns: e.time_ns,
                    kind: sumi_proto::input::KEY,
                    code,
                    value: 0,
                    mods: 0,
                });
            }
        }
        kept.held = [0; 4];
    }
}

impl Desk {
    /// When keys that still wait are dropped.
    pub fn kept_deadline(&self) -> u64 {
        self.controls.kept.as_ref().map_or(u64::MAX, |k| k.until)
    }
    /// The keys that waited, once their window has the focus and is on screen.
    /// Call this after the clients have heard of a new focus.
    pub fn take_kept(&mut self, now: u64) -> Option<(u64, Routing)> {
        self.check_closing(now);
        let kept = self.controls.kept.as_ref()?;
        let expired = now >= kept.until;
        let window = match kept.goal {
            Goal::Window(id) => Some(id),
            Goal::Answer(_) => None,
        };
        if expired || window.is_some_and(|id| !self.focused(id)) {
            self.controls.kept = None;
            return None;
        }
        let id = window.filter(|&id| self.shown_to_user(id))?;
        let kept = self.controls.kept.take()?;
        // Later repeats and releases follow their presses.
        for (word, kept) in self.held.iter_mut().zip(kept.held) {
            *word |= kept;
        }
        let mut route = Routing::default();
        for e in &kept.events {
            route.send(e, None);
        }
        (!route.actions.is_empty()).then_some((id, route))
    }
    /// The client of this surface was let go at `at`, a moment ago. If the
    /// person closed it with the keyboard, and it went for that, the keys from
    /// then on wait for the window that gets the focus. None of them can have
    /// reached the old one, as nothing is sent to a client that was let go.
    pub fn retire_surface(&mut self, id: u64, why: Gone, at: u64) {
        self.check_closing(at);
        let closed = self.controls.closing.take_if(|c| c.id == id);
        self.remove_surface(id);
        let Some(closed) = closed.filter(|_| why != Gone::Lost) else {
            return;
        };
        // The switcher's answer names the window, as without the close.
        let kept = self.controls.kept.as_ref();
        if kept.is_some_and(|k| matches!(k.goal, Goal::Answer(_))) {
            return;
        }
        let hidden = self.front().filter(|&id| !self.shown_to_user(id));
        self.controls.keep_for(hidden, closed.at);
        if let Some(kept) = &mut self.controls.kept {
            kept.from = at;
        }
    }
    /// A close is over after its time, or when its window loses the focus.
    fn check_closing(&mut self, now: u64) {
        let over = |c: &Closing| now >= c.at.saturating_add(LIMIT_NS) || !self.focused(c.id);
        if self.controls.closing.as_ref().is_some_and(over) {
            self.controls.closing = None;
        }
    }
    pub(super) fn shown_to_user(&self, id: u64) -> bool {
        self.presented
            .as_ref()
            .is_some_and(|s| s.layers.visible(id))
    }
    /// A client's own request. `ready` is why it is refused unseen, if it is.
    /// The switcher's says where the keys go that were typed since the
    /// choice, and a refusal is an answer too.
    pub fn manage_by(
        &mut self,
        id: u64,
        l: &AttachedDesktop,
        rights: Grants,
        generation: u64,
        q: &Manage,
        ready: Result<(), Status>,
    ) -> Result<(), Status> {
        if q.operation != ACTIVATE {
            return ready.and_then(|()| self.manage(l, rights, generation, q));
        }
        let choices = &mut self.controls.choices;
        let choice = choices.iter().position(|c| c.owner == id);
        let choice = choice.map(|i| choices.remove(i));
        let last = !choices.iter().any(|c| c.owner == id);
        let before = self.front().filter(|&id| self.focused(id));
        let held = self.held;
        let result = ready.and_then(|()| match choice {
            Some(c) if c.overruled => Err(sumi_proto::UNAVAILABLE),
            _ => self.manage(l, rights, generation, q),
        });
        let front = self.front().filter(|_| result.is_ok());
        if front.is_some() && front == before {
            // The focus did not move, so no reset releases these keys.
            self.held = held;
        }
        if last && let Some(kept) = self.controls.kept.take_if(|k| k.goal == Goal::Answer(id)) {
            self.controls.kept = front.map(|window| Kept {
                goal: Goal::Window(window),
                ..kept
            });
        }
        result
    }
}
