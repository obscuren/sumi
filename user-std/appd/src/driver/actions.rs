//! The private issuer acts for the logged-in user. It never acquires the
//! private caller class. A caller cannot supply a stamped Invoke frame.
use super::*;
use appd::actions::Exports;
use std::os::sumi::handle::IntoRawHandle;
use sumi_proto::app::{
    Event, Packet,
    action::{Body, Caller, MAX, Message, Method},
};
#[derive(Default)]
pub(super) struct Actions {
    pub exports: BTreeMap<Instance, Exports>,
    pub(super) calls: BTreeMap<u64, (Instance, Method)>,
    replies: BTreeMap<u64, (Message, Option<OwnedHandle>)>,
}
pub(super) fn send(h: Handle, m: Message, doc: Option<OwnedHandle>) -> Result<(), Error> {
    let mut b = vec![0; MAX];
    let n = m.encode(&mut b).map_err(|_| Error::Invalid)?;
    if m.handles() != usize::from(doc.is_some()) {
        return Err(Error::Invalid);
    }
    if let Some(f) = doc {
        channel_write(h, &b[..n], &[raw(&f)])?;
        let _ = f.into_raw_handle();
        Ok(())
    } else {
        channel_write(h, &b[..n], &[])
    }
}
fn check_file(f: &OwnedHandle) -> Result<(), Error> {
    let until = deadline_after(STARTUP);
    if sumi_rt::file::stat_full(raw(f), until)
        .map_err(|_| Error::AccessDenied)?
        .kind
        != sumi_proto::kind::FILE
    {
        return Err(Error::Invalid);
    }
    crate::files::confine(raw(f), sumi_proto::dir::Access::ReadOnly, until)
}
impl Driver {
    /// The running app after the one with the number `last`, or `Stale`.
    pub(super) fn list_running(&self, h: Handle, serial: u64, last: u64) -> Result<(), Error> {
        let copies = self.copies().map(|c| (c.0.serial, c));
        let Some((target, p, ready, entry)) = appd::programs::next(copies, last) else {
            return Self::answer_to(h, serial, 0, Code::Stale);
        };
        let at = &entry.location;
        send(
            h,
            Message {
                serial,
                target,
                body: Body::Running {
                    directory: at.directory.clone(),
                    home: at.origin == Origin::Home,
                    background: p.background,
                    ready,
                },
            },
            None,
        )
    }
    pub(super) fn describe(
        &self,
        h: Handle,
        serial: u64,
        target: Instance,
        index: u16,
    ) -> Result<(), Error> {
        if !self
            .broker
            .running()
            .any(|(i, _, ready)| i == target && ready)
        {
            return Self::answer_to(h, serial, 0, Code::Stale);
        }
        let Some(method) = self
            .actions
            .exports
            .get(&target)
            .and_then(|e| e.discover(Caller::User).nth(index as usize))
        else {
            return Self::answer_to(h, serial, 0, Code::Unsupported);
        };
        let action = self
            .access
            .entries
            .get(&target)
            .and_then(|e| e.manifest.actions.get(&method.name))
            .ok_or(Error::Invalid)?;
        send(
            h,
            Message {
                serial,
                target,
                body: Body::Description {
                    method: method.clone(),
                    label: action.description.clone(),
                },
            },
            None,
        )
    }

    pub(super) fn action_command(
        &mut self,
        m: Message,
        doc: Option<OwnedHandle>,
    ) -> Result<(), Error> {
        let Message {
            serial,
            target,
            body,
        } = m;
        if serial <= self.serial {
            return Err(Error::AccessDenied);
        }
        self.serial = serial;
        match body {
            Body::List(last) => self.list_running(self.issuer, serial, last),
            Body::Describe(index) => self.describe(self.issuer, serial, target, index),
            Body::Cancel(original) => {
                let id = self
                    .pending
                    .iter()
                    .find(|(_, v)| v.0 == original)
                    .map(|(id, _)| *id);
                if let Some(id) = id
                    && self.actions.calls.contains_key(&id)
                    && self.broker.cancel(id)
                {
                    self.answer(serial, 0, Code::Cancelled)
                } else {
                    self.answer(serial, 0, Code::Stale)
                }
            }
            Body::Send { directory, call } => {
                let ticket = match self.start_action(serial, target, directory, call, doc, true) {
                    Ok(t) => t,
                    Err(e) => return self.answer(serial, 0, e),
                };
                self.pending
                    .insert(ticket.id, (serial, ticket.instance.serial));
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }
    /// Both issuer routes use Caller::User. Keep the reply on the originating
    /// channel, even when two shells have the same local request serial.
    /// `starts` is whether the app may be started for it. If not, the action goes
    /// to the copy that runs, and the answer is `Stale` if none does.
    pub(super) fn start_action(
        &mut self,
        serial: u64,
        target: Instance,
        directory: String,
        call: Call,
        doc: Option<OwnedHandle>,
        starts: bool,
    ) -> Result<Ticket, Code> {
        if target.session != 0 && target.session != self.generation {
            return Err(Code::Stale);
        }
        if let Some(f) = &doc
            && check_file(f).is_err()
        {
            return Err(Code::Denied);
        }
        let (tx, rx) = sumi_rt::channel_create().map_err(|_| Code::Failed)?;
        let (tx, rx) = (own(tx), own(rx));
        let mut method = None;
        let ticket = if starts {
            let open = Open {
                serial,
                target: target.serial,
                directory: &directory,
                intent: Intent::Action,
            };
            let source = Source::Action {
                call: &call,
                method: &mut method,
            };
            self.submit(open, Some(rx), source)?
        } else {
            let (i, entry) = self.running(&directory, target.serial)?;
            // What it was started with, not what is on the disk now.
            let declared = appd::actions::validate(&entry.manifest, Caller::User, &call)?;
            method = Some(declared);
            self.submit_running(i, Intent::Action, Some(rx))?
        };
        let id = ticket.id;
        let msg = Message {
            serial: id,
            target: ticket.instance,
            body: Body::Invoke {
                caller: Caller::User,
                call,
            },
        };

        self.actions
            .calls
            .insert(id, (ticket.instance, method.ok_or(Code::Failed)?));
        if send(raw(&tx), msg, doc).is_err() {
            self.broker.cancel(id);
        }

        Ok(ticket)
    }
    pub(super) fn check_exports(&mut self) {
        for (&id, (i, method)) in &self.actions.calls {
            if self
                .broker
                .running()
                .any(|(key, _, ready)| key == *i && ready)
                && self
                    .actions
                    .exports
                    .get(i)
                    .is_none_or(|e| !e.supports(Caller::User, method))
            {
                self.broker.unsupported(id);
            }
        }
    }
    pub(super) fn action_response(
        &mut self,
        i: Instance,
        stamp: Stamp,
        m: Message,
        doc: Option<OwnedHandle>,
    ) -> Result<(), Error> {
        if m.target != i {
            return Err(Error::AccessDenied);
        }
        match &m.body {
            Body::Register(ms) => {
                if self.actions.exports.contains_key(&i)
                    || !self
                        .broker
                        .running()
                        .any(|(key, _, ready)| key == i && !ready)
                {
                    return Err(Error::Invalid);
                }
                let entry = self.access.entries.get(&i).ok_or(Error::AccessDenied)?;
                let e = Exports::register(&entry.manifest, ms.clone())
                    .map_err(|_| Error::AccessDenied)?;
                self.actions.exports.insert(i, e);
                Ok(())
            }
            Body::Result(v) => {
                let id = m.serial;
                let (target, method) = self.actions.calls.get(&id).ok_or(Error::Invalid)?;
                if *target != i || method.result != v.kind() {
                    return Err(Error::Invalid);
                }
                if let Some(f) = &doc {
                    check_file(f)?
                }
                self.broker
                    .receive(
                        i,
                        &stamp,
                        Packet {
                            instance: i,
                            request: id,
                            event: Event::Complete(Reply::Handled),
                        },
                        clock_get(),
                    )
                    .map_err(|_| Error::AccessDenied)?;
                self.actions.replies.insert(id, (m, doc));
                Ok(())
            }
            _ => Err(Error::AccessDenied),
        }
    }
    pub(super) fn settle(
        &mut self,
        id: u64,
        serial: u64,
        instance: u64,
        code: Code,
    ) -> Result<(), Error> {
        self.actions
            .finish(Some(self.issuer), id, serial, instance, code)
    }
}
impl Actions {
    pub(super) fn finish(
        &mut self,
        to: Option<Handle>,
        id: u64,
        serial: u64,
        instance: u64,
        code: Code,
    ) -> Result<(), Error> {
        let action = self.calls.remove(&id);
        let response = self.replies.remove(&id);
        let Some(to) = to.filter(|_| serial != 0) else {
            return Ok(());
        };
        if action.is_some() && code == Code::Handled {
            let Some((mut m, d)) = response else {
                return Driver::answer_to(to, serial, instance, Code::Uncertain);
            };
            m.serial = serial;
            return send(to, m, d);
        }
        Driver::answer_to(to, serial, instance, code)
    }
}
