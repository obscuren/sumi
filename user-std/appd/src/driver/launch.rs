//! All named opens use the catalogue held by this session. The source
//! comes from an authenticated channel, never a field in a client packet.
use super::*;
use sumi_bundle::{catalogue::Entry, code::CodeSet, guest::Program, installation::Record};

pub(super) enum Source<'a> {
    Issuer,
    Application,
    Fude,
    Launcher(&'a appd::programs::Choice),
    Action(&'a Call, &'a mut Option<Method>),
}

// System here means the immutable boot catalogue opened by desktop::serve.
// A mutable catalogue must always use snapshots, even for an administrator.
pub(super) fn pin(
    root: Handle,
    view: Handle,
    e: &Entry,
    limit: u64,
    until: u64,
) -> sumi_bundle::Result<CodeSet<Program>> {
    match e.location.origin {
        Origin::System => sumi_bundle::guest::pin_boot(root, e, limit, until),
        Origin::Home => sumi_bundle::guest::pin(root, view, e, limit, until),
    }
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
        let origin = if self.desktop.is_some() {
            Origin::System
        } else {
            Origin::Home
        };
        let at = Location::new(origin, open.directory).map_err(|_| Code::Denied)?;
        let selected = match source {
            Source::Launcher(choice) => Some(choice),
            Source::Fude
                if !matches!(open.intent, Intent::Launch | Intent::Reopen | Intent::Quit) =>
            {
                return Err(Code::Unsupported);
            }
            _ => None,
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
            let set = pin(
                self.root,
                self.view,
                &d.entry,
                4 << 20,
                deadline_after(STARTUP),
            )
            .map_err(|_| Code::Stale)?;
            self.registry
                .launch_static(&at, &d.record, set)
                .map_err(|_| Code::Stale)?;
            return self.reserve_open(
                terminal_profile(&d.record),
                open,
                None,
                deadline_after(STARTUP),
            );
        }
        let until = deadline_after(STARTUP);
        let mut catalogue = Catalogue::default();
        catalogue
            .scan(origin, self.root, until)
            .map_err(|_| Code::Failed)?;
        let entry = catalogue.get(&at).map_err(|_| Code::Stale)?;
        if let Source::Action(q, method) = source {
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
        let ticket = self.reserve_open(profile, open, transfer, until)?;
        if ticket.startup.is_some()
            && let Err(e) = self.authorize(ticket, entry.clone(), program, open.intent)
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
        Ok(ticket)
    }

    fn reserve_open(
        &mut self,
        profile: Profile,
        open: Open<'_>,
        transfer: Option<OwnedHandle>,
        until: u64,
    ) -> Result<Ticket, Code> {
        let target = (open.target != 0).then_some(Instance {
            session: self.generation,
            serial: open.target,
        });
        self.broker.admit(
            Destination::Bundle(profile, target),
            open.intent,
            clock_get(),
            until,
            transfer,
        )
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
