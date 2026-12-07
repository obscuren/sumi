//! Quotas: the right to charge memory objects to a job other than the caller's (spec §7.1).
//!
//! A process makes a quota for its own job (`quota_create`), and only for it, and hands it to
//! a service. Whoever holds the quota with `WRITE` may create memory objects whose frames and
//! record are charged to the quota's job, up to the quota's number of pages
//! (`MemoryObject::create_charged`). So a client pays for what a service keeps for it, and a
//! client can make a service hold at most what its own job allows. No other way to charge
//! another job exists.
//!
//! The pages a live object holds are counted in [`Quota::used`], reserved by compare-and-swap
//! before anything is charged or allocated (so the count never passes the quota's limit, and
//! needs no lock), and given back when the object dies ([`QuotaPages`]). An object holds its
//! quota, so the quota outlives the handles to it as long as such an object lives; it charges
//! nothing new then, since nobody can name it.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::Error;

use super::job::{Charge, ChargeKind, Job};

/// What a quota takes on the heap: the [`Quota`] in its `Arc`.
pub const QUOTA_BYTES: u64 = (size_of::<Quota>() + 2 * size_of::<usize>()) as u64;

/// The right to charge up to `max_pages` pages of memory objects to `job`.
pub struct Quota {
    /// The job it charges: the job of the process that made it.
    job: Arc<Job>,
    max_pages: u64,
    /// The pages live objects made from it hold; never above `max_pages`.
    used: AtomicU64,
    /// [`QUOTA_BYTES`], to `job`.
    _charge: Charge,
}

impl core::fmt::Debug for Quota {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.debug_struct("Quota")
            .field("max_pages", &self.max_pages)
            .field("used", &self.used())
            .finish_non_exhaustive()
    }
}

impl Quota {
    /// A quota of `max_pages` pages (any number, 0 included) for `job`, its record charged to
    /// `job`: `NoMemory` if that does not fit.
    pub fn new(job: &Arc<Job>, max_pages: u64) -> Result<Arc<Quota>, Error> {
        let charge = Job::charge(job, ChargeKind::KernelBytes, QUOTA_BYTES)?;
        Ok(Arc::new(Quota {
            job: job.clone(),
            max_pages,
            used: AtomicU64::new(0),
            _charge: charge,
        }))
    }

    /// The job it charges.
    pub fn job(&self) -> &Arc<Job> {
        &self.job
    }

    /// The pages live objects made from it hold now.
    pub fn used(&self) -> u64 {
        // Relaxed: a count to report, which orders nothing else.
        self.used.load(Ordering::Relaxed)
    }

    /// Reserves `pages` of the quota: `NoMemory` (and nothing reserved) if that would pass
    /// `max_pages`. Dropping the result gives them back.
    pub fn reserve(self: &Arc<Self>, pages: u64) -> Result<QuotaPages, Error> {
        // Relaxed: the count guards no other memory; the compare-and-swap alone keeps it
        // within the limit.
        self.used
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(pages).filter(|&n| n <= self.max_pages)
            })
            .map_err(|_| Error::NoMemory)?;
        Ok(QuotaPages(self.clone(), pages))
    }
}

/// Pages reserved in a quota by a live memory object; given back when dropped (when the
/// object dies). It holds the quota.
pub struct QuotaPages(Arc<Quota>, u64);

impl Drop for QuotaPages {
    fn drop(&mut self) {
        // Relaxed: as in `Quota::reserve`.
        self.0.used.fetch_sub(self.1, Ordering::Relaxed);
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;

    use sumi_abi::{
        JOB_RIGHTS, JobLimits, KILL_BY_MANAGE, MSG_MAX_BYTES, SIG_EXITED, SIG_PEER_CLOSED,
        SIG_READABLE,
    };

    use crate::ktest::ktest;
    use crate::object::channel::{self, END_RIGHTS, End, Message};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::memory::{MemoryObject, VMO_RIGHTS};
    use crate::object::wait::{self, Waitable, deadline_after};
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::ExitStatus;
    use crate::user::TEST_QUOTA_RULES_ELF;
    use crate::user::identity::Identity;
    use crate::user::process::{self, Process};

    const SECOND: u64 = 1_000_000_000;

    fn child(parent: &Arc<Job>, limits: JobLimits) -> Arc<Job> {
        Job::new_child(parent, limits, false).expect("room for a job")
    }

    /// The next step the client names on `hook`; `None` once it has ended without asking.
    fn next_step(hook: &Arc<End>, table: &mut HandleTable) -> Option<Vec<u8>> {
        let readable = wait::wait_one(
            &Waitable::Channel(hook.clone()),
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(60 * SECOND),
        );
        assert!(readable.is_ok(), "the client went quiet");
        let got = hook.read(table, MSG_MAX_BYTES, 0).ok()?;
        Some(got.bytes().to_vec())
    }

    /// Waits at most 60 s for `p` to end; how it ended.
    fn ended(p: &Arc<Process>) -> Option<ExitStatus> {
        let waited = wait::wait_one(
            &Waitable::Process(p.clone()),
            SIG_EXITED,
            deadline_after(60 * SECOND),
        );
        waited.ok().and(p.status())
    }

    ktest!(quota_rules_hold, {
        // The client runs in a job of 64 frames; the server it spawns, in a sibling job.
        let parent = child(&Job::root(), JobLimits::UNLIMITED);
        let client_job = child(
            &parent,
            JobLimits {
                frames: 64,
                ..JobLimits::UNLIMITED
            },
        );
        let server_job = child(&parent, JobLimits::UNLIMITED);
        let image = MemoryObject::create(&parent, TEST_QUOTA_RULES_ELF.len() as u64)
            .expect("room for the image");
        image.write(0, TEST_QUOTA_RULES_ELF).expect("in range");
        let (hook, theirs) = channel::create(&parent).expect("room for a channel");
        let (_, client) = process::spawn(
            &client_job,
            TEST_QUOTA_RULES_ELF,
            "quota_client",
            Identity::ROOT,
            vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Channel(theirs), END_RIGHTS),
                (Object::Job(server_job.clone()), JOB_RIGHTS),
                (Object::Memory(image), VMO_RIGHTS),
            ],
            b"debug_log\0hook\0job\0server\0",
        )
        .expect("quota_rules loads");
        let mut table = HandleTable::new(&parent);
        let frames = || (client_job.usage().frames, server_job.usage().frames);
        let mut base = None;
        let server = loop {
            let Some(step) = next_step(&hook, &mut table) else {
                panic!(
                    "the client ended as {:?} (the number of the first check that failed)",
                    ended(&client)
                );
            };
            let (c, s) = frames();
            match &step[..] {
                b"base" => base = Some((c, s)),
                b"kill" => {
                    let pids = server_job.pids();
                    assert_eq!(pids.len(), 1, "the server runs");
                    let server = server_job.find_process(pids[0]).expect("the server");
                    client_job.kill();
                    break server;
                }
                step => {
                    let (c0, s0) = base.expect("the base step comes first");
                    let charged = match step {
                        // Three pages through the quota: the client's job pays.
                        b"charged" => 3,
                        // The object outlives its quota's last handle, still charged.
                        b"orphaned" => 1,
                        b"released" => 0,
                        other => panic!("unknown step {other:?}"),
                    };
                    assert_eq!(
                        (c, s),
                        (c0 + charged, s0),
                        "frames of the client's and the server's jobs at {:?}",
                        core::str::from_utf8(step)
                    );
                }
            }
            let mut go = Message::new(&hook, Identity::ROOT.stamp(0, 0), 2, 0).expect("room");
            go.bytes_mut().copy_from_slice(b"go");
            hook.write(go, &mut table, &[])
                .expect("the client is there");
        };
        assert_eq!(
            ended(&client),
            Some(ExitStatus::Killed {
                vector: KILL_BY_MANAGE
            }),
            "the client was killed"
        );
        assert_eq!(
            ended(&server),
            Some(ExitStatus::Exited(0)),
            "the number of the server's first check that failed"
        );
        drop((client, server, hook, table));
        assert_eq!(client_job.usage(), JobLimits::default());
        assert_eq!(server_job.usage(), JobLimits::default());
    });
}
