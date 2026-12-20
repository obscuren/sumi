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

use sumi_kurafs::{Disk, Error, Mode};
use sumi_proto::homes::{InstallState, Installation};
use sumi_proto::{Status, UNSUPPORTED};

use crate::{Fs, status};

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
    /// made before (nothing written, also on a read-only pool). Otherwise a read-only or failed pool is
    /// `ACCESS_DENIED` (the pool's own refusal), a failed commit `IO`.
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
}
