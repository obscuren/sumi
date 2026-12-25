//! The guest's half of `appd::opening`: files, workers and their wake-up. The
//! main loop never asks the service behind a caller's file for anything. Only
//! a worker does, with a deadline and with its own view of the system.
use super::*;
use appd::opening::{Asked, Desk, File, Next, Opening, Scans, TIME, Workers, no_worker, search};
use std::sync::{Arc, OnceLock, atomic::AtomicBool};
use sumi_abi::{Packet, rights};
use sumi_bundle::{MAX_SOURCE, types::Types};
use sumi_exchange::open::{Answer as Opened, Request};
use sumi_proto::{dir::Access, kind};
use sumi_rt::{file, handle_duplicate, ns, port_queue};

pub(super) use appd::opening::Chosen;

const TYPES: &str = "/sys/share/types.toml";

/// A file that a caller handed over.
pub(super) struct Guest(pub(super) OwnedHandle);
impl File for Guest {
    fn is_file(&self, until: u64) -> Option<bool> {
        let stat = file::stat_full(raw(&self.0), until).ok()?;
        Some(stat.kind == kind::FILE)
    }
    fn limit(&self, until: u64) -> bool {
        crate::files::confine(raw(&self.0), Access::ReadOnly, until).is_ok()
    }
    fn read(&self, at: u64, b: &mut [u8], until: u64) -> Option<usize> {
        file::read(raw(&self.0), at, b, until).ok()
    }
}

/// What a caller waits for.
pub(super) enum Work {
    /// A worker looks at the file. Dropping this stops it.
    Look(Opening<Guest>),
    /// An app has the request. A choice comes with every request that a worker
    /// had first, and is dropped if the caller goes, so nothing is remembered.
    App(Ticket, Option<Box<Chosen>>),
}
impl Work {
    pub(super) fn ticket(&self) -> Option<Ticket> {
        match self {
            Self::Look(_) => None,
            Self::App(t, _) => Some(*t),
        }
    }
    pub(super) fn deadline(&self, now: u64) -> u64 {
        match self {
            Self::Look(o) => o.job.deadline(now),
            // The broker has the time of this one.
            Self::App(..) => WAIT_FOREVER,
        }
    }
}

#[derive(Default)]
pub(super) struct Openings {
    workers: Workers,
    pub(super) scans: Scans,
    /// The system's table, once a worker could read it.
    types: Arc<OnceLock<Arc<Types>>>,
    /// The requests of the disposable boot's issuer, by serial.
    issued: BTreeMap<u64, Work>,
}

fn table(held: &OnceLock<Arc<Types>>, view: Handle, until: u64) -> Option<Arc<Types>> {
    if let Some(types) = held.get() {
        return Some(types.clone());
    }
    let (h, _) = ns::open(view, TYPES, 0, until).ok()?;
    let bytes = file::read_all(raw(&own(h)), MAX_SOURCE, until).ok()?;
    let types = Arc::new(Types::system(&bytes).ok()?);
    Some(held.get_or_init(|| types).clone())
}

impl Driver {
    /// Whether anything may be opened or remembered now, whoever asks.
    pub(super) fn may_open(&self) -> bool {
        self.broker.check_launch().is_ok() && self.desktop.as_ref().is_none_or(|d| !d.locked)
    }

    /// Hand a request to a worker, or answer why that is not possible.
    pub(super) fn begin(
        &mut self,
        q: &Request<'_>,
        file: Option<OwnedHandle>,
    ) -> Result<Work, Opened> {
        let until = deadline_after(TIME);
        let numbers = self.openings.scans.numbers();
        // The disposable boot has its apps behind a connection that a worker
        // cannot have. It made that folder itself.
        let made = self
            .desktop
            .is_none()
            .then(|| numbers.read(|| self.scan(until)));
        let port = handle_duplicate(raw(&self.port), rights::WRITE);
        let port = own(port.map_err(|_| no_worker())?);
        let held = self.openings.types.clone();
        let file = file.map(Guest);
        let work = move |stop: &AtomicBool| {
            // This has no deadline, and needs none: it asks the session's own
            // namespace, which `appd` cannot do without. It never asks a service
            // that the caller could have written.
            let view = ns::root().map(own);
            let view = view.as_ref().map(raw);
            let folders = || view.map_or_else(Catalogue::default, |v| catalogue::folders(v, until));
            let apps = || made.unwrap_or_else(|| numbers.read(folders));
            let types = || table(&held, view?, until);
            search(file, stop, until, clock_get, apps, types)
        };
        let wake = move || {
            let _ = port_queue(raw(&port), &Packet::default());
        };
        Ok(Work::Look(Opening {
            asked: Asked::from(q),
            job: self.openings.workers.start(until, work, wake)?,
        }))
    }

    /// Go on with a request if its worker is done, or if it is not `allowed` any
    /// more. An error is its answer.
    pub(super) fn advance(&mut self, work: Work, allowed: bool) -> Result<Work, Opened> {
        let Work::Look(opening) = work else {
            return Ok(work);
        };
        let sealed = self.desktop.iter().flat_map(|d| &d.sealed);
        let sealed: Vec<_> = sealed.map(|s| s.entry()).collect();
        let desk = Desk {
            scans: &mut self.openings.scans,
            sealed: &sealed,
            dir: &self.access.dir,
            uid: self.owner.uid,
        };
        match opening.next(clock_get(), allowed, desk) {
            Next::Wait => Ok(Work::Look(opening)),
            Next::Answer(a) => Err(a),
            Next::Start(app, file) => match self.submit_chosen(&app, file) {
                Ok(ticket) => Ok(Work::App(ticket, Some(app))),
                Err(why) => Err(app.refused(&why)),
            },
        }
    }

    pub(super) fn begin_issued(&mut self, q: &Request<'_>, file: Option<OwnedHandle>) {
        match self.begin(q, file) {
            Ok(work) => {
                self.openings.issued.insert(q.serial(), work);
            }
            Err(a) => self.tell_issuer(q.serial(), &a),
        }
    }
    /// The issuer notices by itself if it gets no answer.
    fn tell_issuer(&self, serial: u64, a: &Opened) {
        let _ = tell(self.issuer, serial, a);
    }

    /// Runs before the deliveries, so that an app that runs already gets its file
    /// in the same step.
    pub(super) fn advance_all(&mut self) {
        self.advance_tools();
        for (serial, work) in std::mem::take(&mut self.openings.issued) {
            let allowed = self.may_open();
            match self.advance(work, allowed) {
                Ok(work) => {
                    self.openings.issued.insert(serial, work);
                }
                Err(a) => self.tell_issuer(serial, &a),
            }
        }
    }
    pub(super) fn settle_issued(&mut self) {
        for (serial, work) in std::mem::take(&mut self.openings.issued) {
            let result = work.ticket().and_then(|t| self.broker.take(t.id));
            match (work, result) {
                (Work::App(_, Some(app)), Some(result)) => {
                    let a = app.answer(result, self.may_open(), &self.access.dir, self.owner.uid);
                    self.tell_issuer(serial, &a);
                }
                (work, _) => {
                    self.openings.issued.insert(serial, work);
                }
            }
        }
    }

    /// When a worker has to be looked at again, at the latest.
    pub(super) fn opening_deadline(&self) -> u64 {
        let now = clock_get();
        let issued = self.openings.issued.values().map(|w| w.deadline(now));
        let desktop = self.desktop.as_ref().map(|d| d.work_deadline(now));
        issued.chain(desktop).min().unwrap_or(WAIT_FOREVER)
    }
}

pub(super) fn tell(to: Handle, serial: u64, a: &Opened) -> Result<(), Error> {
    channel_write(to, &a.encode(serial).map_err(|_| Error::Invalid)?, &[])
}
