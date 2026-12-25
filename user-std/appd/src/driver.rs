//! Session driver shared with the disposable boot. The issuer and root
//! are inherited from the login authority and never given to children.
//! No public name service can create a session. Each port key identifies
//! one instance for the entire generation, including after process death.
mod access;
mod actions;
pub(super) mod desktop;
mod ending;
#[cfg(feature = "desktop-tests")]
pub(super) mod sdk;
use sumi_proto::app::action::{self, Call, Message, Method};
mod inspect;
mod launch;
use appd::launch::Destination;
mod catalogue;
use launch::Source;
mod notices;
mod open;
mod optional;
mod picker;
mod programs;
mod tray;
mod watches;
use super::guest::*;
use appd::{Outcome, Profile, Refusal, STARTUP, Ticket, delivery::Transfer, reads::FRONT_NS};
use std::collections::BTreeMap;
use std::os::sumi::handle::OwnedHandle;
use sumi_bundle::{
    catalogue::{Catalogue, Location, Origin},
    installation::Registry,
};
use sumi_exchange::open::Request;
use sumi_proto::{
    NOT_FOUND, Stamp,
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
    #[cfg(feature = "desktop-tests")]
    sdk: Option<sdk::Run>,
    desktop: Option<desktop::Desktop>,
    ending: Option<ending::Control>,
    issuer: Handle,
    launcher: Option<programs::Launcher>,
    watches: watches::Watches,
    tray: tray::Registry,
    picker: Option<picker::Pending>,
    inbox: appd::notices::Inbox,
    app_opens: BTreeMap<u64, launch::Pending>,
    openings: open::Openings,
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
        Outcome::Replied(Reply::Unsupported) | Outcome::Outdated => Code::Unsupported,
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
            #[cfg(feature = "desktop-tests")]
            sdk: None,
            desktop: None,
            ending: control.map(ending::Control::new),
            issuer,
            launcher: None,
            watches: Default::default(),
            tray: Default::default(),
            picker: None,
            inbox: appd::notices::Inbox::new(generation),
            app_opens: Default::default(),
            openings: Default::default(),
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
        if b.starts_with(Request::PREFIX) {
            let q =
                Request::decode(b, usize::from(transfer.is_some())).map_err(|_| Error::Invalid)?;
            if q.serial() <= self.serial {
                return Err(Error::Invalid);
            }
            self.serial = q.serial();
            self.begin_issued(&q, transfer);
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
        let handles = usize::from(transfer.is_some());
        let open = Open::decode(b, handles).map_err(|_| Error::Invalid)?;
        if open.serial <= self.serial {
            return Err(Error::Invalid);
        }
        self.serial = open.serial;
        match self.submit(open, None, Source::Issuer) {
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
    fn retire(&mut self, i: Instance) {
        if let Some(d) = &mut self.desktop {
            d.clients.retire(i);
        }
        self.sheet_ended(i);
        self.inbox.retire(i);
        self.tray.retire(i);
        self.actions.exports.remove(&i);
        self.access.retire(i);
        self.broker.retire(i);
        self.children.remove(&i);
    }
    fn step(&mut self) -> Result<(), Error> {
        // For all of them together, so that a slow `windowd` holds nothing up longer.
        let until = deadline_after(FRONT_NS);
        let children = &self.children;
        let shown = |i| children.get(&i).map_or(Err(NOT_FOUND), |c| c.shown(until));
        let now = clock_get();
        for i in self.broker.expire(now, shown) {
            if let Some(c) = self.children.get(&i) {
                self.broker.tell(now, || c.late(until))
            }
            // Session has recorded Expired or Uncertain already. Release
            // the same platform resources as any other departing instance.
            self.sheet_hangs(i);
            self.retire(i);
        }
        self.advance_all();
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
        // next() can finish unsupported or expired requests synchronously,
        // and a failed send can retire a job. Drain those outcomes before
        // sleeping, even if nobody else sends a message.
        self.settle_restores();
        self.settle_pick();
        self.settle_shells();
        // An app whose caller went with one of the shells does not start, and
        // its question to the user does not stay on the screen.
        for i in self.broker.abandoned_starts().collect::<Vec<_>>() {
            self.retire(i)
        }
        self.tray.settle(&mut self.broker);
        if let Some(d) = &mut self.desktop {
            // A disconnected shell may have left a typed result in flight.
            // Drain the ticket and drop any transfer without forwarding it.
            d.panel_tickets.retain(|id| {
                let Some(result) = self.broker.take(*id) else {
                    return true;
                };
                let _ = self.actions.finish(None, *id, 0, 0, code(result));
                false
            });
            d.clients.expire();
        }
        self.program_reply();
        self.settle_app_opens();
        self.settle_issued();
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
            #[cfg(feature = "desktop-tests")]
            if self.sdk_progress()? {
                return Ok(());
            }
            self.settle_starter();
            self.report_progress()?;
            if self
                .access
                .optional
                .as_ref()
                .is_some_and(|p| p.deadline <= clock_get())
            {
                self.cancel_optional();
            }
            self.inbox.protect(
                self.picker.is_some()
                    || self.access.pending.is_some()
                    || self.access.optional.is_some(),
            );
            self.tray.notices(self.inbox.preview(clock_get()));
            if let Some(d) = &mut self.desktop {
                if !self.tray.connected() {
                    d.tray_width(0);
                }
                if self.launcher.is_none() {
                    d.clear_pins(true);
                }
            }
            let packet = match port_wait(
                raw(&self.port),
                self.broker
                    .deadline()
                    .unwrap_or(WAIT_FOREVER)
                    .min(self.inbox.deadline())
                    .min(self.opening_deadline())
                    .min(
                        self.picker
                            .as_ref()
                            .map_or(WAIT_FOREVER, picker::Pending::deadline),
                    )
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
                Ok(p) => p,
                Err(Error::TimedOut) => continue,
                Err(e) => return Err(e),
            };
            // A client may have timed out or failed to enqueue Release while
            // we slept. Reclaim its slots before any new admission, including
            // a primary root in another job competing for the global limit.
            for child in self.children.values_mut() {
                child.reap_roots();
            }
            // Drain invalidation before a concurrently queued Open.
            if self.watches.take() {
                self.invalidate_programs();
            }
            // The storage alert worker's events (6I-11c).
            self.kura_step();
            if packet.kind == sumi_abi::PACKET_USER {
                continue;
            }
            let key = packet.key;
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
                Ok(Incoming::Publish(epoch, serial, name, data, reply)) if !lost => {
                    self.save_copy(i, epoch, serial, name, data, reply)
                }
                Ok(Incoming::Pick(epoch, serial, reply)) if !lost => {
                    self.pick(i, epoch, serial, reply)
                }
                Ok(Incoming::Root(q, reply)) if !lost => {
                    use sumi_exchange::root::Request;
                    use sumi_proto::window::admission::{Evidence, Purpose};
                    match (q, reply) {
                        (Request::Release { generation, launch }, None) => {
                            if let Some(job) = self.children.get_mut(&i) {
                                job.release_root((generation, launch));
                            }
                        }
                        (
                            Request::Create { epoch, serial }
                            | Request::CreateTracked { epoch, serial },
                            Some(reply),
                        ) if self.desktop.as_ref().is_some_and(|d| !d.locked)
                            && self.broker.check_launch().is_ok()
                            && self.access.entries.contains_key(&i)
                            && self.broker.running().any(|(k, _, ready)| k == i && ready) =>
                        {
                            if let Some(job) = self.children.get_mut(&i) {
                                let _ = job.add_root(
                                    self.view,
                                    Evidence {
                                        purpose: Purpose::Open,
                                        epoch,
                                        serial,
                                    },
                                    reply,
                                    matches!(q, Request::CreateTracked { .. }),
                                );
                            }
                        }
                        _ => (),
                    }
                }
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
                Ok(Incoming::Open(q, reply)) if !lost => self.application_open(i, q, reply),
                Ok(Incoming::Optional(q, reply)) if !lost => self.optional(i, q, reply),
                Ok(Incoming::Action(stamp, m, d)) => {
                    lost |= self.action_response(i, stamp, m, d).is_err()
                }
                _ => lost = true,
            }
            if lost {
                // In the disposable acceptance image a failed lifecycle
                // assertion must prevent the next launch from succeeding.
                #[cfg(feature = "application-check")]
                self.children
                    .get_mut(&i)
                    .ok_or(Error::Invalid)?
                    .expect_success(deadline_after(STARTUP))?;
                #[cfg(feature = "desktop-tests")]
                if self.sdk.is_some() {
                    let child = self.children.remove(&i).ok_or(Error::Invalid)?;
                    child.finish(&mut self.broker, deadline_after(STARTUP))?;
                }
                self.retire(i)
            }
        }
    }
}
