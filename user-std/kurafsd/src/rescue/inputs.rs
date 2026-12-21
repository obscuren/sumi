//! Private verification inputs at a single read-only root (Stage 7B, A1 and K9).
//!
//! A private accountd adapter can read four fixed files. Never hand a tree
//! node, a storage handle or this view to the console. No ordinary open
//! path reaches this module. The adapter must authenticate its peer and
//! obtain fresh admission facts before each read. Missing or unsettled
//! account data precludes password checks, leaving public recovery intact.

use sumi_accounts::Zeroize;
use sumi_accounts::files::{RECORD_BYTES_MAX, RECORD_FILES, SAVE_MARKER};
use sumi_kurafs::{Disk, ObjId, ObjKind, Pool, ROOT_OBJ, VolId, VolumeKind};

use super::authority::Source;

/// The borrow pins the service's mount while the caller reads the inputs.
/// Releasing it must close the private view. No object identifier escapes.
/// On disk loss even an identical replacement must receive a new mount.
pub(super) struct Inputs<'a, D: Disk> {
    pool: &'a mut Pool<D>,
    volume: VolId,
    source: Source,
    files: [(ObjId, u64); 4],
    closed: bool,
}

impl<'a, D: Disk> Inputs<'a, D> {
    /// Resolve all four before reading any payload. A held root can be
    /// older than the provisioning mark. A local metadata call can follow
    /// a link. Check both at the engine, where lookup returns the object
    /// itself and the saved record comes from outside rewindable history.
    pub(super) fn open(pool: &'a mut Pool<D>, source: Source) -> Option<Self> {
        if !source.matches_pool(pool) {
            return None;
        }
        // Never call open_storage: the ordinary service can create a
        // missing volume. Reject ambiguous volume names and kinds.
        let mut volumes = pool
            .volumes()
            .ok()?
            .into_iter()
            .filter(|v| v.name == "service/accountd");
        let account = volumes.next()?;
        if volumes.next().is_some() || account.kind != VolumeKind::Service {
            return None;
        }
        let volume = account.id;
        let root = pool.stat(volume, ROOT_OBJ).ok()?;
        if root.kind != ObjKind::Dir
            || (root.uid, root.gid, root.mode) != (0, 0, 0o700)
            || pool
                .lookup(volume, ROOT_OBJ, SAVE_MARKER.as_bytes())
                .ok()?
                .is_some()
        {
            return None;
        }

        let mut files = [(ROOT_OBJ, 0); 4];
        let mut remaining = RECORD_BYTES_MAX;
        for (i, name) in RECORD_FILES.iter().enumerate() {
            let obj = pool.lookup(volume, ROOT_OBJ, name.as_bytes()).ok()??;
            let stat = pool.stat(volume, obj).ok()?;
            if stat.kind != ObjKind::File
                || (stat.uid, stat.gid, stat.mode) != (0, 0, 0o600)
                || stat.nlink != 1
                || files[..i].iter().any(|&(prior, _)| prior == obj)
            {
                return None;
            }
            remaining = remaining.checked_sub(stat.size)?;
            files[i] = (obj, stat.size);
        }
        Some(Self {
            pool,
            volume,
            source,
            files,
            closed: false,
        })
    }

    /// Lengths in RECORD_FILES order for a private verifier response.
    pub(super) fn lengths(&self) -> [u64; 4] {
        self.files.map(|(_, n)| n)
    }

    /// Fill a private, caller-owned scratch buffer. The transport must
    /// wipe it after sending. On any failure forget the view permanently
    /// and erase a possible prefix left by a partial disk read. Expose a
    /// single error to the verifier, never which file was missing or bad.
    pub(super) fn read(
        &mut self,
        current: Source,
        index: usize,
        offset: u64,
        out: &mut [u8],
    ) -> Option<usize> {
        out.zeroize();
        if std::mem::replace(&mut self.closed, true)
            || self.source != current
            || out.len() > sumi_proto::file::READ_MAX
        {
            return None;
        }
        let &(obj, size) = self.files.get(index)?;
        let n = usize::try_from(size.checked_sub(offset)?)
            .ok()?
            .min(out.len());
        if n != 0 && self.pool.read(self.volume, obj, offset, &mut out[..n]) != Ok(n) {
            out.zeroize();
            return None;
        }
        self.closed = false;
        Some(n)
    }
}

#[cfg(test)]
mod tests;
