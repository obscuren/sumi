//! What the app answers when the desktop asks what is in one of its windows. It says nothing unasked,
//! and only of a window that a person can see at that moment.
//!
//! **The desktop fetches one part after the other**, so a large window never fills the channel. The
//! parts have to be of one description, also if the window changes in between. So they are made in one
//! go and kept until the last one was fetched, but for no more than two seconds.
use super::*;
use sumi_exchange::{
    semantics::Surface,
    wire::{Message, ReadError},
};
use sumi_proto::window::Configure;

const KEEP_NS: u64 = 2_000_000_000;

/// What the desktop last said of a window.
#[derive(Clone, Copy, Default)]
pub(super) struct Shown {
    /// Width, height and scale. There is none before the first `Configure`.
    pub size: Option<(u32, u32, u8)>,
    /// Some of it is on screen. Not if it is minimised, on another desktop or behind other windows, and
    /// not while the screen is locked.
    pub visible: bool,
}
impl Shown {
    /// `unread` is that more events of the window are waiting. One of them can say that it is hidden now.
    pub fn new(config: Option<&Configure>, visible: bool, unread: bool) -> Self {
        Self {
            size: config.map(|c| (c.width, c.height, c.scale)),
            visible: visible && !unread,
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
}
/// `Message::Describe`.
#[derive(Clone, Copy)]
pub(super) struct Asked {
    pub serial: u64,
    pub window: u64,
    pub part: u16,
}
struct Kept {
    serial: u64,
    window: u64,
    parts: Vec<Vec<u8>>,
    until: u64,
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
    /// Call this if a window can no longer be seen. What was made of it before is not told any further,
    /// also if it comes back at once.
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
    ) -> std::result::Result<Vec<u8>, ReadError> {
        let Asked {
            serial,
            window,
            part,
        } = asked;
        let mut windows = windows.into_iter();
        let target = windows
            .find(|target| target.surface.window == window)
            .filter(|target| !ending && !target.scene.closed)
            .ok_or(ReadError::Gone)?;
        // This goes for the later parts too: what can be seen no more is not told any further.
        let size = target.shown.size.filter(|_| target.shown.visible);
        let size = size.ok_or(ReadError::NotNow)?;
        if part == 0 {
            // First, so that there are never two.
            self.0 = None;
            let parts = describe(target, size).map_err(|_| ReadError::NotDescribed)?;
            self.0 = Some(Kept {
                serial,
                window,
                parts,
                until: now.saturating_add(KEEP_NS),
            })
        }
        let kept = self.0.as_ref();
        let kept = kept.filter(|kept| (kept.serial, kept.window) == (serial, window));
        let parts = &kept.ok_or(ReadError::NoAnswer)?.parts;
        let part = usize::from(part);
        let bytes = parts.get(part).ok_or(ReadError::NoAnswer)?.clone();
        if part + 1 == parts.len() {
            self.0 = None
        }
        Ok(bytes)
    }
}
fn describe(target: Target<'_>, (w, h, scale): (u32, u32, u8)) -> Result<Vec<Vec<u8>>> {
    let scene = target.scene;
    // The desktop can ask before the first layout, or right after a new size. What this makes is still
    // to be painted.
    scene.redraw = scene.update(w, h, scale)?;
    let parts = scene.describe(target.surface)?.parts();
    Ok(parts.map_err(|_| sumi_ui::Error::Invalid)?)
}
#[cfg(test)]
mod tests;
