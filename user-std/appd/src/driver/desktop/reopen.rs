//! Restore authenticated terminals and explicitly opted-in installations.
//! Only a nonce crosses sessions for private bookmarks. No file or command is saved here.
use super::*;
use appd::checkpoint::{Entry as Saved, Snapshot};
use appd::settings::Settings;
use std::path::Path;
fn slots() -> usize {
    if std::env::args().skip(1).any(|s| s == "--desktop-capacity") {
        5
    } else {
        2
    }
}

pub(super) struct Attempts {
    snapshot: Snapshot,
    pending: Vec<(Ticket, Saved)>,
}
pub(in crate::driver) fn settings() -> Settings {
    env("HOME")
        .map(|s| Settings::read(Path::new(&s)))
        .unwrap_or_default()
}
impl Driver {
    pub(in crate::driver) fn save_terminals(&self) {
        let Some(d) = self.desktop.as_ref() else {
            return;
        };
        if self.access.policy.list().is_none() {
            return;
        }
        let options = settings();
        let mut next = Snapshot::new(self.owner.uid, options.reopen);
        #[cfg(feature = "application-check")]
        let mut recorded_terminal = false;
        if next.reopen {
            let until = deadline_after(500_000_000);
            let limit = slots();
            let mut count = 0;
            for i in d
                .clients
                .terminals()
                .filter(|i| d.shells.contains_key(i))
                .take(limit)
            {
                let Some(child) = self.children.get(&i) else {
                    continue;
                };
                let Ok(p) = child.placement(until) else {
                    continue;
                };
                count += 1;
                if next
                    .record(d.terminal().record(), count as u64, p, None)
                    .is_err()
                {
                    return;
                }
            }
            #[cfg(feature = "application-check")]
            {
                recorded_terminal = count != 0;
            }
            // Preserve the two-terminal fixture. The large profile shares
            // five slots, with terminal sessions taking priority.
            for (i, entry) in &self.access.entries {
                if limit == 2 || count >= limit || clock_get() >= until {
                    break;
                }
                let Some((subject, _)) = self.access.live.get(i) else {
                    continue;
                };
                let Some(record) = self.registry.get(&entry.location) else {
                    continue;
                };
                if !entry.manifest.lifecycle.restore_geometry
                    || subject.user != self.owner.uid
                    || subject.installation != record.installation
                    || subject.code != record.code
                    || record.manifest != entry.source
                {
                    continue;
                }
                let Some(child) = self.children.get(i) else {
                    continue;
                };
                let Ok(p) = child.placement(until) else {
                    continue;
                };
                count += 1;
                let bookmark = if options.documents {
                    child.bookmark
                } else {
                    None
                };
                if next.record(record, count as u64, p, bookmark).is_err() {
                    return;
                }
            }
        }
        // A failed publish keeps the previous durable record. Permission
        // decisions and the current setting are checked again on login.
        let _result = next.save(&self.access.dir);
        // Desktop appd has no debug log. Only the disposable image leaves
        // a witness in the separate home volume after a real quota refusal.
        #[cfg(feature = "application-check")]
        if recorded_terminal
            && _result.is_err_and(|e| e.kind() == std::io::ErrorKind::StorageFull)
            && let Ok(home) = env("HOME")
        {
            let _ = std::fs::File::create_new(Path::new(&home).join(".sumi-checkpoint-full"))
                .and_then(|f| f.sync_all());
        }
    }
    pub(super) fn restore_terminals(&mut self) {
        let options = settings();
        if !options.reopen || self.access.policy.list().is_none() {
            return;
        }
        let Some(d) = &self.desktop else { return };
        let Ok(Some(mut snapshot)) = Snapshot::load(&self.access.dir, self.owner.uid) else {
            return;
        };
        let record = d.terminal().record().clone();
        let mut pending = Vec::new();
        let limit = slots();
        for role in 1..=limit as u64 {
            let Ok(Some(saved)) = snapshot.claim_terminal(&self.access.dir, &record, role) else {
                continue;
            };
            if let Ok(ticket) = self.terminal(TerminalStart::Restore(saved)) {
                pending.push((ticket, saved));
            }
        }
        if limit > 2 && pending.len() < limit {
            let candidates: Vec<_> = self
                .registry
                .entries()
                .filter(|(_, app)| app.installation != record.installation)
                .flat_map(|(at, app)| {
                    snapshot
                        .restore_roles(app, options.documents)
                        .into_iter()
                        .map(move |role| (at.clone(), app.clone(), role))
                })
                .take(limit - pending.len())
                .collect();
            let until = deadline_after(STARTUP);
            if !candidates.is_empty()
                && let Ok(catalogue) = self.catalogue(until)
            {
                for (location, app, role) in candidates {
                    if clock_get() >= until {
                        break;
                    }
                    if let Ok(entry) = catalogue.get(&location)
                        && let Some(attempt) =
                            self.restore_installed(&mut snapshot, entry, &app, role, until)
                    {
                        pending.push(attempt);
                    }
                }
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
            // Only a live instance that handled the launch clears its attempt.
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
