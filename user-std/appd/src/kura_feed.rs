//! What the panel's storage line shows (6I-11c): pool alerts, the login
//! catch-up state and the owner's notices, one item at a time. At most
//! one item is at the panel unacknowledged; the next waits here until the
//! panel's `KACK`. An alert's id is zero and its `KACK` is local; a
//! notice's `KACK` is passed to the storage service, which then forgets
//! the notice, and the next one is fetched.
//!
//! Notices are not copied here: a hint only makes the session fetch the
//! oldest outstanding one through `NOTICE` when the panel is free. The
//! feed starts wanting one, which is the login delivery.
use std::collections::VecDeque;
use sumi_exchange::kura::Item;
use sumi_proto::kura::alert::follow::{Event, state_text};

/// Alerts kept for the panel; beyond it the oldest is dropped. The
/// source sends at most one per class an hour, but a restarted service
/// (or a changed audience) replays up to the 16 alerts it keeps, and
/// alerts wait while the panel has an item out, so it can be reached.
pub const QUEUE: usize = 4;

/// What the session should do next for the panel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Want {
    /// Send this item to the panel.
    Show(Item),
    /// Fetch the oldest outstanding notice and pass it to [`Feed::fetched`].
    Fetch,
}

/// What a `KACK` means.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ack {
    /// An alert: nothing to tell the storage service.
    Local,
    /// Acknowledge this notice to the storage service.
    Notice(u64),
}

#[derive(Debug)]
pub struct Feed {
    /// At the panel, not yet acknowledged.
    shown: Option<Item>,
    alerts: VecDeque<Item>,
    /// A notice the panel did not get ([`Feed::unsent`]), shown again
    /// without fetching it again.
    unsent: Option<Item>,
    notices: bool,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            shown: None,
            alerts: VecDeque::new(),
            unsent: None,
            notices: true,
        }
    }
}

impl Feed {
    /// One event from the alert client.
    pub fn event(&mut self, e: &Event) {
        let text = match e {
            Event::Alert(a) => a.text(),
            Event::State(s) => state_text(*s),
            Event::Notices => {
                self.notices = true;
                None
            }
            Event::Lost | Event::Restarted | Event::Timeout => None,
        };
        if let Some(item) = text.and_then(|t| Item::new(0, t)) {
            while self.alerts.len() >= QUEUE {
                self.alerts.pop_front();
            }
            self.alerts.push_back(item);
        }
    }

    /// The next step while the panel is free; None while an item waits
    /// for its `KACK` or nothing is left. Alerts come before notices.
    pub fn want(&mut self) -> Option<Want> {
        if self.shown.is_some() {
            return None;
        }
        if let Some(item) = self.alerts.pop_front().or_else(|| self.unsent.take()) {
            self.shown = Some(item.clone());
            return Some(Want::Show(item));
        }
        if self.notices {
            self.notices = false;
            return Some(Want::Fetch);
        }
        None
    }

    /// The answer to [`Want::Fetch`]: the notice's id and text, or None
    /// when none is outstanding (or the fetch failed: the next hint or
    /// acknowledgement asks again).
    pub fn fetched(&mut self, notice: Option<(u64, &str)>) -> Option<Item> {
        if self.shown.is_some() {
            return None;
        }
        let (id, text) = notice?;
        let item = Item::new(id, text).filter(|i| i.id != 0)?;
        self.shown = Some(item.clone());
        Some(item)
    }

    /// The panel's `KACK` for `id`; None if it is not the item shown.
    pub fn ack(&mut self, id: u64) -> Option<Ack> {
        if self.shown.as_ref()?.id != id {
            return None;
        }
        self.shown = None;
        if id == 0 {
            return Some(Ack::Local);
        }
        // More may be outstanding: the login delivery drains them all.
        self.notices = true;
        Some(Ack::Notice(id))
    }

    /// The item just shown could not be written to the panel (an error
    /// other than a closed panel, which [`Feed::resend`] covers): the
    /// panel is free again, and the same item is offered next. An alert
    /// goes back first in line, so it is also the oldest: the queue may
    /// hold one more than [`QUEUE`] until the next alert, which trims the
    /// oldest first and so may drop it. A notice is kept and shown again
    /// after the alerts, without a second `NOTICE` call (it is still the
    /// oldest outstanding).
    pub fn unsent(&mut self) {
        match self.shown.take() {
            Some(item) if item.id == 0 => self.alerts.push_front(item),
            Some(item) => self.unsent = Some(item),
            None => {}
        }
    }

    /// A new panel: the item the old one did not acknowledge, to send
    /// again.
    pub fn resend(&self) -> Option<Item> {
        self.shown.clone()
    }
}

#[cfg(test)]
mod tests;
