//! `kura check`: a read-only diagnosis (design Q3 and Q6, I06). No
//! repair, queue, log append, allocation or commit; findings only note a
//! known fault in memory, which a writable mount records at its next
//! ordinary commit (owner ruling 2026-12-19 (c)). On a read-only
//! mount it holds no scrub pin. On a writable one it holds the single pin
//! only while its client stays attached: every poll extends the session by
//! one approval lifetime, and an abandoned session expires and releases
//! the pin (owner ruling 2026-12-18).
//!
//! The session lives in [`Checks`], outside [`Fs`]. A scan is not `Send`,
//! and the server must still be able to hand `Fs` to a recovery worker
//! (review D1).
use super::{TTL, denied, report, same_mount};
use crate::{Fs, status};
use alloc::{format, sync::Arc};
use sumi_abi::Stamp;
use sumi_kurafs::{Disk, Mode, scan::Scan};
use sumi_proto::{
    BUSY, IO, Status,
    kura::{Op, Page, Request},
};

/// Scan turns one poll may spend.
const TURNS: usize = 8;

/// The server's one diagnosis session, if any. Dropping it releases any
/// pin. The server arms a timer on [`deadline`](Self::deadline) and calls
/// [`expire`](Self::expire), so an abandoned check ends without traffic.
#[derive(Default)]
pub struct Checks {
    session: Option<Session>,
}

/// Online approval reaches the service before the polling connection
/// exists. Rescue starts on the tree connection itself. Bind that exact
/// connection, the whole kernel stamp and the allowed detail level at
/// start so that a later poll cannot change the audience of the result.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reader {
    Online(u32, u64, u64),
    Rescue {
        conn: u64,
        stamp: Stamp,
        admin_reads: bool,
    },
}

impl Reader {
    fn online(s: &Stamp) -> Self {
        Self::Online(s.uid, s.app, s.pid)
    }

    fn public(self) -> bool {
        matches!(
            self,
            Self::Rescue {
                admin_reads: false,
                ..
            }
        )
    }

    /// Keep the real revision in the session for cut validation. Public
    /// replies need only the opaque token to continue a check.
    fn visible_revision(self, revision: u64) -> u64 {
        if self.public() { 0 } else { revision }
    }
}

struct Session {
    reader: Reader,
    mount: Arc<()>,
    token: u64,
    pool: [u8; 16],
    revision: u64,
    requested: u64,
    expires: u64,
    started: bool,
    /// The latest online poll. A rescue connection never migrates.
    online_conn: Option<u64>,
    scan: Scan,
}

impl Checks {
    /// When the session expires unless polled again (monotonic).
    pub fn deadline(&self) -> Option<u64> {
        self.session.as_ref().map(|s| s.expires)
    }

    pub fn active(&self) -> bool {
        self.session.is_some()
    }

    /// Tests only: bind a started session to another revision, so its
    /// result fails the cut check.
    #[cfg(test)]
    pub(super) fn skew_revision(&mut self) {
        if let Some(s) = &mut self.session {
            s.revision = s.revision.wrapping_add(1);
        }
    }

    /// The online starter's latest poll came on `conn`.
    pub fn attach(&mut self, conn: u64) {
        if let Some(s) = &mut self.session {
            s.online_conn = Some(conn);
        }
    }

    /// Cancel immediately on loss of the online caller's last polling
    /// connection or the rescue caller's original connection.
    pub fn closed(&mut self, conn: u64) -> bool {
        if self.session.as_ref().is_some_and(|s| match s.reader {
            Reader::Online(..) => s.online_conn == Some(conn),
            Reader::Rescue { conn: owner, .. } => owner == conn,
        }) {
            self.session = None;
            return true;
        }
        false
    }

    /// Drop the session once `clock` reaches its deadline. Whether it did.
    pub fn expire(&mut self, clock: u64) -> bool {
        if self.deadline().is_some_and(|t| clock >= t) {
            self.session = None;
            return true;
        }
        false
    }
}

impl<D: Disk> Fs<D> {
    pub(super) fn begin_check(
        &mut self,
        checks: &mut Checks,
        s: &Stamp,
        q: &Request,
        clock: u64,
    ) -> Result<Page, Status> {
        let random = (self.random_id)()?;
        self.begin_check_with(checks, Reader::online(s), q, clock, random)
    }

    /// [`begin_check`](Self::begin_check) with the session's token taken from `random`'s
    /// first eight bytes: rescue mode, whose `Fs` makes no identity, passes its own random
    /// bytes (KuraFS 6J-7).
    pub(super) fn begin_check_with(
        &mut self,
        checks: &mut Checks,
        reader: Reader,
        q: &Request,
        clock: u64,
        random: [u8; 16],
    ) -> Result<Page, Status> {
        checks.expire(clock);
        if checks.active() {
            return Err(BUSY);
        }
        let token = u64::from_le_bytes(*random.first_chunk().ok_or(IO)?);
        if token == 0 {
            return Err(IO);
        }
        let revision = self.pool.last_commit();
        checks.session = Some(Session {
            reader,
            mount: self.identity.clone(),
            token,
            pool: self.pool.uuid(),
            revision,
            requested: q.revision,
            expires: clock.checked_add(TTL).ok_or(BUSY)?,
            started: false,
            online_conn: None,
            scan: Scan::default(),
        });
        report(
            reader.visible_revision(revision),
            token,
            "Check requested. Coverage incomplete.".into(),
        )
    }

    /// [`poll_check`](Self::poll_check) on the connection `conn`: a poll that
    /// passed the starter's checks (answered, or turned away with the
    /// session kept) attaches the session to `conn`; a refused one never
    /// does, so a stranger's connection cannot end someone else's check.
    pub fn poll_check_on(
        &mut self,
        checks: &mut Checks,
        conn: u64,
        s: &Stamp,
        q: &Request,
        clock: u64,
    ) -> Result<Page, Status>
    where
        D: Clone + 'static,
    {
        let page = self.poll_check(checks, s, q, clock);
        if page.as_ref().err() != Some(&denied()) {
            checks.attach(conn);
        }
        page
    }

    /// One bounded read turn for the starter of the check. The caller has
    /// checked the live /home connection and supplies the kernel stamp. A
    /// failed turn drops the session and its pin, except a first turn the
    /// scrub pin or an uncommitted pool turned away: that answers BUSY and
    /// keeps the session, so the client polls again without a new approval.
    pub fn poll_check(
        &mut self,
        checks: &mut Checks,
        s: &Stamp,
        q: &Request,
        clock: u64,
    ) -> Result<Page, Status>
    where
        D: Clone + 'static,
    {
        self.poll_check_with(checks, Reader::online(s), q, clock)
    }

    pub(super) fn poll_check_with(
        &mut self,
        checks: &mut Checks,
        reader: Reader,
        q: &Request,
        clock: u64,
    ) -> Result<Page, Status>
    where
        D: Clone + 'static,
    {
        q.validate()?;
        checks.expire(clock);
        let check = checks.session.as_ref().ok_or_else(denied)?;
        if q.op != Op::Check
            || q.value != check.token
            || q.revision != check.requested
            || reader != check.reader
            || clock < check.expires.saturating_sub(TTL)
        {
            return Err(denied());
        }
        let mut check = checks.session.take().ok_or_else(denied)?;
        if !same_mount(self, &check.mount) || check.pool != self.pool.uuid() {
            return Err(BUSY);
        }
        check.expires = clock.checked_add(TTL).ok_or(BUSY)?;
        // An online check diagnoses the cut its first turn pins. A commit
        // before that turn costs no second approval. Rescue reads a fixed
        // cut on a read-only mount and never pins it for a writer.
        if !check.started {
            check.revision = self.pool.last_commit();
        }
        let step = match check.scan.step(&mut self.pool, TURNS) {
            Err(sumi_kurafs::Error::Busy) if !check.started => {
                checks.session = Some(check);
                return Err(BUSY);
            }
            step => step.map_err(status)?,
        };
        let Some(result) = step else {
            check.started = true;
            let pending = report(
                reader.visible_revision(check.revision),
                check.token,
                "Checking. Coverage incomplete.".into(),
            )?;
            checks.session = Some(check);
            return Ok(pending);
        };
        if result.cut.commit != check.revision || result.cut.pool != check.pool {
            return Err(BUSY);
        }
        // Findings make the pool degraded until a covering clean scrub (owner
        // ruling 2026-12-19). The scan wrote nothing; a writable mount records
        // the known fault at its next ordinary commit.
        let clean = result.clean();
        let outcome = if clean {
            "clean"
        } else {
            self.pool.note_diagnosed_fault();
            "completed with findings"
        };
        // Only a completed observation of this cut can give a verdict.
        // Select fixed text before formatting any administrative data,
        // including fault counts and the identity of the checked commit.
        if reader.public() {
            let text = if clean {
                "Check completed. No damage found. No repairs."
            } else {
                "Check completed with findings. No repairs."
            };
            return report(0, 0, text.into());
        }
        // Counts only: a damaged item's name or owner stays private.
        let r = result.report;
        report(
            check.revision,
            0,
            format!(
                "Check of commit {} {outcome}. Verified {} blocks. Replica faults {}{}. Damaged items {}. Header fault {}. Leaked {}, doubly used {}, object counters behind {}. Free blocks recorded {}, recomputed {}. Later changes excluded. No repairs.{}",
                check.revision,
                r.blocks_verified,
                r.replica_faults.len(),
                if r.faults_truncated { "+" } else { "" },
                r.damaged.len(),
                if result.header_fault { "yes" } else { "no" },
                r.leaked,
                r.doubly_used,
                r.next_obj_behind,
                r.free_recorded,
                r.free_recomputed,
                if clean {
                    ""
                } else if self.pool.mode() == Mode::ReadOnly {
                    // No scrub runs there, and nothing is saved (6I-10).
                    " The pool is read-only: these findings are kept until it is unmounted."
                } else {
                    " The pool stays degraded until a scrub completes clean."
                }
            ),
        )
    }
}
