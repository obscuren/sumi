//! What the app answers when the desktop asks what is in one of its windows. It says nothing unasked,
//! and only of a window that is on the desktop at that moment. Other windows may cover it: the person can
//! bring it to the front, and the list of windows has its name. One that is minimised, on another desktop or
//! behind the lock is not told.
//!
//! **The desktop fetches one part after the other**, so a large window never fills the channel. The
//! parts have to be of one description, also if the window changes in between. So they are made in one
//! go and kept until the last one was fetched, but for no more than two seconds.
use super::*;
use std::result::Result as StdResult;
use sumi_exchange::{
    semantics::Surface,
    wire::{Message, ReadError},
};
use sumi_proto::window::{Configure, OFF_DESK};

const KEEP_NS: u64 = 2_000_000_000;

/// What the desktop last said of a window.
#[derive(Clone, Copy, Default)]
pub(super) struct Shown {
    /// Width, height and scale. There is none before the first `Configure`.
    pub size: Option<(u32, u32, u8)>,
    /// It is on the desktop that is shown, also if other windows cover it. Not if it is minimised or on
    /// another desktop, and not while the screen is locked or shows a question of the system.
    pub on_desk: bool,
}
impl Shown {
    /// `visibility` is that of the last `Activity`, and `OFF_DESK` before the first one, which comes with
    /// the first picture. `unread` is that more events of the window are waiting. One of them can say that
    /// it has left the desktop.
    pub fn new(config: Option<&Configure>, visibility: u8, unread: bool) -> Self {
        Self {
            size: config.map(|c| (c.width, c.height, c.scale)),
            on_desk: visibility != OFF_DESK && !unread,
        }
    }
}
/// A window of the app that can be asked about.
pub(super) struct Target<'a> {
    pub scene: &'a mut Scene,
    pub surface: Surface,
    pub shown: Shown,
}
impl<'a> Target<'a> {
    /// `identity` is the window's generation and number.
    pub fn new(scene: &'a mut Scene, session: u64, identity: (u64, u64), shown: Shown) -> Self {
        let (generation, window) = identity;
        let surface = Surface {
            session,
            generation,
            window,
        };
        Self {
            scene,
            surface,
            shown,
        }
    }
    /// The window with this number and its size, if it may be told now. That goes for each part, as what has
    /// left the desktop is not told any further. `ending` is as in [`Describing::answer`].
    pub fn find(
        windows: impl IntoIterator<Item = Self>,
        window: u64,
        ending: bool,
    ) -> StdResult<(Self, (u32, u32, u8)), ReadError> {
        let mut windows = windows.into_iter();
        let target = windows
            .find(|target| target.surface.window == window)
            .filter(|target| !ending && !target.scene.closed)
            .ok_or(ReadError::Gone)?;
        let size = target.shown.size.filter(|_| target.shown.on_desk);
        let size = size.ok_or(ReadError::NotNow)?;
        Ok((target, size))
    }
    /// The desktop can ask before the first layout, or right after a new size. What this makes is still to be
    /// painted.
    pub fn up_to_date(self, (w, h, scale): (u32, u32, u8)) -> StdResult<&'a mut Scene, ReadError> {
        let made = self.scene.update(w, h, scale);
        self.scene.redraw = made.map_err(|_| ReadError::NotDescribed)?;
        Ok(self.scene)
    }
}
/// `Message::Describe`, and what a `Message::Find` has besides its question.
#[derive(Clone, Copy)]
pub(super) struct Asked {
    pub serial: u64,
    pub window: u64,
    pub part: u16,
}
/// The parts of an answer that the desktop has not fetched yet.
pub(super) struct Kept {
    serial: u64,
    pub window: u64,
    parts: Vec<Vec<u8>>,
    pub until: u64,
}
impl Kept {
    pub fn new(asked: Asked, parts: Vec<Vec<u8>>, now: u64) -> Self {
        Self {
            serial: asked.serial,
            window: asked.window,
            parts,
            until: now.saturating_add(KEEP_NS),
        }
    }
    /// The part that is asked for. After the last one nothing is kept.
    pub fn next(kept: &mut Option<Self>, asked: Asked) -> StdResult<Vec<u8>, ReadError> {
        let its = kept
            .as_ref()
            .filter(|kept| (kept.serial, kept.window) == (asked.serial, asked.window));
        let parts = &its.ok_or(ReadError::NoAnswer)?.parts;
        let part = usize::from(asked.part);
        let bytes = parts.get(part).ok_or(ReadError::NoAnswer)?.clone();
        if part + 1 == parts.len() {
            *kept = None
        }
        Ok(bytes)
    }
}
/// Holds one description at most.
#[derive(Default)]
pub(super) struct Describing(Option<Kept>);
impl Describing {
    /// Call `expire` then, also if nothing else happens.
    pub fn deadline(&self) -> u64 {
        self.0.as_ref().map_or(u64::MAX, |kept| kept.until)
    }
    pub fn expire(&mut self, now: u64) {
        self.0.take_if(|kept| now >= kept.until);
    }
    /// Call this if a window has left the desktop. What was made of it before is not told any further, also
    /// if it comes back at once.
    pub fn hidden(&mut self, window: u64) {
        self.0.take_if(|kept| kept.window == window);
    }
    /// `ending` is that the app is ready to end. Its windows stay as they are then, and nobody looks at
    /// them any more.
    pub fn answer<'a>(
        &mut self,
        asked: Asked,
        windows: impl IntoIterator<Item = Target<'a>>,
        ending: bool,
        now: u64,
    ) -> Message {
        self.expire(now);
        match self.part(asked, windows, ending, now) {
            Ok(part) => Message::Described(asked.serial, part),
            Err(why) => {
                self.0 = None;
                Message::ReadFailed(asked.serial, why)
            }
        }
    }
    fn part<'a>(
        &mut self,
        asked: Asked,
        windows: impl IntoIterator<Item = Target<'a>>,
        ending: bool,
        now: u64,
    ) -> StdResult<Vec<u8>, ReadError> {
        let (target, size) = Target::find(windows, asked.window, ending)?;
        if asked.part == 0 {
            // First, so that there are never two.
            self.0 = None;
            let surface = target.surface;
            let snapshot = target.up_to_date(size)?.describe(surface);
            let parts = snapshot.map_err(|_| ReadError::NotDescribed)?.parts();
            let parts = parts.map_err(|_| ReadError::NotDescribed)?;
            self.0 = Some(Kept::new(asked, parts, now))
        }
        Kept::next(&mut self.0, asked)
    }
}
#[cfg(test)]
mod tests;
