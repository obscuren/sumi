//! Only the private session issuer can initiate essential review.
//! Keep the verified program in the reservation until review completes.
use super::*;
use crate::consent::Prompt;
use appd::policy::{
    Check, Choice, Ledger, Policy, Response, Review, Rights, Scope, Subject, store,
};
use std::path::PathBuf;
use sumi_bundle::{catalogue::Entry, guest::Program};
use sumi_proto::app::consent as wire;
pub(super) const KEY: u64 = 1 << 63;
pub(super) struct Pending {
    pub(super) ticket: Ticket,
    entry: Entry,
    program: sumi_bundle::code::Bound<Program>,
    id: Review,
    prompt: Prompt,
    check: Check,
}
pub(super) struct Access {
    pub(super) policy: Policy,
    pub(super) dir: PathBuf,
    pub(super) live: BTreeMap<Instance, (Subject, u16)>,
    pub pending: Option<Pending>,
    pub(super) entries: BTreeMap<Instance, Entry>,
    pub(super) optional: Option<super::optional::Optional>,
}
impl Access {
    pub fn start(
        user: u32,
        generation: u64,
        nonce: [u8; 32],
        desktop: bool,
    ) -> Result<(Self, Registry), Error> {
        let dir = PathBuf::from(store::DIRECTORY).join(user.to_string());
        let recovered = if desktop {
            // Only the dedicated login path gets a private, already scoped
            // Kura directory. Require that binding even for the first login.
            std::fs::read_dir(store::DIRECTORY)
                .and_then(|_| std::fs::create_dir_all(&dir))
                .and_then(|_| store::load(&dir, user))
        } else if std::os::sumi::startup::names()
            .iter()
            .any(|name| name == "storage")
        {
            std::fs::create_dir_all(&dir).and_then(|_| store::load(&dir, user))
        } else {
            Err(std::io::ErrorKind::PermissionDenied.into())
        };
        let (registry, ledger) = match recovered {
            Ok(Some((reg, l))) => (reg, Some(l)),
            other => (
                Registry::new(user, nonce).map_err(|_| Error::Invalid)?,
                other.ok().map(|_| Ledger::default()),
            ),
        };
        Ok((
            Self {
                policy: Policy::new(user, generation, ledger),
                dir,
                pending: None,
                entries: BTreeMap::new(),
                optional: None,
                live: BTreeMap::new(),
            },
            registry,
        ))
    }
    pub fn retire(&mut self, i: Instance) {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.ticket.instance == i)
        {
            self.pending = None
        }
        if self
            .optional
            .as_ref()
            .is_some_and(|p| p.check.instance == i)
        {
            self.optional = None;
        }
        self.entries.remove(&i);
        self.live.remove(&i);
        self.policy.retire(i)
    }
}
pub(super) fn mask(rights: &Rights) -> Result<u16, Error> {
    let mut bits = 0;
    for scope in rights {
        bits |= match scope {
            Scope::Overlay => wire::OVERLAY,
            Scope::Desktop => wire::BACKGROUND,
            Scope::Geometry(None) => wire::GEOMETRY,
            _ => return Err(Error::AccessDenied),
        };
    }
    Ok(bits)
}
fn scopes(entry: &Entry) -> Result<Rights, Error> {
    entry
        .manifest
        .permissions
        .essential
        .keys()
        .map(|k| match k.as_str() {
            "overlay" => Ok(Scope::Overlay),
            "desktop" => Ok(Scope::Desktop),
            "geometry" => Ok(Scope::Geometry(None)),
            _ => Err(Error::AccessDenied),
        })
        .collect()
}
impl Driver {
    pub(super) fn authorize(
        &mut self,
        ticket: Ticket,
        entry: Entry,
        program: sumi_bundle::code::Bound<Program>,
        intent: Intent,
        placement: Option<appd::checkpoint::Entry>,
    ) -> Result<(), Error> {
        let r = self.registry.get(&entry.location).ok_or(Error::Invalid)?;
        let requested = scopes(&entry)?;
        let check = Check {
            who: Subject {
                user: self.owner.uid,
                installation: r.installation,
                code: r.code,
            },
            manifest: entry.source,
            instance: ticket.instance,
            declared: requested.clone(),
            requested,
            ceiling: Rights::from([Scope::Overlay, Scope::Desktop, Scope::Geometry(None)]),
            interactive: placement.is_none()
                && matches!(intent, Intent::Launch | Intent::New | Intent::Documents),
        };
        match self.access.policy.check(check.clone(), clock_get()) {
            Response::Allowed(rights) => {
                self.launch(ticket, entry, program, mask(&rights)?, placement)
            }
            Response::Review(id)
                if placement.is_none()
                    && self.picker.is_none()
                    && self.access.pending.is_none()
                    && self.access.optional.is_none() =>
            {
                let (_, missing) = self.access.policy.pending(id).ok_or(Error::Invalid)?;
                let explanation = appd::policy::review::explanation(
                    missing,
                    &entry.manifest.permissions.essential,
                )
                .ok_or(Error::AccessDenied)?;
                let q = wire::Review {
                    token: wire::Token {
                        session: id.session,
                        number: id.number,
                    },
                    rights: mask(missing)?,
                    system: entry.location.origin == Origin::System,
                    code: r.code,
                    name: &entry.manifest.application.name,
                    id: &entry.manifest.application.id,
                    explanation: &explanation,
                };
                let prompt = Prompt::begin(self.view, q)?;
                prompt.watch(raw(&self.port), KEY | id.number)?;
                // The launcher waits longer than this and four times `STARTUP`
                // together: `ANSWER` in sumi-shell/src/guest/launcher.rs.
                self.broker
                    .hold(ticket, deadline_after(121_000_000_000))
                    .map_err(|_| Error::Invalid)?;
                self.access.pending = Some(Pending {
                    ticket,
                    entry,
                    program,
                    id,
                    prompt,
                    check,
                });
                Ok(())
            }
            _ => Err(Error::AccessDenied),
        }
    }
    pub(super) fn reviewed(&mut self, key: u64) {
        if !self
            .access
            .pending
            .as_ref()
            .is_some_and(|p| (KEY | p.id.number) == key)
        {
            return;
        }
        let Pending {
            ticket,
            entry,
            program,
            id,
            prompt,
            check,
        } = self.access.pending.take().unwrap();
        let choice = match prompt.finish() {
            Ok(wire::Choice::Once) => Choice::Once,
            Ok(wire::Choice::Remember) => Choice::Remember,
            Ok(wire::Choice::Deny) => Choice::Deny,
            _ => Choice::Cancel,
        };
        let current = self.current(&entry, &check);
        let mut result = Outcome::Cancelled;
        if current {
            let response = self
                .access
                .policy
                .answer(id, &check, choice, clock_get(), |ledger| {
                    store::save(&self.access.dir, &self.registry, ledger).is_ok()
                });
            match response {
                Response::Allowed(rights) => {
                    let until = deadline_after(STARTUP);
                    // The icon was there before the question, but `current` does
                    // not ask for it again.
                    if let Ok(bits) = mask(&rights)
                        && self.broker.hold(ticket, until).is_ok()
                        && self.icon(&entry, until).is_ok()
                        && self.launch(ticket, entry, program, bits, None).is_ok()
                    {
                        return;
                    }
                    // It never ran, so it did not end either.
                    result = Outcome::Replied(Reply::Failed);
                }
                Response::Storage => {
                    // A write of uncertain durability disables every live extra.
                    self.narrow(None);
                    result = Outcome::Denied;
                }
                Response::Denied => result = Outcome::Denied,
                _ => (),
            }
        }
        self.access.retire(ticket.instance);
        self.broker.reject(ticket.instance, result);
    }
    fn launch(
        &mut self,
        ticket: Ticket,
        entry: Entry,
        program: sumi_bundle::code::Bound<Program>,
        bits: u16,
        placement: Option<appd::checkpoint::Entry>,
    ) -> Result<(), Error> {
        let r = self.registry.get(&entry.location).ok_or(Error::Invalid)?;
        let subject = Subject {
            user: self.owner.uid,
            installation: r.installation,
            code: r.code,
        };
        let until = deadline_after(STARTUP);
        let data = self
            .access
            .policy
            .data_root(self.desktop.is_some(), &self.access.dir)
            .map_err(|_| Error::AccessDenied)?;
        let root = self
            .applications(entry.location.origin, until)
            .map_err(|_| Error::AccessDenied)?;
        let (narrow, scratch) = crate::files::view(
            self.view,
            root.as_ref().map(raw).unwrap_or(self.root),
            &entry.location.directory,
            data,
            &subject.installation,
            until,
        )?;
        let window = (!matches!(
            ticket.startup.map(|p| p.event),
            Some(sumi_proto::app::Event::Context(Intent::Login))
        ))
        .then_some((self.view, bits));
        let (exchange, clipboard) = if self.desktop.is_some() && window.is_some() {
            let (a, b) = sumi_rt::channel_create()?;
            (Some(own(a)), Some(own(b)))
        } else {
            (None, None)
        };
        let mut bookmark = None;
        if window.is_some()
            && self.desktop.is_some()
            && entry.manifest.lifecycle.restore_documents
            && desktop::reopen::settings().documents
        {
            let mut id = [0; 32];
            if random_get(&mut id).is_ok() && id != [0; 32] {
                bookmark = Some(id);
            }
        }
        let mut child = ChildJob::interactive(
            self.parent,
            program,
            &entry.manifest.application.executable,
            narrow,
            window,
            ticket,
            &mut self.broker,
            Interactive {
                clipboard,
                bookmark,
                previous: bookmark.and_then(|_| placement.and_then(|p| p.document)),
                placement: placement.map(|p| p.placement),
                ..Default::default()
            },
        )?;
        child.scratch = Some(scratch);
        child.watch(raw(&self.port), true)?;
        if let (Some(d), Some(end)) = (&mut self.desktop, exchange) {
            d.clients.attach_application(&child, raw(&self.port), end)?;
        }
        self.access.live.insert(
            ticket.instance,
            (subject, if window.is_some() { bits } else { 0 }),
        );
        self.access.entries.insert(ticket.instance, entry);
        self.children.insert(ticket.instance, child);
        Ok(())
    }
}
