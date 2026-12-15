//! Only the two authenticated terminal slots are restorable here.
//! No other broker child, direct client, shell job or command line is saved.
use super::*;
use appd::checkpoint::{Entry as Saved, Snapshot};
use appd::settings::Settings;
use std::path::Path;
const SLOTS: u64 = 2;

pub(super) struct Attempts {
    snapshot: Snapshot,
    pending: Vec<(Ticket, Saved)>,
}
fn enabled() -> bool {
    env("HOME").is_ok_and(|s| Settings::read(Path::new(&s)).reopen)
}
impl Driver {
    pub(in crate::driver) fn save_terminals(&self) {
        let Some(d) = self.desktop.as_ref() else {
            return;
        };
        if self.access.policy.list().is_none() {
            return;
        }
        let mut next = Snapshot::new(self.owner.uid, enabled());
        if next.reopen {
            let until = deadline_after(500_000_000);
            for (index, i) in d
                .clients
                .terminals()
                .filter(|i| d.shells.contains_key(i))
                .take(SLOTS as usize)
                .enumerate()
            {
                let Some(child) = self.children.get(&i) else {
                    continue;
                };
                let Ok(p) = child.placement(until) else {
                    continue;
                };
                if next.record(&d.record, index as u64 + 1, p, None).is_err() {
                    return;
                }
            }
        }
        // A failed publish keeps the previous durable record. Permission
        // decisions and the current setting are checked again on login.
        let _ = next.save(&self.access.dir);
    }
    pub(super) fn restore_terminals(&mut self) {
        if !enabled() || self.access.policy.list().is_none() {
            return;
        }
        let Some(d) = &self.desktop else { return };
        let Ok(Some(mut snapshot)) = Snapshot::load(&self.access.dir, self.owner.uid) else {
            return;
        };
        let record = d.record.clone();
        let mut pending = Vec::new();
        for role in 1..=SLOTS {
            let Ok(Some(saved)) = snapshot.claim_terminal(&self.access.dir, &record, role) else {
                continue;
            };
            if let Ok(ticket) = self.terminal(TerminalStart::Restore(saved)) {
                pending.push((ticket, saved));
            }
        }
        if !pending.is_empty() {
            self.desktop.as_mut().unwrap().attempts = Some(Attempts { snapshot, pending })
        }
    }
    pub(in crate::driver) fn settle_restores(&mut self) {
        let Some(d) = self.desktop.as_mut() else {
            return;
        };
        let Some(a) = &mut d.attempts else { return };
        a.pending.retain(|(t, saved)| {
            let Some(result) = self.broker.take(t.id) else {
                return true;
            };
            // Suzuri registers only once its own surface has mapped.
            if result == Outcome::Replied(Reply::Handled) && self.children.contains_key(&t.instance)
            {
                let _ = a.snapshot.stable(&self.access.dir, *saved);
            }
            false
        });
        if a.pending.is_empty() {
            d.attempts = None
        }
    }
}
