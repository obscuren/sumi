//! The installation state as `accountd` asks for it (KuraFS 6M-3, recovery spec "First boot"),
//! on its own storage connection only (`kurafsd` decides that; the wire is `sumi_proto::homes`'s
//! `INSTALL_STATE` and `PROVISION`):
//!
//! - [`Fs::install_state`]: whether the installation record says the installation is an
//!   explicitly initialized fresh one, waiting for its first administrator, one whose
//!   provisioning is not marked complete, or one provisioned, and whether the pool is open
//!   for writing. It reads only the record in memory and writes nothing.
//! - [`Fs::provision`]: the completion evidence. It marks provisioning complete
//!   (`Pool::mark_provisioned`), committing first what is outstanding (the account record, its
//!   public copies, a home), so the boundary covers them; on a fresh installation the mark ends
//!   the fresh state in the same record change, durable in both copies before it returns
//!   (invariant K-L1). A pool already provisioned answers that it was marked before and writes
//!   nothing, so a retry after a lost answer is harmless.
//! - [`Fs::complete_provisioning`] (KuraFS 6M-3b): what `PROVISION` does. Only for a saved
//!   account record: it resolves the pending home removals as `RECONCILE` does, makes every
//!   missing home of the record's users as `kurafsd`'s start does (a first administrator made
//!   at the console gets its home now, not at the next boot), then [`Fs::provision`], so the
//!   boundary covers the saved record and whatever else was written by then: the public
//!   copies if `accountd` could write them, and the homes that could be made. A home that
//!   cannot be made does not stop the mark (as at the start, it is made at the next start);
//!   it is counted ([`Completed::homes_missing`]) for `kurafsd` to log.

use alloc::format;

use sumi_kurafs::{Disk, Error, Mode};
use sumi_proto::homes::{InstallState, Installation};
use sumi_proto::{BAD_MESSAGE, IO, NOT_FOUND, Status, UNSUPPORTED, from_error};

use crate::{Fs, HOME_PREFIX, SkelEntry, status};

/// What [`Fs::complete_provisioning`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completed {
    /// The boundary when this call made the mark; `None` when it was made before (nothing
    /// written).
    pub marked: Option<u64>,
    /// How many of the record's users who get a home still have none (a home that could not
    /// be made: skipped, and made at the next start). 0 when marked before.
    pub homes_missing: usize,
}

impl<D: Disk> Fs<D> {
    /// The pool's installation state (see the module docs). `UNSUPPORTED` on a pool without an
    /// installation record (a revision 5 fixture; never on Sumi).
    pub fn install_state(&self) -> Result<InstallState, Status> {
        let record = self.pool.install_record().ok_or(UNSUPPORTED)?;
        let installation = if record.provisioned.is_some() {
            Installation::Provisioned
        } else if record.fresh {
            Installation::Fresh
        } else {
            Installation::Unprovisioned
        };
        Ok(InstallState {
            installation,
            writable: self.pool.mode() == Mode::ReadWrite && !self.pool.is_failed(),
        })
    }

    /// Marks provisioning complete at `now` (see the module docs), committing first what is
    /// outstanding. `Ok(Some(boundary))` when this call made the mark, `Ok(None)` when it was
    /// made before (nothing written, also on a read-only pool). Otherwise a read-only pool is
    /// `ACCESS_DENIED`, a failed pool `IO` (the pool's own refusals), and a failed commit, or a
    /// mark whose record change failed, `IO`. An `IO` is no answer: the mark may be durable
    /// (the change's first copy was written before a later write or flush failed), so the
    /// asker learns it only from [`Fs::install_state`] after a new open (`accountd` exits and
    /// asks again at its next start).
    pub fn provision(&mut self, now: u64) -> Result<Option<u64>, Status> {
        let record = self.pool.install_record().ok_or(UNSUPPORTED)?;
        if record.provisioned.is_some() {
            return Ok(None);
        }
        match self.pool.mark_provisioned() {
            Ok(boundary) => Ok(Some(boundary)),
            // Work since the last commit (the account record `accountd` just saved, its public
            // copies, a home): commit it, so the boundary covers it, and mark. `kurafsd` serves
            // one request at a time, so nothing can land between the commit and the mark.
            Err(Error::Busy) => {
                self.commit(now)?;
                self.pool.mark_provisioned().map(Some).map_err(status)
            }
            Err(e) => Err(status(e)),
        }
    }

    /// `PROVISION` (see the module docs), with the home skeleton `skel`, at `now`. Marked before:
    /// `marked: None`, nothing written. Otherwise a read-only pool is `ACCESS_DENIED` and a failed
    /// one `IO`, before anything is read; a storage with no account record is `NOT_FOUND` and
    /// nothing is marked (the completion evidence is only ever for a saved record); a pending
    /// removal that cannot be resolved is `RECONCILE`'s refusal. A home that cannot be made
    /// is skipped, as at the start, and counted; a failed pool after one is `IO`. Then
    /// [`Fs::provision`], whose `IO` is no answer either.
    pub fn complete_provisioning(
        &mut self,
        skel: &[SkelEntry],
        now: u64,
    ) -> Result<Completed, Status> {
        let record = self.pool.install_record().ok_or(UNSUPPORTED)?;
        if record.provisioned.is_some() {
            return Ok(Completed {
                marked: None,
                homes_missing: 0,
            });
        }
        if self.pool.is_failed() {
            return Err(IO);
        }
        if self.pool.mode() != Mode::ReadWrite {
            return Err(from_error(sumi_abi::Error::AccessDenied));
        }
        let passwd = self.reconcile_homes(now)?.ok_or(NOT_FOUND)?;
        self.homes_from(&passwd, skel, now)?;
        let homes_missing = self.homes_missing(&passwd)?;
        let marked = self.provision(now)?;
        Ok(Completed {
            marked,
            homes_missing,
        })
    }

    /// How many users of the `passwd` text who get a home (root and persons) have no home
    /// volume.
    fn homes_missing(&mut self, passwd: &str) -> Result<usize, Status> {
        let users = sumi_accounts::files::parse_passwd(passwd).map_err(|_| BAD_MESSAGE)?;
        let mut missing = 0;
        for u in sumi_accounts::files::with_homes(&users) {
            let name = format!("{HOME_PREFIX}{}", u.name);
            if self.pool.volume(&name).map_err(status)?.is_none() {
                missing += 1;
            }
        }
        Ok(missing)
    }
}
