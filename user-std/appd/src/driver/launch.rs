//! All named opens use the catalogue held by this session. The source
//! comes from an authenticated channel, never a field in a client packet.
use super::catalogue::refusal;
use super::*;
use appd::checkpoint::{Entry as Saved, Snapshot};
use appd::opening::{Named, Unstarted};
use open::{Chosen, Guest};
use sumi_bundle::{
    catalogue::Entry,
    code::{Bound, CodeSet},
    guest::Program,
    installation::Record,
};

pub(super) enum Source<'a> {
    Issuer,
    Application,
    Fude,
    Launcher(&'a appd::programs::Choice),
    Action {
        call: &'a Call,
        method: &'a mut Option<Method>,
    },
}

pub(super) fn terminal_profile(record: &Record) -> Profile {
    Profile {
        installation: record.installation,
        multiple: true,
        document: false,
        background: false,
    }
}
impl Driver {
    /// Every way to an app but two. A file, or a start by `open`, goes through
    /// a worker first (`open.rs`) and then to `submit_chosen`. A request of `tell`
    /// goes to `submit_running`.
    pub(super) fn submit(
        &mut self,
        open: Open<'_>,
        transfer: Option<OwnedHandle>,
        source: Source<'_>,
    ) -> Result<Ticket, Code> {
        self.broker.check_launch()?;
        if open.intent == Intent::Documents {
            return Err(Code::Unsupported);
        }
        let selected = match source {
            Source::Launcher(choice) => Some(choice),
            Source::Fude
                if !matches!(open.intent, Intent::Launch | Intent::Reopen | Intent::Quit) =>
            {
                return Err(Code::Unsupported);
            }
            _ => None,
        };
        let until = deadline_after(STARTUP);
        let catalogue = self.catalogue(until)?;
        let at = if let Some(choice) = selected {
            if choice.installation.is_some_and(|generation| {
                self.registry
                    .get(&choice.location)
                    .is_none_or(|r| r.installation != generation)
            }) {
                return Err(Code::Stale);
            }
            choice.location.clone()
        } else {
            appd::programs::bare(
                &catalogue,
                self.desktop.as_ref().map(|d| &d.entry.location),
                open.directory,
            )?
        };
        if let Some(d) = &self.desktop
            && d.entry.location == at
        {
            if matches!(source, Source::Application) {
                return Err(Code::Denied);
            }
            if selected.is_some_and(|choice| !choice.matches(&d.entry, d.record.code)) {
                return Err(Code::Stale);
            }
            if open.intent == Intent::Launch && open.target == 0 {
                return self.open_terminal(None);
            }
            if !matches!(open.intent, Intent::Reopen | Intent::Quit) {
                return Err(Code::Unsupported);
            }
            // A live request can never manufacture a second terminal or
            // receive its shell handles. Revalidate the system identity.
            let set =
                sumi_bundle::guest::pin_boot(self.root, &d.entry, 4 << 20, deadline_after(STARTUP))
                    .map_err(|_| Code::Stale)?;
            self.registry
                .launch_static(&at, &d.record, set)
                .map_err(|_| Code::Stale)?;
            return self.broker.admit(
                Destination::Bundle(terminal_profile(&d.record), self.target(&open)),
                open.intent,
                clock_get(),
                deadline_after(STARTUP),
                None,
            );
        }
        let entry = catalogue.get(&at).map_err(|_| Code::Stale)?;
        if let Source::Action { call, method } = source {
            *method = Some(appd::actions::validate(
                &entry.manifest,
                action::Caller::User,
                call,
            )?);
        }
        // No implicit extras. New rights require the consent service.
        entry
            .manifest
            .supported(appd::opening::PERMISSIONS)
            .map_err(|_| Code::Denied)?;
        let set = self.pin_code(entry, until).map_err(refusal)?;
        if selected.is_some_and(|choice| !choice.matches(entry, set.digest())) {
            return Err(Code::Stale);
        }
        let target = self.target(&open);
        let transfer = transfer.map(Transfer::connection);
        self.admit(entry, set, target, open.intent, until, transfer)
            .map_err(refusal)
    }

    /// A request of `tell` goes to the copy that runs and to nothing else. It
    /// does not look at the bundle, which may have been replaced or removed since
    /// that copy started. So it can neither start an app nor register the new
    /// bundle, which takes the remembered rights of the old one. That is for
    /// whoever reads the folders next.
    pub(super) fn submit_running(
        &mut self,
        i: Instance,
        intent: Intent,
        transfer: Option<OwnedHandle>,
    ) -> Result<Ticket, Code> {
        self.broker.admit(
            Destination::Live(i),
            intent,
            clock_get(),
            deadline_after(STARTUP),
            transfer.map(Transfer::connection),
        )
    }
    /// The app that `tell` means by `name`, and by `number` unless that is 0.
    pub(super) fn running(&self, name: &str, number: u64) -> Result<(Instance, &Entry), Code> {
        let copies = self
            .copies()
            .map(|(i, _, _, e)| (i.serial, &e.location, (i, e)));
        appd::programs::running(copies, number, name)
    }
    /// All apps that run or are starting, each with what it was started from.
    pub(super) fn copies(&self) -> impl Iterator<Item = (Instance, Profile, bool, &Entry)> {
        self.broker.running().filter_map(|(i, p, ready)| {
            self.children.get(&i)?;
            let entry = match &self.desktop {
                Some(d) if p.installation == d.record.installation => &d.entry,
                _ => self.access.entries.get(&i)?,
            };
            Some((i, p, ready, entry))
        })
    }

    /// Give the app what `appd::opening` decided on. The file is one that a
    /// worker has limited, and goes with its real name.
    pub(super) fn submit_chosen(
        &mut self,
        app: &Chosen,
        file: Option<Named<Guest>>,
    ) -> Result<Ticket, Unstarted> {
        self.broker.check_launch().map_err(Unstarted::Submit)?;
        let until = deadline_after(STARTUP);
        if let Some(d) = &self.desktop
            && d.entry.location == app.at
        {
            // `appd::opening` never chooses it for a file. If it did, the file
            // must not be lost without a word.
            if file.is_some() {
                return Err(Unstarted::Submit(Code::Unsupported));
            }
            return self.open_terminal(None).map_err(Unstarted::Submit);
        }
        let list = self.openings.scans.newest();
        let list = list.ok_or(Unstarted::Submit(Code::Stale))?;
        self.reclaim(&list, until).map_err(Unstarted::Submit)?;
        let entry = app.entry(&list)?;
        let set = self.pin_code(entry, until)?;
        let transfer = file.map(|f| Transfer::document(f.file.into_inner().0, &f.name));
        self.admit(entry, set, None, app.intent(), until, transfer)
    }

    /// `set` comes from `pin_code`. If the app starts for this request, its icon
    /// is checked here. Nothing else happens between that and the reservation.
    fn admit(
        &mut self,
        entry: &Entry,
        set: CodeSet<Program>,
        target: Option<Instance>,
        intent: Intent,
        until: u64,
        transfer: Option<Transfer<OwnedHandle>>,
    ) -> Result<Ticket, Unstarted> {
        // For a bundle that has changed this makes a new installation. The old one
        // loses its remembered rights and a copy that still runs loses its live
        // extras, or is ended if they cannot be taken from it. So `route` comes
        // after it.
        self.register(entry, &set).map_err(Unstarted::Submit)?;
        let at = &entry.location;
        let record = self.registry.get(at);
        let record = record.ok_or(Unstarted::Submit(Code::Stale))?;
        let profile = Self::profile(entry, record);
        let destination = self
            .broker
            .route(profile, target, intent, || self.icon(entry, until))?;
        let program = self
            .registry
            .launch_bound(at, record, set)
            .map_err(|_| Unstarted::Submit(Code::Stale))?;
        let ticket = self
            .broker
            .admit(destination, intent, clock_get(), until, transfer)
            .map_err(Unstarted::Submit)?;
        self.start_verified(ticket, entry, program, intent, None);
        Ok(ticket)
    }

    pub(super) fn profile(entry: &Entry, record: &Record) -> Profile {
        Profile {
            installation: record.installation,
            multiple: !entry.manifest.lifecycle.single_instance,
            document: !entry.manifest.files.accepts.is_empty(),
            background: entry.manifest.lifecycle.background,
        }
    }

    /// Use placement and an optional opaque private bookmark. Reopen current
    /// code through normal admission, with no transfer or interactive review.
    pub(super) fn restore_installed(
        &mut self,
        snapshot: &mut Snapshot,
        entry: &Entry,
        record: &Record,
        role: u64,
        until: u64,
    ) -> Option<(Ticket, Saved)> {
        self.broker.check_launch().ok()?;
        if !entry.manifest.lifecycle.restore_geometry
            || entry.source != record.manifest
            || entry.manifest.application.id != record.id
            || (entry.manifest.lifecycle.single_instance
                && self
                    .broker
                    .running()
                    .any(|(_, p, _)| p.installation == record.installation))
        {
            return None;
        }
        let set = self.pin_application(entry, until).ok()?;
        let program = self
            .registry
            .launch_bound(&entry.location, record, set)
            .ok()?;
        let saved = if entry.manifest.lifecycle.restore_documents
            && desktop::reopen::settings().documents
        {
            snapshot.claim(&self.access.dir, record, role, true, &[])
        } else {
            snapshot.claim_geometry(&self.access.dir, record, role)
        }
        .ok()??;
        let ticket = self
            .broker
            .admit(
                Destination::Bundle(Self::profile(entry, record), None),
                Intent::Launch,
                clock_get(),
                until,
                None,
            )
            .ok()?;
        self.start_verified(ticket, entry, program, Intent::Launch, Some(saved));
        Some((ticket, saved))
    }

    fn start_verified(
        &mut self,
        ticket: Ticket,
        entry: &Entry,
        program: Bound<Program>,
        intent: Intent,
        placement: Option<Saved>,
    ) {
        if ticket.startup.is_some()
            && let Err(e) = self.authorize(ticket, entry.clone(), program, intent, placement)
        {
            self.access.retire(ticket.instance);
            self.broker.reject(
                ticket.instance,
                if e == Error::AccessDenied {
                    Outcome::Denied
                } else {
                    Outcome::Replied(Reply::Failed)
                },
            );
        }
    }

    fn target(&self, open: &Open<'_>) -> Option<Instance> {
        (open.target != 0).then_some(Instance {
            session: self.generation,
            serial: open.target,
        })
    }
}

pub(super) struct Pending {
    sender: Instance,
    serial: u64,
    target: u64,
    reply: Option<OwnedHandle>,
}
impl Driver {
    pub(super) fn application_open(
        &mut self,
        sender: Instance,
        q: sumi_exchange::program::ApplicationOpen,
        reply: OwnedHandle,
    ) {
        use sumi_proto::window::admission::{Evidence, Purpose};
        let result = (|| {
            self.broker.check_launch()?;
            if !self.access.entries.contains_key(&sender)
                || !self
                    .broker
                    .running()
                    .any(|(i, _, ready)| i == sender && ready)
            {
                return Err(Code::Denied);
            }
            if self.app_opens.values().any(|p| p.sender == sender) {
                return Err(Code::Busy);
            }
            let proof = Evidence {
                purpose: Purpose::Open,
                epoch: q.epoch,
                serial: q.serial,
            };
            self.children
                .get(&sender)
                .ok_or(Code::Stale)?
                .exchange(proof, deadline_after(STARTUP))
                .map_err(|_| Code::Denied)?;
            let open = Open {
                directory: &q.directory,
                serial: q.serial,
                intent: Intent::Launch,
                target: 0,
            };
            self.submit(open, None, Source::Application)
        })();
        match result {
            Ok(t) => {
                self.app_opens.insert(
                    t.id,
                    Pending {
                        sender,
                        serial: q.serial,
                        target: t.instance.serial,
                        reply: Some(reply),
                    },
                );
            }
            Err(why) => {
                let _ = Self::answer_to(raw(&reply), q.serial, 0, why);
            }
        }
    }
    pub(super) fn settle_app_opens(&mut self) {
        self.app_opens.retain(|&id, p| {
            if !self.children.contains_key(&p.sender) {
                p.reply = None;
            }
            let Some(result) = self.broker.take(id) else {
                return true;
            };
            if let Some(h) = p.reply.take() {
                let _ = Self::answer_to(raw(&h), p.serial, p.target, code(result));
            }
            false
        });
    }
}
