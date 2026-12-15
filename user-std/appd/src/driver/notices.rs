//! Notifications reuse registered application actions. Only a
//! zero-argument, unit-returning export of the exact live sender can run.
use super::*;
use sumi_exchange::notice::Message as N;
use sumi_proto::app::action::{Body, Caller, Type};
impl Driver {
    fn notice_export(&self, i: Instance, name: &str) -> Option<Method> {
        let entry = self.access.entries.get(&i)?;
        let m = appd::actions::descriptor(&entry.manifest, name)?;
        (m.arguments.is_empty()
            && m.result == Type::Unit
            && self.actions.exports.get(&i)?.supports(Caller::User, &m))
        .then_some(m)
    }
    pub(super) fn post_notice(&mut self, i: Instance, m: N, reply: OwnedHandle) {
        let ok = match m {
            N::Post(v)
                if v.action
                    .as_deref()
                    .is_none_or(|a| self.notice_export(i, a).is_some()) =>
            {
                self.access.entries.get(&i).is_some_and(|e| {
                    self.inbox
                        .post(i, &e.manifest.application.name, v, clock_get())
                        .is_ok()
                })
            }
            N::Withdraw(key) => self.inbox.withdraw(i, key),
            _ => false,
        };
        if let Ok(b) = sumi_exchange::tray::Message::Ack(ok).encode() {
            let _ = channel_write(raw(&reply), &b, &[]);
        }
    }
    pub(super) fn notice_event(&mut self, m: N) {
        let now = clock_get();
        match m {
            N::Quiet(q) => self.inbox.quiet(q),
            N::Dismiss(t) => {
                self.inbox.dismiss(t, now);
            }
            N::Click(t) => {
                let Some((i, name)) = self.inbox.action(t, now) else {
                    return;
                };
                let Some(method) = self.notice_export(i, &name) else {
                    return;
                };
                let Some((_, profile, _)) = self
                    .broker
                    .running()
                    .find(|(k, _, ready)| *k == i && *ready)
                else {
                    return;
                };
                let Ok((tx, rx)) = sumi_rt::channel_create() else {
                    return;
                };
                let tx = own(tx);
                let Ok(ticket) = self.broker.submit(
                    profile,
                    Some(i),
                    Intent::Action,
                    now,
                    deadline_after(STARTUP),
                    Some(own(rx)),
                ) else {
                    return;
                };
                // From this point an uncertain delivery must not be replayed.
                self.inbox.dismiss(t, now);
                let id = ticket.id;
                let msg = Message {
                    serial: id,
                    target: i,
                    body: Body::Invoke {
                        caller: Caller::User,
                        call: Call {
                            name,
                            arguments: vec![],
                        },
                    },
                };
                self.actions.calls.insert(id, (i, method));
                // Issuer commands cannot use serial zero.
                self.pending.insert(id, (0, i.serial));
                if actions::send(raw(&tx), msg, None).is_err() {
                    self.broker.cancel(id);
                }
            }
            _ => (),
        }
    }
}
