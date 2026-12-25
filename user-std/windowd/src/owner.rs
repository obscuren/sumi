//! Who has the keys, and what that means for a line that the person is typing.
//!
//! The keys go to another window in three ways. If the person chose the window,
//! they wait for it from that moment on (kept.rs). If it belongs to the program
//! that has them already, such as its dialog, nothing is lost by it: that program
//! could read the whole line anyway. After every other change the rest of the line
//! is for nobody: a program opens a window, or the one in front goes. Then the
//! person has to pause before a key counts (pause.rs). Who has typed nothing for
//! half a second does not notice.
//!
//! A new window of another program gets the keys with its first frame. Until then
//! they stay where they are, as that is what the person sees. And whatever window
//! has them without being chosen gets no key that was pressed before a frame showed
//! it in front, also if windowd reads that key much later.
use super::*;
use crate::state::Geometry;

/// Who had the keys when windowd looked last. Its window may be gone since.
#[derive(Clone, Copy)]
pub(super) struct Owner {
    pub id: u64,
    root: u64,
    pid: Option<u64>,
}
impl Owner {
    /// Whether one program reads what is typed into both.
    fn shares(&self, other: &Self) -> bool {
        self.root == other.root || self.pid.is_some() && self.pid == other.pid
    }
}
impl Desk {
    fn owner_of(&self, id: u64, g: &Geometry) -> Owner {
        let root = g.owner(id);
        Owner {
            id,
            root,
            pid: self.owners.get(&root).map(|o| o.pid),
        }
    }
    fn owner(&self) -> Option<Owner> {
        let scene = self.scene.as_ref().filter(|s| s.focused)?;
        let top = scene.layers.top()?.image;
        Some(self.owner_of(top.surface, &top.geometry))
    }
    /// Which window of this family an application may take for the one with the keys: `main`,
    /// its `child` (0: none), or 0 for neither. `had` is what it was told last. While its
    /// next window waits for the first frame that stays, as the application is as active as
    /// before. Only `Focus` says that the old window gets no key meanwhile.
    pub fn key_in_family(&self, main: u64, child: u64, had: u64) -> u64 {
        let ours = |id: &u64| *id != 0 && (*id == main || *id == child);
        match self.keys().filter(ours) {
            Some(id) if !self.focused(id) => {
                let had = Some(had).filter(ours);
                had.filter(|&id| self.on_desktop(id)).unwrap_or(0)
            }
            key => key.unwrap_or(0),
        }
    }
    /// The bar, if this is a menu of it.
    pub(super) fn bar_of(&self, id: Option<u64>) -> Option<u64> {
        let root = self.spaces.root(id?);
        self.spaces.is_panel(root).then_some(root)
    }
    /// Whether the last frame shows this window in front.
    fn shown_in_front(&self, id: u64) -> bool {
        let front = self.presented.as_ref().and_then(|s| s.layers.top());
        front.is_some_and(|l| l.image.surface == id) && self.on_screen(id)
    }
    /// The window that keeps the keys while a new one waits for its first frame.
    pub(super) fn keeps_keys(&self, id: u64, g: &Geometry) -> Option<u64> {
        let had = self.owner()?;
        // What Super+Space or a click on the bar brings is chosen.
        let chosen = self.controls.hold.is_some() || self.awaits_bar(g);
        (g.role == 0 && !chosen && !had.shares(&self.owner_of(id, g))).then_some(had.id)
    }
    /// A frame is on the screen. A new window that it shows takes the keys.
    pub(super) fn arrive(&mut self) {
        let Some(shown) = &self.presented else { return };
        self.spaces.see(&shown.layers);
        self.shown_at = self.controls.now;
        // The newest of those that the frame shows. Another one can have been in front of
        // it, and be gone since.
        let shows = |id: &u64| shown.layers.iter().any(|l| l.image.surface == *id);
        let front = shown.layers.top().map(|l| l.image.surface);
        let coming = self.scene.as_ref().map(|s| s.layers.coming);
        let mut coming = coming.into_iter().flatten().flatten().rev().filter(shows);
        if let Some(id) = coming.next()
            && (front != Some(id) || self.on_screen(id))
        {
            // What is down is not for it. A drop that was made can still arrive.
            if let Some(id) = self.keys() {
                // This one can have the keys back before it hears that they went.
                self.note_reset(id, (self.pointer.mode, self.held != [0; 4]));
            }
            self.scene = self.scene.map(|s| s.settled_on(id));
            self.held = [0; 4];
            self.grab = Grab::None;
            self.pointer.reset();
        }
    }
    /// The display says when the frame came. windowd may hear of it much later.
    pub fn seen_at(&mut self, time: u64) {
        self.shown_at = time;
    }
    /// Call this before a key is read and in each turn. It looks at what programs
    /// did since. Answers with the window that a frame has just shown in front: it
    /// has to hear of its keys before the first of them.
    pub(super) fn follow(&mut self) -> Option<u64> {
        let new = self.owner();
        let id = new.map(|o| o.id);
        let old = std::mem::replace(&mut self.controls.owner, new);
        if id != old.map(|o| o.id) {
            let ours = new.zip(old).is_some_and(|(new, old)| {
                new.shares(&old) || self.controls.called(new.id) || self.controls.closing(old.root)
            });
            let chosen = id.is_some_and(|id| self.controls.waits_for(id))
                || new.is_some_and(|o| self.controls.holds(o.root));
            if !ours && !chosen {
                self.controls.moved_away(old.is_some());
                if let Some(old) = old {
                    // A launcher that has lost the keys to a window is over, too. It
                    // would keep them from everybody.
                    self.controls.drop_owner(old.id);
                }
            }
            // If the last window is gone, that was perhaps the launcher or a menu, and
            // what the person started has still to come.
            self.controls.came = old.is_none_or(|o| self.spaces.position(o.id).is_some());
            // Within a program they count at once if the window is in view. But one that
            // nobody saw in front cannot hand them on.
            let same = ours && !self.controls.unseen;
            let shown = id.is_some_and(|id| self.shown_to_user(id));
            self.controls.unseen = !chosen && id.is_some() && !(same && shown);
            if chosen {
                self.controls.seen_at = 0;
            }
        }
        let id = id.filter(|&id| self.controls.unseen && self.shown_in_front(id));
        if id.is_some() {
            self.controls.unseen = false;
            self.controls.seen_at = self.shown_at;
        }
        if !self.controls.unseen && std::mem::take(&mut self.controls.came) {
            self.controls.pause.started();
        }
        id.filter(|&id| self.focused(id))
    }
    /// After an event of the person. If that moved the keys, they are for the window
    /// that has them now, and wait until it shows. No program can move them in between:
    /// `follow` has looked just before the events, and windowd hears of nothing else
    /// until it has read them all. So whatever moved here, the person did: with a click,
    /// or with a shortcut that picks a window or puts one away. `edge`: the event was for
    /// the edge of the desktop, and nothing below it was clicked.
    pub(super) fn settle_choice(&mut self, e: &sumi_proto::screen::ScreenInput, edge: bool) {
        let new = self.owner();
        if new.map(|o| o.id) != self.controls.owner.map(|o| o.id) {
            self.controls.owner = new;
            (self.controls.unseen, self.controls.seen_at) = (false, 0);
            if self.controls.hold.is_none() {
                let hidden = new.map(|o| o.id).filter(|&id| !self.shown_to_user(id));
                self.controls.keep_for(hidden, e.time_ns);
            }
        }
        if !edge {
            self.click_on_bar(e);
        }
    }
}
