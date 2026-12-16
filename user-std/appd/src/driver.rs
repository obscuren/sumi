//! Session driver shared with the disposable boot. The issuer and root
//! are inherited from the login authority and never given to children.
//! No public name service can create a session. Each port key identifies
//! one instance for the entire generation, including after process death.
mod access;
mod actions;
pub(super) mod desktop;
mod ending;
use sumi_proto::app::action::{self, Call, Message, Method};
mod inspect;
mod notices;
mod optional;
mod programs;
mod tray;
use super::guest::*;
use appd::{Outcome, Profile, Refusal, STARTUP, Ticket};
use std::collections::BTreeMap;
use std::os::sumi::handle::OwnedHandle;
use sumi_bundle::{
    catalogue::{Catalogue, Location, Origin},
    guest::pin,
    installation::Registry,
};
use sumi_proto::{
    Stamp,
    app::{
        Instance, Intent, Reply,
        control::{Answer, Open, ResultCode as Code},
    },
};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, channel_read,
    channel_write, clock_get, deadline_after, port_create, port_wait, random_get, wait_async,
    wait_one,
};
const ISSUER: u64 = 1;
struct Driver {
    desktop: Option<desktop::Desktop>,
    ending: Option<ending::Control>,
    issuer: Handle,
    launcher: Option<programs::Launcher>,
    tray: tray::Registry,
    inbox: appd::notices::Inbox,
    program_ticket: Option<(u64, u64, u64)>,
    owner: Stamp,
    view: Handle,
    root: Handle,
    parent: Handle,
    port: OwnedHandle,
    generation: u64,
    serial: u64,
    registry: Registry,
    access: access::Access,
    actions: actions::Actions,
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
#[cfg(feature = "desktop-tests")]
pub fn serve(issuer: Handle, root: Handle, view: Handle, parent: Handle) -> Result<(), Error> {
    serve_session(issuer, root, view, parent, None)
}
pub fn serve_session(
    issuer: Handle,
    root: Handle,
    view: Handle,
    parent: Handle,
    control: Option<OwnedHandle>,
) -> Result<(), Error> {
    // Only the launcher's private channel can establish the first stamp.
    wait_one(issuer, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)?;
    let mut b = vec![0; action::MAX];
    let (owner, n, transfer) = read(issuer, &mut b)?;
    let mut d = Driver::new(issuer, root, view, parent, control, owner, false)?;
    d.command(&b[..n], transfer)?;
    d.run()
}
impl Driver {
    fn new(
        issuer: Handle,
        root: Handle,
        view: Handle,
        parent: Handle,
        control: Option<OwnedHandle>,
        owner: Stamp,
        desktop: bool,
    ) -> Result<Self, Error> {
        let mut nonce = [0; 32];
        random_get(&mut nonce)?;
        let generation = u64::from_le_bytes(nonce[..8].try_into().unwrap()).max(1);
        let (access, registry) = access::Access::start(owner.uid, generation, nonce, desktop)?;
        let d = Driver {
            desktop: None,
            ending: control.map(ending::Control::new),
            issuer,
            launcher: None,
            tray: Default::default(),
            inbox: appd::notices::Inbox::new(generation),
            program_ticket: None,
            owner,
            view,
            root,
            parent,
            port: own(port_create()?),
            generation,
            serial: 0,
            registry,
            access,
            actions: Default::default(),
            broker: Broker::new(generation, owner.uid).map_err(|_| Error::Invalid)?,
            pending: Default::default(),
            children: Default::default(),
        };
        if let Some(c) = &d.ending {
            c.arm(raw(&d.port))?
        }
        Ok(d)
    }
    fn answer(&self, serial: u64, instance: u64, result: Code) -> Result<(), Error> {
        Self::answer_to(self.issuer, serial, instance, result)
    }
    fn answer_to(to: Handle, serial: u64, instance: u64, result: Code) -> Result<(), Error> {
        let mut b = [0; 64];
        let n = Answer {
            serial,
            instance,
            result,
        }
        .encode(&mut b)
        .map_err(|_| Error::Invalid)?;
        channel_write(to, &b[..n], &[])
    }
    fn command(&mut self, b: &[u8], transfer: Option<OwnedHandle>) -> Result<(), Error> {
        if b.starts_with(b"ST01") {
            self.attach_tray(b, transfer)?;
            return self.watch_issuer();
        }
        if b.starts_with(b"SL01") {
            self.attach_launcher(b, transfer)?;
            return self.watch_issuer();
        }
        if sumi_proto::Header::decode(b)
            .map_err(|_| Error::Invalid)?
            .ordinal
            == action::ACTION
        {
            let m =
                Message::decode(b, usize::from(transfer.is_some())).map_err(|_| Error::Invalid)?;
            self.action_command(m, transfer)?;
            return self.watch_issuer();
        }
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
            self.permissions(self.issuer, q)?;
            return self.watch_issuer();
        }
        let open = Open::decode(b, usize::from(transfer.is_some())).map_err(|_| Error::Invalid)?;
        if open.serial <= self.serial {
            return Err(Error::Invalid);
        }
        self.serial = open.serial;
        match self.submit(open, transfer, None, None) {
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
    fn submit(
        &mut self,
        open: Open<'_>,
        transfer: Option<OwnedHandle>,
        action: Option<(&Call, &mut Option<Method>)>,
        selected: Option<&appd::programs::Choice>,
    ) -> Result<Ticket, Code> {
        if self.broker.preparing().is_some() || self.broker.committed() {
            return Err(Code::Busy);
        }
        let until = deadline_after(STARTUP);
        let mut catalogue = Catalogue::default();
        let at = Location::new(Origin::Home, open.directory).map_err(|_| Code::Denied)?;
        catalogue
            .scan(Origin::Home, self.root, until)
            .map_err(|_| Code::Failed)?;
        let entry = catalogue.get(&at).map_err(|_| Code::Stale)?;
        if let Some((q, method)) = action {
            *method = Some(appd::actions::validate(
                &entry.manifest,
                action::Caller::User,
                q,
            )?);
        }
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
        let set = pin(self.root, self.view, entry, 8 << 20, until).map_err(|_| Code::Denied)?;
        if selected.is_some_and(|choice| !choice.matches(entry, set.digest())) {
            return Err(Code::Stale);
        }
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
        let program = self
            .registry
            .launch_bound(&at, record, set)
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
        if let Some(d) = &mut self.desktop {
            d.clients.retire(i);
        }
        self.inbox.retire(i);
        self.tray.retire(i);
        self.actions.exports.remove(&i);
        self.access.retire(i);
        self.broker.retire(i);
        self.children.remove(&i);
    }
    fn step(&mut self) -> Result<(), Error> {
        for expired in self.broker.expire(clock_get()) {
            if let Some(d) = &mut self.desktop {
                d.clients.retire(expired);
            }
            self.inbox.retire(expired);
            self.tray.retire(expired);
            self.actions.exports.remove(&expired);
            self.access.retire(expired);
            self.children.remove(&expired);
        }
        self.settle_restores();
        self.settle_shells();
        self.tray.settle(&mut self.broker);
        if let Some(d) = &mut self.desktop {
            d.panel_tickets.retain(|id| self.broker.take(*id).is_none());
            d.clients.expire();
        }
        self.program_reply();
        self.check_exports();
        let mut failed = Vec::new();
        for (&i, child) in &self.children {
            if child.deliver(&mut self.broker).is_err() {
                failed.push(i)
            }
        }
        failed.extend(self.broker.abandoned_starts());
        for i in failed {
            self.retire(i)
        }
        let mut replies = Vec::new();
        self.pending.retain(|id, &mut (serial, instance)| {
            if let Some(result) = self.broker.take(*id) {
                replies.push((*id, serial, instance, code(result)));
                false
            } else {
                true
            }
        });
        for (id, serial, instance, result) in replies {
            self.settle(id, serial, instance, result)?
        }
        Ok(())
    }
    fn run(&mut self) -> Result<(), Error> {
        loop {
            self.step()?;
            self.report_progress()?;
            if self
                .access
                .optional
                .as_ref()
                .is_some_and(|p| p.deadline <= clock_get())
            {
                self.cancel_optional();
            }
            self.inbox
                .protect(self.access.pending.is_some() || self.access.optional.is_some());
            self.tray.notices(self.inbox.preview(clock_get()));
            let key = match port_wait(
                raw(&self.port),
                self.broker
                    .deadline()
                    .unwrap_or(WAIT_FOREVER)
                    .min(self.inbox.deadline())
                    .min(
                        self.desktop
                            .as_ref()
                            .map_or(WAIT_FOREVER, |d| d.clients.deadline()),
                    )
                    .min(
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
            if self.desktop_event(key)? {
                continue;
            }
            if key == ending::KEY {
                if self.end_request()? {
                    return Ok(());
                }
                continue;
            }
            if key == tray::KEY {
                let _ = self.tray_packet();
                continue;
            }
            if key & access::KEY != 0 {
                self.optional_ready(key);
                self.reviewed(key);
                continue;
            }
            if key == programs::KEY {
                // Any failure is scoped to the launcher. No request on
                // this channel can assume the role of the issuer.
                let _ = self.launch_packet();
                continue;
            }
            if key == ISSUER && self.desktop.is_some() {
                self.login_request()?;
                continue;
            }
            if key == ISSUER {
                let mut b = vec![0; action::MAX];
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
            let mut lost = key & 1 == 1 || child.watch(raw(&self.port), false).is_err();
            match result {
                Ok(Incoming::Lifecycle) => (),
                Ok(Incoming::Vote(stamp, q)) => {
                    lost |= self.session_vote(i, stamp, q)?;
                }
                Ok(Incoming::Notice(m, reply))
                    if !lost && self.broker.running().any(|(k, _, ready)| k == i && ready) =>
                {
                    self.post_notice(i, m, reply)
                }
                Ok(Incoming::Tray(m, reply))
                    if !lost && self.broker.running().any(|(k, _, ready)| k == i && ready) =>
                {
                    self.tray.post(i, m, reply, &self.broker)
                }
                Ok(Incoming::Optional(q, reply)) if !lost => self.optional(i, q, reply),
                Ok(Incoming::Action(stamp, m, d)) => {
                    lost |= self.action_response(i, stamp, m, d).is_err()
                }
                _ => lost = true,
            }
            if lost {
                self.retire(i)
            }
        }
    }
}
