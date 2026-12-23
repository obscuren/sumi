//! Mutable roots are opened afresh through the authenticated session view.
//! Only the reserved terminal ever uses Driver::root on a desktop.
use super::*;
use appd::opening::Unstarted;
use appd::policy::{Check, Subject, store};
use std::{io::Write, rc::Rc};
use sumi_bundle::{catalogue::Entry, code::CodeSet, guest, guest::Program, installation::Record};
use sumi_exchange::program::Message as Request;

fn applications_path(origin: Origin) -> Result<String, Code> {
    Ok(match origin {
        Origin::System => "/applications".to_owned(),
        Origin::Home => format!(
            "{}/applications",
            std::env::var("HOME").map_err(|_| Code::Denied)?
        ),
    })
}

fn applications(view: Handle, origin: Origin, until: u64) -> Result<OwnedHandle, Code> {
    let path = applications_path(origin)?;
    match sumi_rt::ns::open(view, &path, sumi_proto::dir::DIRECTORY, until) {
        Ok((h, _)) => Ok(own(h)),
        Err(sumi_proto::NOT_FOUND) => Err(Code::Stale),
        Err(_) => Err(Code::Failed),
    }
}
/// Makes `~/applications` if it is missing, as the user, for `cp -r` to copy an app
/// into. Whatever goes wrong, the session goes on.
pub(super) fn make_applications(view: Handle) {
    use sumi_proto::{NOT_FOUND, dir::DIRECTORY};
    use sumi_rt::ns;
    let until = deadline_after(appd::home::TIME);
    // Without a home there is no place for it, which `applications` reports.
    let home = std::env::var("HOME").ok().filter(|h| h.starts_with('/'));
    let look = || {
        let home = home.as_ref().ok_or(NOT_FOUND)?;
        let (h, kind) = ns::open(view, &format!("{home}/applications"), 0, until)?;
        drop(own(h));
        Ok(kind)
    };
    let make = || {
        let home = home.as_ref().ok_or(NOT_FOUND)?;
        let parent = own(ns::open(view, home, DIRECTORY, until)?.0);
        crate::files::mkdir(raw(&parent), "applications", appd::home::MODE, until)
    };
    if let Err(why) = appd::home::applications(look, make) {
        // Unlike `eprintln`, this cannot fail if nobody reads the log.
        let _ = writeln!(std::io::stderr(), "appd: {why}");
    }
}
/// Both folders of apps. One that is missing has none. One that cannot be read
/// is not online in the list. Also called by the workers in `open.rs`.
pub(super) fn folders(view: Handle, until: u64) -> Catalogue {
    let mut list = Catalogue::default();
    for origin in [Origin::System, Origin::Home] {
        let _ = match applications(view, origin, until) {
            Ok(root) => list.scan(origin, raw(&root), until),
            Err(Code::Stale) => list.refresh(origin, []),
            Err(_) => continue,
        };
    }
    list
}

/// For all the code of one app.
const CODE_MAX: u64 = 8 << 20;

pub(super) fn refusal(why: Unstarted) -> Code {
    match why {
        Unstarted::Submit(code) => code,
        Unstarted::Code(_) => Code::Denied,
    }
}

impl Driver {
    // None represents the inherited fixture connection, never a fallback
    // when the login user's real directory cannot be opened.
    pub(super) fn applications(
        &self,
        origin: Origin,
        until: u64,
    ) -> Result<Option<OwnedHandle>, Code> {
        if self.desktop.is_none() {
            return Ok(None);
        }
        applications(self.view, origin, until).map(Some)
    }

    /// Reads the folders here, on the main loop.
    pub(super) fn scan(&self, until: u64) -> Catalogue {
        if self.desktop.is_some() {
            return folders(self.view, until);
        }
        // The disposable boot has one folder of its own and none of the system.
        let mut list = Catalogue::default();
        let _ = list.refresh(Origin::System, []);
        let _ = list.scan(Origin::Home, self.root, until);
        list
    }

    pub(super) fn catalogue(&mut self, until: u64) -> Result<Rc<Catalogue>, Code> {
        let list = self.openings.scans.numbers().read(|| self.scan(until));
        let list = self.openings.scans.finish(list);
        let list = list.map_err(|_| Code::Failed)?;
        self.reclaim(&list, until)?;
        Ok(list)
    }

    /// Forget the installations that are gone from a newly read list. Every way
    /// to start an app does this first, before it can issue a new generation.
    pub(super) fn reclaim(&mut self, list: &Catalogue, until: u64) -> Result<(), Code> {
        if let Some(d) = &self.desktop {
            let removed = appd::programs::removals(list, &self.registry, &d.entry.location);
            for at in removed {
                if clock_get() >= until {
                    return Err(Code::Expired);
                }
                let old = self.registry.remove(&at);
                self.persist(old)?;
            }
        }
        Ok(())
    }

    /// All that a start needs.
    pub(super) fn pin_application(
        &self,
        entry: &Entry,
        until: u64,
    ) -> Result<CodeSet<Program>, Unstarted> {
        self.bundle(entry, until, |root| {
            guest::pin(root, self.view, entry, CODE_MAX, until)
        })
    }
    /// Without the icon, which only a new process needs. Before one starts, ask
    /// for [`Driver::icon`].
    pub(super) fn pin_code(
        &self,
        entry: &Entry,
        until: u64,
    ) -> Result<CodeSet<Program>, Unstarted> {
        self.bundle(entry, until, |root| {
            guest::pin_code(root, self.view, entry, CODE_MAX, until)
        })
    }
    pub(super) fn icon(&self, entry: &Entry, until: u64) -> Result<(), Unstarted> {
        self.bundle(entry, until, |root| guest::icon(root, entry, until))
    }
    fn bundle<T>(
        &self,
        entry: &Entry,
        until: u64,
        read: impl FnOnce(Handle) -> sumi_bundle::Result<T>,
    ) -> Result<T, Unstarted> {
        let root = self.applications(entry.location.origin, until);
        let root = root.map_err(Unstarted::Submit)?;
        read(root.as_ref().map(raw).unwrap_or(self.root)).map_err(Unstarted::Code)
    }

    pub(super) fn current(&self, entry: &Entry, check: &Check) -> bool {
        self.registry
            .get(&entry.location)
            .is_some_and(|r| r.installation == check.who.installation)
            && self
                .pin_code(entry, deadline_after(STARTUP))
                .is_ok_and(|set| set.digest() == check.who.code && set.source() == check.manifest)
    }

    // Retire a generation before the same path can be published again.
    // The policy store encodes grants by registry index, so remove both
    // together and intersect any still-live window leases.
    fn persist(&mut self, old: Option<Record>) -> Result<(), Code> {
        let dir = &self.access.dir;
        let registry = &self.registry;
        let saved = if let Some(old) = old {
            let who = Subject {
                user: self.owner.uid,
                installation: old.installation,
                code: old.code,
            };
            let saved = self.access.policy.list().is_none()
                || self.access.policy.reset(who, None, |ledger| {
                    store::save(dir, registry, ledger).is_ok()
                });
            self.narrow(Some((who, sumi_proto::app::consent::ALL)));
            saved
        } else {
            self.access
                .policy
                .list()
                .is_none_or(|ledger| store::save(dir, registry, ledger).is_ok())
        };
        if !saved {
            self.access.policy.storage_lost();
            self.cancel_optional();
            if let Some(p) = self.access.pending.take() {
                self.broker.reject(p.ticket.instance, Outcome::Cancelled)
            }
            self.narrow(None);
            return Err(Code::Failed);
        }
        Ok(())
    }

    // Keep the durable generation for a possible retry, but a failed
    // verification must not leave a protected prompt or live extras.
    fn unavailable(&mut self, at: &Location) {
        if self.desktop.is_none() {
            return;
        }
        let Some(record) = self.registry.get(at) else {
            return;
        };
        let who = Subject {
            user: self.owner.uid,
            installation: record.installation,
            code: record.code,
        };
        if self.access.policy.cancel_subject(who)
            || self
                .access
                .live
                .values()
                .any(|(s, bits)| *s == who && *bits != 0)
        {
            self.access.policy.cancel_all();
            self.narrow(Some((who, sumi_proto::app::consent::ALL)));
        }
    }

    pub(super) fn register(&mut self, entry: &Entry, set: &CodeSet<Program>) -> Result<(), Code> {
        if let Some(r) = self.registry.get(&entry.location) {
            if r.code == set.digest() && r.manifest == entry.source {
                return Ok(());
            }
            if self.desktop.is_none() {
                return Err(Code::Stale);
            }
        }
        let (_, old) = self
            .registry
            .install(entry, set)
            .map_err(|_| Code::Failed)?;
        self.persist(old)
    }

    fn refresh(
        &mut self,
        book: &mut appd::programs::Book,
        serial: u64,
        launcher: Option<&Stamp>,
    ) -> Result<Vec<u8>, Code> {
        let until = deadline_after(STARTUP);
        if self.desktop.is_some() {
            for (index, origin) in [Origin::System, Origin::Home].into_iter().enumerate() {
                self.watches.ensure(
                    self.view,
                    raw(&self.port),
                    index,
                    applications_path(origin)?,
                    until,
                );
            }
        }
        let list = self.catalogue(until)?;
        let mut rows = Vec::new();
        let mut invalid = Vec::new();
        for origin in [Origin::System, Origin::Home] {
            for e in list.list(origin) {
                if self
                    .desktop
                    .as_ref()
                    .is_some_and(|d| d.entry.location == e.location)
                {
                    continue;
                }
                if self.desktop.is_some() && self.access.policy.list().is_none() {
                    self.unavailable(&e.location);
                    invalid.push((e.location.clone(), "Private storage unavailable"));
                    continue;
                }
                if e.manifest.supported(appd::opening::PERMISSIONS).is_err() {
                    self.unavailable(&e.location);
                    invalid.push((e.location.clone(), "Check required permissions"));
                    continue;
                }
                let Ok(set) = self.pin_code(e, until) else {
                    self.unavailable(&e.location);
                    invalid.push((e.location.clone(), appd::opening::CODE));
                    continue;
                };
                let generation = if self.desktop.is_some() {
                    self.register(e, &set)?;
                    Some(
                        self.registry
                            .get(&e.location)
                            .ok_or(Code::Stale)?
                            .installation,
                    )
                } else {
                    None
                };
                // One that runs can be shown without its icon, and keeps its rights.
                let icon = || self.icon(e, until);
                let whole = match self.registry.get(&e.location) {
                    Some(r) => {
                        let profile = Self::profile(e, r);
                        let to = self.broker.route(profile, None, Intent::Launch, icon);
                        to.map(drop)
                    }
                    None => icon(),
                };
                if whole.is_err() {
                    invalid.push((e.location.clone(), appd::opening::CODE));
                    continue;
                }
                rows.push((e, Some(set.digest()), generation));
            }
            for (name, _) in list.rejected(origin) {
                if let Ok(at) = Location::new(origin, name)
                    && self.desktop.as_ref().is_none_or(|d| d.entry.location != at)
                {
                    self.unavailable(&at);
                    invalid.push((at, "Check app.toml"));
                }
            }
        }
        if clock_get() >= until {
            return Err(Code::Expired);
        }
        if let Some(d) = &self.desktop {
            rows.insert(
                0,
                (&d.entry, Some(d.record.code), Some(d.record.installation)),
            );
        }
        #[cfg(feature = "application-check")]
        if self.desktop.is_some() {
            self.watches.probe.check(
                self.view,
                &applications_path(Origin::Home)?,
                &mut invalid,
                until,
            );
        }
        let mut items = book.publish(rows, invalid).map_err(|_| Code::Failed)?;
        if let Some(who) = launcher
            && self.desktop.is_some()
        {
            commands(
                self.view,
                who,
                &mut items,
                until.min(deadline_after(250_000_000)),
            );
        }
        let (items, _) =
            sumi_exchange::program::Program::bounded_list(items).map_err(|_| Code::Failed)?;
        Request::List(serial, items)
            .encode()
            .map_err(|_| Code::Failed)
    }

    pub(super) fn list_programs(
        &mut self,
        h: Handle,
        book: &mut appd::programs::Book,
        serial: u64,
        launcher: Option<&Stamp>,
    ) -> Result<(), Error> {
        match self.refresh(book, serial, launcher) {
            Ok(packet) => channel_write(h, &packet, &[]),
            Err(code) => {
                book.invalidate();
                Self::answer_to(h, serial, 0, code)
            }
        }
    }
}

// Optional, metadata-only hints. One directory page per trusted root,
// bounded stat calls and a single absolute deadline across all roots.
// A missing or slow PATH directory cannot fail the bundle catalogue.
fn commands(
    view: Handle,
    who: &Stamp,
    items: &mut Vec<sumi_exchange::program::Program>,
    until: u64,
) {
    use sumi_exchange::program::{COUNT, Program};
    use sumi_proto::{HEADER_LEN, dir, kind};
    use sumi_rt::{call, file, ns};
    if Program::truncated(items) || items.len() >= COUNT {
        return;
    }
    let mut remaining = 128;
    let mut reply = vec![0; HEADER_LEN + 10 + dir::READ_DIR_MAX];
    for path in sumi_config::session_view::COMMAND_PATH.split(':') {
        if clock_get() >= until {
            break;
        }
        let Ok((h, _)) = ns::open(view, path, dir::DIRECTORY, until) else {
            continue;
        };
        let root = own(h);
        let mut req = [0; HEADER_LEN + 8];
        let Ok(n) = (dir::ReadDir { cursor: 0 }).encode(&mut req) else {
            continue;
        };
        let Ok(info) = call(raw(&root), &mut req[..n], &[], &mut reply, &mut [], until) else {
            continue;
        };
        let Ok(page) = dir::ReadDirReply::decode(&reply[..info.bytes as usize]) else {
            continue;
        };
        for e in page.entries.into_iter().take(256) {
            if remaining == 0 || items.len() >= COUNT || clock_get() >= until {
                return;
            }
            if e.kind != kind::FILE || items.iter().any(|r| r.is_command() && r.title == e.name) {
                continue;
            }
            let Some(row) = Program::command(items.len() as u32 + 1, path, e.name) else {
                continue;
            };
            remaining -= 1;
            let Ok((h, k)) = ns::open(raw(&root), e.name, 0, until) else {
                continue;
            };
            let node = own(h);
            if k != kind::FILE {
                continue;
            }
            let Ok(stat) = file::stat_full(raw(&node), until) else {
                continue;
            };
            if stat.kind == kind::FILE
                && appd::programs::executable(who, stat.uid, stat.gid, stat.mode)
            {
                items.push(row);
            }
        }
    }
}
