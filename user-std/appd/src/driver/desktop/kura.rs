//! The session's storage alerts on the panel (6I-11c). One worker thread
//! follows `ALERT` on a /home connection of its own
//! (`sumi_rt::kura::Follow`) and passes each event through a mailbox of
//! [`MAILBOX`], waking the main loop with a user packet, as the
//! catalogue's watches do. The main loop alone keeps the [`Feed`], fetches
//! notices and talks to the panel.
use super::*;
use appd::kura_feed::{Ack, Feed, Want};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use sumi_abi::{Packet, rights};
use sumi_exchange::kura::Item;
use sumi_proto::kura::alert::follow::Event;
use sumi_rt::port_queue;

/// Events the worker may have waiting; a full mailbox blocks it.
const MAILBOX: usize = 8;
const SECOND: u64 = 1_000_000_000;

pub(super) struct Kura {
    pub(super) feed: Feed,
    events: Option<Receiver<Event>>,
}

impl Kura {
    /// Starts the worker. Without one (no /home, no thread) the feed still
    /// delivers the owner's notices at login.
    pub(super) fn start(port: Handle) -> Self {
        let events = (|| {
            let write = own(handle_duplicate(port, rights::WRITE).ok()?);
            let mut follow = sumi_rt::kura::follow(sumi_rt::ns::root()?);
            let (send, events) = sync_channel(MAILBOX);
            std::thread::Builder::new()
                .stack_size(128 << 10)
                .spawn(move || {
                    // It ends on a refusal in the ALERT answer itself
                    // (UNSUPPORTED or access denied on the wait; a failed
                    // open is retried), or when the main loop or its port
                    // is gone.
                    while let Ok(e) = follow.next(WAIT_FOREVER) {
                        if send.send(e).is_err() {
                            return;
                        }
                        // Full means a wake is already queued.
                        match port_queue(raw(&write), &Packet::default()) {
                            Ok(()) | Err(Error::ShouldWait) => {}
                            Err(_) => return,
                        }
                    }
                })
                .ok()?;
            Some(events)
        })();
        Self {
            feed: Feed::default(),
            events,
        }
    }

    fn drain(&mut self) {
        while let Some(r) = &self.events {
            match r.try_recv() {
                Ok(e) => self.feed.event(&e),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.events = None,
            }
        }
    }
}

/// Writes `item` to the panel; false if it must be offered again. A
/// closed panel keeps it shown: the next panel gets it ([`Feed::resend`]).
/// Any other failure frees the panel and puts the item back
/// ([`Feed::unsent`]), or no `KACK` would ever come for it.
fn send(channel: &OwnedHandle, item: &Item, feed: &mut Feed) -> bool {
    match channel_write(raw(channel), &item.encode(), &[]) {
        Ok(()) | Err(Error::PeerClosed) => true,
        Err(_) => {
            feed.unsent();
            false
        }
    }
}

impl Driver {
    /// Takes the worker's events and, while the panel has nothing
    /// unacknowledged, sends it the next item.
    pub(in crate::driver) fn kura_step(&mut self) {
        let view = self.view;
        let Some(d) = self.desktop.as_mut() else {
            return;
        };
        d.kura.drain();
        let Some(panel) = &d.panel else {
            return;
        };
        while let Some(want) = d.kura.feed.want() {
            let item = match want {
                Want::Show(item) => Some(item),
                Want::Fetch => {
                    let n = sumi_rt::kura::notice(view, 0, deadline_after(SECOND))
                        .ok()
                        .flatten();
                    let text = n.as_ref().and_then(|n| n.text());
                    d.kura
                        .feed
                        .fetched(n.as_ref().zip(text.as_deref()).map(|(n, t)| (n.id, t)))
                }
            };
            if let Some(item) = item
                && !send(&panel.channel, &item, &mut d.kura.feed)
            {
                // Offered again at the next pass.
                return;
            }
        }
    }

    /// A new panel gets the item its predecessor did not acknowledge.
    pub(super) fn kura_resend(&mut self) {
        let Some(d) = self.desktop.as_mut() else {
            return;
        };
        if let (Some(panel), Some(item)) = (&d.panel, d.kura.feed.resend()) {
            send(&panel.channel, &item, &mut d.kura.feed);
        }
    }

    /// The panel's `KACK` for `id`; false if it is not the item shown.
    pub(super) fn kura_ack(&mut self, id: u64) -> bool {
        let Some(d) = self.desktop.as_mut() else {
            return false;
        };
        match d.kura.feed.ack(id) {
            None => false,
            Some(Ack::Local) => true,
            Some(Ack::Notice(id)) => {
                let _ = sumi_rt::kura::notice(self.view, id, deadline_after(SECOND));
                true
            }
        }
    }
}
