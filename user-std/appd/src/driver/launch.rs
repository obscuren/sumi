//! All named opens use the catalogue held by this session. The source
//! comes from an authenticated channel, never a field in a client packet.
use super::*;
use appd::checkpoint::{Entry as Saved, Snapshot};
use sumi_bundle::{catalogue::Entry, code::Bound, guest::Program, installation::Record};

pub(super) enum Source<'a> {
    Issuer,
    Application,
    Fude,
    Default(&'a sumi_bundle::catalogue::Location, &'a Record, &'a str),
    Launcher(&'a appd::programs::Choice),
    Action {
        call: &'a Call,
        method: &'a mut Option<Method>,
        /// Whether the app may be started for it.
        starts: bool,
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
    pub(super) fn submit(
        &mut self,
        open: Open<'_>,
        transfer: Option<OwnedHandle>,
        source: Source<'_>,
    ) -> Result<Ticket, Code> {
        self.broker.check_launch()?;
        let selected = match source {
            Source::Launcher(choice) => Some(choice),
            Source::Fude
                if !matches!(
                    open.intent,
                    Intent::Launch | Intent::Reopen | Intent::Quit | Intent::Documents
                ) =>
            {
                return Err(Code::Unsupported);
            }
            _ => None,
        };
        let until = deadline_after(STARTUP);
        let catalogue = self.catalogue(until)?;
        let at = if let Source::Default(at, record, _) = source {
            if open.intent != Intent::Documents || self.registry.get(at) != Some(record) {
                return Err(Code::Stale);
            }
            at.clone()
        } else if let Some(choice) = selected {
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
        let preferred = if let Source::Default(_, record, mime) = source {
            Some((record, mime))
        } else {
            None
        };
        let mut starts = true;
        if let Source::Action {
            call,
            method,
            starts: allowed,
        } = source
        {
            starts = allowed;
            *method = Some(appd::actions::validate(
                &entry.manifest,
                action::Caller::User,
                call,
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
        let set = self.pin_application(entry, until)?;
        if selected.is_some_and(|choice| !choice.matches(entry, set.digest())) {
            return Err(Code::Stale);
        }
        if let Some((record, mime)) = preferred
            && (record.manifest != entry.source
                || record.code != set.digest()
                || !entry.manifest.files.accepts.iter().any(|t| t == mime))
        {
            return Err(Code::Stale);
        }
        self.register(entry, &set)?;
        let record = self.registry.get(&at).ok_or(Code::Stale)?;
        let program = self
            .registry
            .launch_bound(&at, record, set)
            .map_err(|_| Code::Stale)?;
        let profile = Self::profile(entry, record);
        let transfer = transfer.map(|h| {
            if open.intent == Intent::Documents {
                // No caller sends the file's name yet, so the app gets a fixed one.
                Transfer::document(h, sumi_proto::app::UNNAMED)
            } else {
                Transfer::connection(h)
            }
        });
        let target = self.target(&open);
        let destination = if starts {
            Destination::Bundle(profile, target)
        } else {
            Destination::Running(profile, target)
        };
        let ticket = self
            .broker
            .admit(destination, open.intent, clock_get(), until, transfer)?;
        self.start_verified(ticket, entry, program, open.intent, None);
        Ok(ticket)
    }

    fn profile(entry: &Entry, record: &Record) -> Profile {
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
