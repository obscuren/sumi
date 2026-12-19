//! The panel's storage line (6I-11c) and what appd sends the panel. The
//! panel has no namespace: appd sends it a power countdown
//! (`screen::Notice`) or a storage item (`sumi_exchange::kura`), and any
//! other message ends the panel. A storage item replaces the clock for
//! [`SHOW_NS`] once it is drawn, when the panel answers `KACK`; one more
//! item waits behind it.
use sumi_exchange::kura::{Item, ack};
use sumi_proto::{Status, screen::Notice};

/// How long a drawn item stays.
pub const SHOW_NS: u64 = 12_000_000_000;
/// The panel's read buffer for appd's messages.
pub const READ_MAX: usize = 256;

#[derive(Debug, Eq, PartialEq)]
pub enum FromSession {
    /// A power notice's kind, action and deadline (its message is not
    /// shown).
    Power {
        kind: u8,
        action: u8,
        deadline_ns: u64,
    },
    Storage(Item),
}

/// One message from appd; `BAD_MESSAGE` for anything else.
pub fn from_session(b: &[u8]) -> Result<FromSession, Status> {
    if let Some(item) = Item::decode(b) {
        return Ok(FromSession::Storage(item));
    }
    let n = Notice::decode(b)?;
    Ok(FromSession::Power {
        kind: n.kind,
        action: n.action,
        deadline_ns: n.deadline_ns,
    })
}

#[derive(Debug, Default)]
pub struct Line {
    current: Option<Item>,
    /// When the current item, drawn, goes.
    until: Option<u64>,
    /// The current item is in a frame not yet presented.
    drawn: bool,
    next: Option<Item>,
}

impl Line {
    /// An item from appd, which sends the next only after the `KACK` for
    /// the one before: so at most one waits. A further one replaces it.
    pub fn offer(&mut self, item: Item) {
        if self.current.is_none() {
            self.current = Some(item);
        } else {
            self.next = Some(item);
        }
    }

    /// The text to draw in the clock's place, if any. Call it only for a
    /// frame being drawn: an item not yet timed is marked drawn, so the
    /// next [`Line::presented`] sends its `KACK`.
    pub fn draw(&mut self) -> Option<&str> {
        let item = self.current.as_ref()?;
        if self.until.is_none() {
            self.drawn = true;
        }
        Some(&item.text)
    }

    /// The frame was presented: the `KACK` to send if it first showed
    /// the current item, whose time starts now.
    pub fn presented(&mut self, now: u64) -> Option<[u8; 12]> {
        if !std::mem::take(&mut self.drawn) {
            return None;
        }
        let item = self.current.as_ref()?;
        self.until = Some(now.saturating_add(SHOW_NS));
        Some(ack(item.id))
    }

    /// The frame was discarded.
    pub fn discarded(&mut self) {
        self.drawn = false;
    }

    /// Ends the current item when its time is up; whether to redraw.
    pub fn tick(&mut self, now: u64) -> bool {
        if self.until.is_none_or(|at| now < at) {
            return false;
        }
        self.until = None;
        self.current = self.next.take();
        true
    }

    /// An item is on screen with its time running.
    pub fn timed(&self) -> bool {
        self.until.is_some()
    }
}

#[cfg(test)]
mod tests;
