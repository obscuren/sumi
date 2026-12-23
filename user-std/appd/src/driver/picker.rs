//! One protected Open or Save As per desktop. The worker never owns the application's
//! reply endpoint. Only the broker can deliver the selected read connection.
use super::*;
use appd::{
    picker::{Publication, SaveAs, Staged},
    policy::Subject,
};
use std::{
    os::sumi::handle::IntoRawHandle,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};
use sumi_abi::{Packet, rights};
use sumi_bundle::catalogue::Entry;
use sumi_proto::{
    dir, kind,
    window::admission::{Evidence, Purpose},
};
use sumi_rt::{handle_duplicate, ns, port_queue};

const LIMIT_NS: u64 = 120_000_000_000;
const FALLBACK_NS: u64 = 250_000_000;

enum Request {
    Open,
    Save { name: String, bytes: Vec<u8> },
}
enum Prepared {
    Open(OwnedHandle, String),
    Save(Staged),
}
enum Step {
    Choosing(Receiver<Option<Prepared>>),
    Publishing(Publication),
}
pub(super) struct Pending {
    instance: Instance,
    subject: Subject,
    reply: Option<OwnedHandle>,
    until: u64,
    step: Step,
    cancelled: Arc<AtomicBool>,
}

impl Pending {
    pub(super) fn deadline(&self) -> u64 {
        // A full port must not strand the worker's result. After cancellation
        // keep the slot until the worker returns, without spinning on expiry.
        let fallback = deadline_after(match self.step {
            Step::Choosing(_) => FALLBACK_NS,
            Step::Publishing(_) => 20_000_000,
        });
        if self.reply.is_some() {
            fallback.min(self.until)
        } else {
            fallback
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

fn directory(view: Handle, path: &str, until: u64) -> Option<OwnedHandle> {
    let (h, k) = ns::open(view, path, dir::DIRECTORY, until).ok()?;
    let folder = own(h);
    (k == kind::DIR).then_some(folder)
}

fn prepare(
    request: Request,
    entry: Entry,
    who: Subject,
    until: u64,
    cancelled: &AtomicBool,
) -> Option<Prepared> {
    // A worker gets its own connection to appd's authenticated namespace.
    // Neither the directory nor the prompt label comes from the request.
    let view = own(ns::root()?);
    let home = std::env::var("HOME").ok()?;
    if !home.starts_with('/') || home == "/" {
        return None;
    }
    let folder = directory(
        raw(&view),
        &format!("{home}/documents"),
        deadline_after(STARTUP).min(until),
    )?;
    if cancelled.load(Ordering::Acquire) || clock_get() >= until {
        return None;
    }
    let app = &entry.manifest.application.id;
    let (choice, destination) = match request {
        Request::Open => {
            let (file, name) =
                appd::picker::browse_until(raw(&view), raw(&folder), app, until, cancelled)
                    .ok()??;
            (Prepared::Open(file, name), None)
        }
        Request::Save { name, bytes } => {
            let before =
                sumi_rt::file::stat_full(raw(&folder), deadline_after(STARTUP).min(until)).ok()?;
            if before.kind != kind::DIR || before.file_id == 0 || before.service_id == 0 {
                return None;
            }
            let mut save = SaveAs::begin_until(
                raw(&view),
                folder,
                app,
                &name,
                bytes.len(),
                until,
                cancelled,
            )
            .ok()??;
            save.write(&bytes).ok()?;
            (
                Prepared::Save(save.stage(until, cancelled).ok()?),
                Some(before),
            )
        }
    };
    if cancelled.load(Ordering::Acquire) || clock_get() >= until {
        return None;
    }

    // Reopen the current bundle and its dependencies after the user chose.
    // The main loop separately checks the live installation generation.
    let path = match entry.location.origin {
        Origin::System => "/applications".to_owned(),
        Origin::Home => format!("{home}/applications"),
    };
    let end = deadline_after(STARTUP).min(until);
    let root = directory(raw(&view), &path, end)?;
    let code = sumi_bundle::guest::pin_code(raw(&root), raw(&view), &entry, 8 << 20, end).ok()?;
    if code.digest() != who.code || code.source() != entry.source {
        return None;
    }
    if let Some(before) = destination {
        // Never follow a replacement directory after the protected prompt.
        let current = directory(raw(&view), &format!("{home}/documents"), end)?;
        let after = sumi_rt::file::stat_full(raw(&current), end).ok()?;
        if after.file_id != before.file_id || after.service_id != before.service_id {
            return None;
        }
    }
    Some(choice)
}

impl Driver {
    fn picker_subject(&self, i: Instance) -> Option<Subject> {
        if i.session != self.generation
            || self.desktop.as_ref()?.locked
            || self.access.pending.is_some()
            || self.access.optional.is_some()
            || self.broker.check_launch().is_err()
        {
            return None;
        }
        let child = self.children.get(&i)?;
        let &(who, _) = self.access.live.get(&i)?;
        let entry = self.access.entries.get(&i)?;
        let record = self.registry.get(&entry.location)?;
        (child.instance == i
            && child.owner.uid == self.owner.uid
            && who.user == self.owner.uid
            && record.installation == who.installation
            && record.code == who.code
            && record.manifest == entry.source
            && self.broker.running().any(|(instance, profile, ready)| {
                instance == i
                    && ready
                    && profile.document
                    && profile.installation == who.installation
            }))
        .then_some(who)
    }

    pub(super) fn pick(&mut self, i: Instance, epoch: u64, serial: u64, reply: OwnedHandle) {
        self.start_picker(i, epoch, serial, Request::Open, reply);
    }
    pub(super) fn save_copy(
        &mut self,
        i: Instance,
        epoch: u64,
        serial: u64,
        name: String,
        bytes: Vec<u8>,
        reply: OwnedHandle,
    ) {
        if bytes.len() > dir::publish::LIMIT
            || name.starts_with('.')
            || !sumi_proto::app::consent::picker::label(&name)
        {
            return;
        }
        self.start_picker(i, epoch, serial, Request::Save { name, bytes }, reply);
    }
    fn start_picker(
        &mut self,
        i: Instance,
        epoch: u64,
        serial: u64,
        request: Request,
        reply: OwnedHandle,
    ) {
        if self.picker.is_some()
            || !matches!(
                wait_one(raw(&reply), SIG_PEER_CLOSED, 0),
                Err(Error::TimedOut)
            )
        {
            return;
        }
        // An old app cannot read the reply. Do not let the user choose in vain.
        if matches!(request, Request::Open) && self.broker.outdated(i) {
            return;
        }
        let Some(subject) = self.picker_subject(i) else {
            return;
        };
        let proof = Evidence {
            purpose: match request {
                Request::Open => Purpose::Open,
                Request::Save { .. } => Purpose::SaveAs,
            },
            epoch,
            serial,
        };
        if self.children[&i]
            .exchange(proof, deadline_after(STARTUP))
            .is_err()
        {
            return;
        }
        let entry = self.access.entries[&i].clone();
        let wake = handle_duplicate(raw(&self.port), rights::WRITE)
            .ok()
            .map(own);
        let (send, result) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let until = deadline_after(LIMIT_NS);
        if thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                let file = prepare(request, entry, subject, until, &stop);
                if send.send(file).is_ok()
                    && let Some(port) = wake
                {
                    let _ = port_queue(raw(&port), &Packet::default());
                }
            })
            .is_ok()
        {
            self.picker = Some(Pending {
                instance: i,
                subject,
                reply: Some(reply),
                until,
                step: Step::Choosing(result),
                cancelled,
            });
        }
    }

    pub(super) fn settle_pick(&mut self) {
        let Some(mut pending) = self.picker.take() else {
            return;
        };
        if let Some(reply) = &pending.reply
            && (clock_get() >= pending.until
                || self.picker_subject(pending.instance) != Some(pending.subject)
                || !matches!(
                    wait_one(raw(reply), SIG_PEER_CLOSED, 0),
                    Err(Error::TimedOut)
                ))
        {
            pending.cancelled.store(true, Ordering::Release);
            pending.reply = None;
        }
        let result = match &pending.step {
            Step::Choosing(result) => result.try_recv(),
            Step::Publishing(publication) => {
                let Some(reply) = pending.reply.as_ref() else {
                    return;
                };
                match publication.poll() {
                    Ok(false) => self.picker = Some(pending),
                    Ok(true) => {
                        let _ = channel_write(raw(reply), sumi_exchange::picker::SAVE, &[]);
                    }
                    Err(_) => (),
                }
                return;
            }
        };
        match result {
            Err(TryRecvError::Empty) => self.picker = Some(pending),
            Ok(Some(Prepared::Save(staged))) => {
                // No other broker event runs between validation and this
                // single publication. An ambiguous send is never retried.
                if pending.reply.is_some()
                    && clock_get() < pending.until
                    && let Ok(publication) = staged.submit()
                {
                    pending.step = Step::Publishing(publication);
                    pending.until = pending.until.min(deadline_after(STARTUP));
                    self.picker = Some(pending);
                }
            }
            Ok(Some(Prepared::Open(file, name))) => {
                let file = Transfer::document(file, &name);
                if let Some(reply) = pending.reply.take()
                    && let Some(document) = file.details()
                    && let Ok(answer) = sumi_exchange::picker::reply(document)
                    && channel_write(raw(&reply), &answer, &[raw(file.handle())]).is_ok()
                {
                    let _ = file.into_handle().into_raw_handle();
                }
            }
            Ok(None) | Err(TryRecvError::Disconnected) => (),
        }
    }
}
