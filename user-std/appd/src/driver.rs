//! Session driver shared with the disposable boot. The issuer and root
//! are inherited from the login authority and never given to children.
//! No public name service can create a session. Each port key identifies
//! one instance for the entire generation, including after process death.
mod access;
mod inspect;
mod optional;
use super::guest::*;
use appd::{Outcome, Profile, Refusal, STARTUP, Ticket};
use std::collections::BTreeMap;
use std::os::sumi::handle::OwnedHandle;
use sumi_bundle::{
    catalogue::{Catalogue, Location, Origin},
    guest::pin_static,
    installation::Registry,
};
use sumi_proto::{
    Stamp,
    app::{
        Instance, Intent, Reply,
        control::{Answer, Open, ResultCode as Code, SIZE},
    },
};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, channel_read,
    channel_write, clock_get, deadline_after, port_create, port_wait, random_get, wait_async,
    wait_one,
};
const ISSUER: u64 = 1;
struct Driver {
    issuer: Handle,
    owner: Stamp,
    view: Handle,
    root: Handle,
    parent: Handle,
    port: OwnedHandle,
    generation: u64,
    serial: u64,
    registry: Registry,
    access: access::Access,
    broker: Broker,
    pending: BTreeMap<u64, (u64, u64)>,
    children: BTreeMap<Instance, ChildJob>,
}
fn code(outcome: Outcome) -> Code {
    match outcome {
        Outcome::Replied(Reply::Handled) => Code::Handled,
        Outcome::Replied(Reply::Unsupported) => Code::Unsupported,
        Outcome::Replied(Reply::Cancelled) | Outcome::Cancelled => Code::Cancelled,
        Outcome::Replied(Reply::Failed) => Code::Failed,
        Outcome::Expired => Code::Expired,
        Outcome::Uncertain => Code::Uncertain,
        Outcome::Denied => Code::Denied,
        Outcome::Lost => Code::Lost,
    }
}
fn read(issuer: Handle, b: &mut [u8]) -> Result<(Stamp, usize, Option<OwnedHandle>), Error> {
    let mut info = MsgInfo::default();
    let mut handles = [Handle(0)];
    channel_read(issuer, b, &mut handles, &mut info)?;
    let transfer = (info.handles == 1).then(|| own(handles[0]));
    if info.stamp.pid == 0 {
        return Err(Error::AccessDenied);
    }
    Ok((info.stamp, info.bytes as usize, transfer))
}
pub fn serve(issuer: Handle, root: Handle, view: Handle, parent: Handle) -> Result<(), Error> {
    // Only the launcher's private channel can establish the first stamp.
    wait_one(issuer, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)?;
    let mut b = [0; SIZE];
    let (owner, n, transfer) = read(issuer, &mut b)?;
    let mut nonce = [0; 32];
    random_get(&mut nonce)?;
    let generation = u64::from_le_bytes(nonce[..8].try_into().unwrap()).max(1);
    let (access, registry) = access::Access::start(owner.uid, generation, nonce)?;
    let mut d = Driver {
        issuer,
        owner,
        view,
        root,
        parent,
        port: own(port_create()?),
        generation,
        serial: 0,
        registry,
        access,
        broker: Broker::new(generation, owner.uid).map_err(|_| Error::Invalid)?,
        pending: Default::default(),
        children: Default::default(),
    };
    d.command(&b[..n], transfer)?;
    d.run()
}
impl Driver {
    fn answer(&self, serial: u64, instance: u64, result: Code) -> Result<(), Error> {
        let mut b = [0; SIZE];
        let n = Answer {
            serial,
            instance,
            result,
        }
        .encode(&mut b)
        .map_err(|_| Error::Invalid)?;
        channel_write(self.issuer, &b[..n], &[])
    }
    fn command(&mut self, b: &[u8], transfer: Option<OwnedHandle>) -> Result<(), Error> {
        if sumi_proto::Header::decode(b)
            .map_err(|_| Error::Invalid)?
            .ordinal
            == sumi_proto::app::permissions::INSPECT
        {
            let q = sumi_proto::app::permissions::Query::decode(b).map_err(|_| Error::Invalid)?;
            if q.serial <= self.serial || transfer.is_some() {
                return Err(Error::Invalid);
            }
            self.serial = q.serial;
            self.permissions(q)?;
            return self.watch_issuer();
        }
        let open = Open::decode(b, usize::from(transfer.is_some())).map_err(|_| Error::Invalid)?;
        if open.serial <= self.serial {
            return Err(Error::Invalid);
        }
        self.serial = open.serial;
        match self.submit(open, transfer) {
            Ok(t) => {
                self.pending.insert(t.id, (open.serial, t.instance.serial));
            }
            Err(why) => self.answer(open.serial, 0, why)?,
        }
        self.watch_issuer()
    }
    fn watch_issuer(&self) -> Result<(), Error> {
        wait_async(
            self.issuer,
            SIG_READABLE | SIG_PEER_CLOSED,
            raw(&self.port),
            ISSUER,
        )
    }
    fn submit(&mut self, open: Open<'_>, transfer: Option<OwnedHandle>) -> Result<Ticket, Code> {
        let until = deadline_after(STARTUP);
        let mut catalogue = Catalogue::default();
        let at = Location::new(Origin::Home, open.directory).map_err(|_| Code::Denied)?;
        catalogue
            .scan(Origin::Home, self.root, until)
            .map_err(|_| Code::Failed)?;
        let entry = catalogue.get(&at).map_err(|_| Code::Stale)?;
        // A document request can transfer only the selected data file.
        // Never forward a parent directory or an executable connection.
        if open.intent == Intent::Documents {
            let h = raw(transfer.as_ref().ok_or(Code::Denied)?);
            if entry.manifest.files.accepts.is_empty()
                || sumi_rt::file::stat_full(h, until)
                    .map_err(|_| Code::Denied)?
                    .kind
                    != sumi_proto::kind::FILE
            {
                return Err(Code::Denied);
            }
            crate::files::confine(h, sumi_proto::dir::Access::ReadOnly, until)
                .map_err(|_| Code::Denied)?;
        }
        // No implicit extras. New rights require the consent service.
        entry
            .manifest
            .supported(&["geometry", "overlay", "desktop"])
            .map_err(|_| Code::Denied)?;
        let set = pin_static(self.root, entry, 8 << 20, until).map_err(|_| Code::Denied)?;
        if self.registry.get(&at).is_none() {
            self.registry
                .install(entry, &set)
                .map_err(|_| Code::Failed)?;
            // Publish the installation before using its persistent state key.
            if let Some(ledger) = self.access.policy.list()
                && appd::policy::store::save(&self.access.dir, &self.registry, ledger).is_err()
            {
                self.cancel_optional();
                if let Some(p) = self.access.pending.take() {
                    self.broker.reject(p.ticket.instance, Outcome::Cancelled)
                }
                self.access.policy.storage_lost();
                self.narrow(None);
                return Err(Code::Failed);
            }
        }
        let record = self.registry.get(&at).ok_or(Code::Stale)?;
        let program = set
            .into_static(record.manifest, record.code)
            .map_err(|_| Code::Stale)?;
        let profile = Profile {
            installation: record.installation,
            multiple: !entry.manifest.lifecycle.single_instance,
            document: !entry.manifest.files.accepts.is_empty(),
            background: entry.manifest.lifecycle.background,
        };
        let target = (open.target != 0).then_some(Instance {
            session: self.generation,
            serial: open.target,
        });
        let ticket = self
            .broker
            .submit(profile, target, open.intent, clock_get(), until, transfer)
            .map_err(|(e, _)| match e {
                Refusal::Busy => Code::Busy,
                Refusal::Ambiguous => Code::Ambiguous,
                Refusal::Stale => Code::Stale,
                Refusal::Expired => Code::Expired,
                _ => Code::Denied,
            })?;
        if ticket.startup.is_some()
            && let Err(e) = self.authorize(ticket, entry.clone(), program, open.intent)
        {
            self.access.retire(ticket.instance);
            self.broker.reject(
                ticket.instance,
                if e == Error::AccessDenied {
                    Outcome::Denied
                } else {
                    Outcome::Lost
                },
            );
        }
        Ok(ticket)
    }
    fn retire(&mut self, i: Instance) {
        self.access.retire(i);
        self.broker.retire(i);
        self.children.remove(&i);
    }
    fn step(&mut self) -> Result<(), Error> {
        for expired in self.broker.expire(clock_get()) {
            self.access.retire(expired);
            self.children.remove(&expired);
        }
        let mut failed = Vec::new();
        for (&i, child) in &self.children {
            if child.deliver(&mut self.broker).is_err() {
                failed.push(i)
            }
        }
        for i in failed {
            self.retire(i)
        }
        let mut replies = Vec::new();
        self.pending.retain(|id, &mut (serial, instance)| {
            if let Some(result) = self.broker.take(*id) {
                replies.push((serial, instance, code(result)));
                false
            } else {
                true
            }
        });
        for (serial, instance, result) in replies {
            self.answer(serial, instance, result)?
        }
        Ok(())
    }
    fn run(&mut self) -> Result<(), Error> {
        loop {
            self.step()?;
            if self
                .access
                .optional
                .as_ref()
                .is_some_and(|p| p.deadline <= clock_get())
            {
                self.cancel_optional();
            }
            let key = match port_wait(
                raw(&self.port),
                self.broker.deadline().unwrap_or(WAIT_FOREVER).min(
                    self.access
                        .optional
                        .as_ref()
                        .map_or(WAIT_FOREVER, |p| p.deadline),
                ),
            ) {
                Ok(p) => p.key,
                Err(Error::TimedOut) => continue,
                Err(e) => return Err(e),
            };
            if key & access::KEY != 0 {
                self.optional_ready(key);
                self.reviewed(key);
                continue;
            }
            if key == ISSUER {
                let mut b = [0; SIZE];
                let (stamp, n, transfer) = match read(self.issuer, &mut b) {
                    Err(Error::PeerClosed) => return Ok(()),
                    r => r?,
                };
                if stamp != self.owner {
                    return Err(Error::AccessDenied);
                }
                self.command(&b[..n], transfer)?;
                continue;
            }
            let i = Instance {
                session: self.generation,
                serial: key >> 1,
            };
            let Some(child) = self.children.get(&i) else {
                continue;
            };
            // An exit notification can race the last queued reply. Only one
            // outstanding delivery is allowed, so at most one reply is owed.
            let result = child.read_reply(&mut self.broker);
            if key & 1 == 1 || result.is_err() || child.watch(raw(&self.port), false).is_err() {
                self.retire(i)
            } else if let Ok(Some((q, reply))) = result {
                self.optional(i, q, reply)
            }
        }
    }
}
