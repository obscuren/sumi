//! Preserving reinstall from pinned media (K-R1, K-R2, K-L1, K-L2).
//!
//! A single copy-on-write transaction adds the replacement beside the
//! default. Never commit a prefix of a sealed system, since another boot
//! could otherwise offer that prefix as a trial. The in-memory allocation
//! trial uses the normal allocator, including service guarantees. Only a
//! complete, verified write set can reach the exclusive disk.
//!
//! Three durable boundaries matter. First flush and check the new trees,
//! then publish their root. Reopen without the writer's caches and verify
//! every file before arming the trial. A cut can leave an unselected
//! sealed system. No step promotes it, erases the old system or resumes
//! an earlier attempt.

use super::{Admission, Disk, Mode, Pool, RecoveryError, State, Writer};
use crate::{
    BIG, BLOCK, Error, Guid, ObjKind, Owner, ROOT_OBJ, SystemManifest, TrialState, VolId,
    VolumeKind,
    allocator::{COMMIT_RESERVE, Need, PAGES_PER_META, Purpose},
    format::system::MANIFEST_PATH,
    pool::{REQUIRED_INCOMPAT, compat},
    staged_system_name,
};
use sumi_install::{ContentHasher, Entry, Manifest, Pin, verify_entry};

use ReinstallError::{Incompatible, Media, NoSpace, Refused, Uncertain};

/// Last completed check in one reinstall attempt. This is volatile
/// evidence for an operator, never a restart token or permission to write.
/// Even a successful selector readback still needs independent verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReinstallStep {
    /// Target, allocation and payload checks passed before the first write.
    Inputs,
    /// The new blocks flushed and matched the proposed bytes on readback.
    Blocks,
    /// The new commit flushed and its acknowledged slots matched.
    Commit,
    /// A cold open found the expected root and verified the sealed files.
    System,
    /// Both trial selector copies passed the writer's checks.
    Trial,
}

/// Reinstall failures distinguish safe refusal from an unknown durable outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReinstallError {
    /// Unsafe, changed or busy target, including an unresolved trial.
    Refused,
    /// The entire transaction must fit without reclaiming history or reserves.
    NoSpace,
    /// The build cannot prove compatibility with the preserved data.
    Incompatible,
    /// A media read, pin check or payload verification failed before writing.
    Media,
    /// A write was attempted or the final verification failed. Never retry.
    Uncertain(ReinstallStep),
}

impl core::fmt::Display for ReinstallError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Refused => "Check the disk, the existing default and any pending trial before reinstalling.",
            NoSpace => "The replacement cannot fit in the available disk space or staging memory with reserves intact.",
            Incompatible => "Cannot verify compatibility with the system, accounts, homes or service data.",
            Media => "Installation media changed or could not be verified.",
            Uncertain(last) => {
                let evidence = match last {
                    ReinstallStep::Inputs => "Inputs checked. Staged data unconfirmed. No trial requested.",
                    ReinstallStep::Blocks => "Staged blocks checked. Commit unconfirmed. No trial requested.",
                    ReinstallStep::Commit => "Commit checked. Replacement unconfirmed. No trial requested.",
                    ReinstallStep::System => "Replacement checked. Trial selection unconfirmed.",
                    ReinstallStep::Trial => "Trial record checked by the writer. Independent verification incomplete.",
                };
                return write!(f, "{evidence} Stop and inspect the disk before trying anything else.");
            }
        })
    }
}

impl From<RecoveryError> for ReinstallError {
    fn from(error: RecoveryError) -> Self {
        match error {
            RecoveryError::Uncertain => Uncertain(ReinstallStep::Inputs),
            RecoveryError::Refused | RecoveryError::Trial(_) => Refused,
        }
    }
}

impl From<Error> for ReinstallError {
    fn from(error: Error) -> Self {
        if error == Error::NoSpace {
            NoSpace
        } else {
            Refused
        }
    }
}

pub(super) const DIR: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
pub(super) const WINDOW: usize = BLOCK * BIG as usize;
/// At most half the rescue storage service's 128 MiB frame allowance
/// goes to the physical overlay. Leave room for both pools, metadata,
/// account verification and the runtime.
pub(super) const STAGING_LIMIT: u64 = 64 << 20;

/// Count each directory once per destination volume. Even if the
/// very last system file and the very first application file share a
/// prefix on the source, they require independent destination inodes.
fn footprint<'a>(
    files: impl Iterator<Item = (&'a Entry, &'a str)>,
) -> Result<(u64, u64), ReinstallError> {
    let mut previous = "";
    let mut objects = 0u64;
    let mut pages = 0u64;
    for (entry, path) in files {
        for (i, _) in path.match_indices('/') {
            let prefix = path.get(..=i).ok_or(Media)?;
            if !previous.starts_with(prefix) {
                objects += 1;
            }
        }
        previous = path;
        objects += 1;
        pages += entry.size.div_ceil(BLOCK as u64);
    }
    Ok((objects, pages))
}

/// Reinstall writes only a new sealed tree. On a blank disk an optional
/// second copy of the bundled application also needs allocation space.
pub(super) fn reservation<'a>(
    manifest: &Manifest,
    applications: impl Iterator<Item = (&'a Entry, &'a str)>,
) -> Result<Need, ReinstallError> {
    let (system_objects, system_pages) = footprint(system_files(manifest))?;
    let (app_objects, app_pages) = footprint(applications)?;
    let objects = 1 + system_objects + app_objects;
    let pages = system_pages + app_pages;
    // Reserve directory and inode growth as one bounded batch, like
    // item restore. One data block per page even for inline candidates.
    // The full trial below must fit this ceiling, including fragmentation.
    let need = Need {
        meta: 128 + 3 * objects + pages.div_ceil(PAGES_PER_META),
        data: pages,
        dup: 0,
    };
    (physical_bytes(need) <= STAGING_LIMIT)
        .then_some(need)
        .ok_or(NoSpace)
}

fn physical_bytes(need: Need) -> u64 {
    // Metadata is duplicated. A new sealed volume uses single-copy data.
    (need.data + 2 * (need.meta + COMMIT_RESERVE)).saturating_mul(BLOCK as u64)
}

/// A source-bound, single-use staging decision. The service owns the
/// password proof, exclusive device, media identity and trusted boot pin.
pub struct ReinstallPlan {
    before: State,
    uuid: Guid,
    pin: Pin,
    system: SystemManifest,
    need: Need,
}

/// Predicted durable state after staging and arming. Verify it through
/// a new connection after closing the exclusive writer.
#[must_use = "verify the staged system and trial through an independent read-only connection"]
pub struct ReinstallReceipt {
    after: State,
    uuid: Guid,
    pin: Pin,
}

impl<D: Disk> Pool<D> {
    /// Inspect a provisioned installation without writing or flushing.
    /// The service verifies the entire payload against this boot's pin
    /// before asking. `system` holds that payload's `etc/system` file and
    /// `uuid` names a fresh, separate sealed system.
    pub fn prepare_reinstall(
        &self,
        disk: &mut impl Disk,
        manifest: &Manifest,
        system: &[u8],
        uuid: Guid,
    ) -> Result<ReinstallPlan, ReinstallError> {
        let before = self.recovery_state(disk)?;
        let entry = manifest.entry(MANIFEST_PATH).ok_or(Incompatible)?;
        verify_entry(entry, system).map_err(|_| Media)?;
        let system = SystemManifest::decode(system).ok_or(Incompatible)?;
        if manifest.identity().arch.name() != system.arch.name() {
            return Err(Incompatible);
        }
        let plan = ReinstallPlan {
            before,
            uuid,
            system,
            pin: manifest.pin(),
            need: reservation(manifest, core::iter::empty())?,
        };
        drop(plan.admit(disk)?);
        Ok(plan)
    }
}

impl ReinstallPlan {
    /// Conservative physical reservation in bytes, including commit room.
    /// The exact on-disk size depends on placement and tree splits.
    pub fn required_bytes(&self) -> u64 {
        physical_bytes(self.need)
    }

    /// Check the same head and full ownership again under exclusion.
    /// Recovery admission keeps the store read-only and skips maintenance,
    /// stale-copy repair and pending releases. Never rely on space that
    /// would only be available after a release or shortening the ring.
    fn admit<D: Disk>(&self, disk: D) -> Result<Pool<D>, ReinstallError> {
        let (mut pool, _) = Pool::open_inner(disk, None, Admission::Recovery(&self.before.ring))
            .map_err(|_| Refused)?;
        self.before.check(&pool, self.before.head()?)?;
        // Require a uniquely resolved sealed default, even if its files
        // are broken. D32 never permits a missing or ambiguous selector.
        pool.system_to_serve(None).map_err(|_| Refused)?;
        // Leave selector generations for arm, consume and the final
        // Keep or Discard. K3 also needs a successor to the new root.
        if self.before.record.trial != TrialState::None
            || self.before.record.generation.checked_add(3).is_none()
            || pool.last.checked_add(2).is_none()
            || pool.has_background_work()
            || self.uuid == [0; 16]
            || pool.vols.live.values().any(|v| v.uuid == self.uuid)
            || pool.volume(&staged_system_name(&self.uuid))?.is_some()
        {
            return Err(Refused);
        }
        compat::judge(
            &self.system,
            pool.label.version,
            REQUIRED_INCOMPAT,
            pool.ro_compat,
        )
        .map_err(|_| Incompatible)?;
        drop(pool.data_identity().map_err(|_| Incompatible)?);
        if !pool.store.space().fits_normal(self.need) {
            return Err(NoSpace);
        }
        Ok(pool)
    }

    /// Consume the confirmed plan on an exclusive partition connection.
    /// `read` fills a complete window from the revalidated read-only media.
    /// A zero-length read at the last entry's end must check the medium
    /// again immediately before each publication phase. Any failure after
    /// the first write attempt requires independent inspection.
    pub fn execute(
        self,
        disk: &mut impl Disk,
        manifest: &Manifest,
        now_ns: u64,
        mut read: impl FnMut(&Entry, u64, &mut [u8]) -> bool,
    ) -> Result<ReinstallReceipt, ReinstallError> {
        let mut writer = Writer {
            disk,
            allowed: false,
            attempted: false,
        };
        // Advance only after a completed readback. A failed flush or
        // read may still leave durable bytes, so never report rollback.
        let mut last = ReinstallStep::Inputs;
        match self.publish(&mut writer, manifest, now_ns, &mut read, &mut last) {
            Err(_) if writer.attempted => Err(Uncertain(last)),
            other => other,
        }
    }

    fn publish(
        self,
        disk: &mut Writer<'_, impl Disk>,
        manifest: &Manifest,
        now: u64,
        read: &mut impl FnMut(&Entry, u64, &mut [u8]) -> bool,
        completed: &mut ReinstallStep,
    ) -> Result<ReinstallReceipt, ReinstallError> {
        if manifest.pin() != self.pin {
            return Err(Media);
        }
        let last = manifest.entries().last().ok_or(Media)?;
        let mut pool = self.admit(&mut *disk)?;
        let n = pool.last + 1;
        let time = pool.record_time(now);
        // Only this overlay can make a tree transaction. Its disk never
        // forwards a write, even on a failed allocation or media change.
        let (writes, chunk_tree, pool_tree, chunk_items, ro_compat) = {
            let mut stage = pool.trial();
            stage.mode = Mode::ReadWrite;
            stage.next = n;
            let vol = stage.create_volume(
                &staged_system_name(&self.uuid),
                self.uuid,
                VolumeKind::Sealed,
                DIR,
                now,
            )?;
            // Volume creation already reserved one metadata call. Each file
            // write reserves its own data pages under the ordinary policy.
            stage.reserve(
                Need {
                    meta: self.need.meta - crate::RESERVE_PER_OP,
                    ..Need::default()
                },
                Purpose::Normal,
            )?;
            stage.history.restoring = true;
            stage.store.space_mut().start_batch();
            copy_files(&mut stage, vol, system_files(manifest), now, read)?;
            stage.write_trees(n)?;
            stage.slot(n, time)?.encode()?;
            if !stage.store.space().publication_room() {
                return Err(NoSpace);
            }
            let writes = stage.store.disk_mut().take_writes();
            // Release projected caches and volume state before the reopen.
            let Pool {
                store,
                chunk_tree,
                pool_tree,
                chunk_items,
                ro_compat,
                events,
                ..
            } = stage;
            let (space, store_events, _, _) = store.detach();
            if writes.is_empty() || !events.is_empty() || !store_events.is_empty() {
                return Err(Refused);
            }
            pool.validate_placement(&writes, space.chunks(), false)?;
            (writes, chunk_tree, pool_tree, chunk_items, ro_compat)
        };
        self.before.recheck(pool.store.disk_mut())?;
        if !read(last, last.size, &mut []) {
            return Err(Media);
        }
        pool.store.disk_mut().allowed = true;
        pool.write_replacement(&writes)?;
        *completed = ReinstallStep::Blocks;
        drop(writes);

        // Only the inputs to slot() are needed here. Do not adopt or run
        // post-commit maintenance on this disposable recovery mount.
        self.before.recheck(pool.store.disk_mut())?;
        if !read(last, last.size, &mut []) {
            return Err(Media);
        }
        pool.chunk_tree = chunk_tree;
        pool.pool_tree = pool_tree;
        pool.chunk_items = chunk_items;
        pool.ro_compat = ro_compat;
        pool.store.set_read_only(false);
        pool.last = pool.write_slot(n, time, true)?;
        *completed = ReinstallStep::Commit;
        let (_, root) = pool.recovery_head().ok_or(Refused)?;
        let retained = pool.ring.kept();
        drop(pool);

        // Predict which positions this single commit displaced. Do not
        // trust a new root number alone or accept unrelated lost history.
        let mut after = self.before;
        after
            .ring
            .kept
            .retain(|(old, _)| retained.iter().any(|r| r.commit == old.commit));
        after.ring.kept.push((root, time));
        after.recheck(disk)?;
        let mut receipt = ReinstallReceipt {
            after,
            uuid: self.uuid,
            pin: self.pin,
        };
        let mut cold = receipt.check(&mut *disk, manifest)?;
        *completed = ReinstallStep::System;
        receipt.after.recheck(cold.store.disk_mut())?;
        // Only selector writes are allowed on this second view. Its
        // store stays read-only throughout the final compatibility read.
        cold.mode = Mode::ReadWrite;
        cold.arm_trial_if(self.uuid, || read(last, last.size, &mut []))?;
        receipt.after.record.generation += 1;
        receipt.after.record.trial = TrialState::Armed(self.uuid);
        Ok(receipt)
    }
}

/// The manifest names all paths relative to the sealed system volume.
pub(super) fn system_files(m: &Manifest) -> impl Iterator<Item = (&Entry, &str)> {
    m.entries().iter().map(|e| (e, e.path.as_str()))
}

/// One file window at a time. Drain the dirty pages into the isolated
/// overlay at aligned extent boundaries, never into the live pool. This
/// avoids retaining a second in-memory copy of the entire payload.
pub(super) fn copy_files<'a>(
    p: &mut Pool<impl Disk>,
    vol: VolId,
    files: impl Iterator<Item = (&'a Entry, &'a str)>,
    now: u64,
    read: &mut impl FnMut(&Entry, u64, &mut [u8]) -> bool,
) -> Result<(), ReinstallError> {
    let mut buffer = alloc::vec![0; WINDOW];
    for (entry, path) in files {
        let mut dir = ROOT_OBJ;
        let mut parts = path.rsplitn(2, '/');
        let name = parts.next().ok_or(Media)?;
        if let Some(path) = parts.next() {
            for part in path.split('/') {
                dir = match p.lookup(vol, dir, part.as_bytes())? {
                    Some(obj) => obj,
                    None => p.create(vol, dir, part.as_bytes(), ObjKind::Dir, DIR, now)?,
                };
            }
        }
        let owner = Owner {
            mode: u32::from(entry.mode),
            ..DIR
        };
        let obj = p.create(vol, dir, name.as_bytes(), ObjKind::File, owner, now)?;
        let mut hash = ContentHasher::new();
        let mut at = 0;
        while at < entry.size {
            let count = (entry.size - at).min(WINDOW as u64) as usize;
            let bytes = buffer.get_mut(..count).ok_or(Media)?;
            if !read(entry, at, bytes) {
                return Err(Media);
            }
            hash.update(bytes);
            p.write(vol, obj, at, bytes, now)?;
            p.write_data(p.next)?;
            at += count as u64;
        }
        hash.verify(entry).map_err(|_| Media)?;
    }
    Ok(())
}

impl ReinstallReceipt {
    /// Verify the selected installation record, full root and all sealed
    /// files independently after the exclusive writer is closed.
    pub fn verify(self, disk: &mut impl Disk, manifest: &Manifest) -> Result<(), ReinstallError> {
        // Reaching this reader proves only the writer's readbacks.
        // Its evidence cannot substitute for a fresh observation.
        let incomplete = Uncertain(ReinstallStep::Trial);
        drop(self.check(&mut *disk, manifest).map_err(|_| incomplete)?);
        self.after.recheck(disk).map_err(|_| incomplete)
    }

    fn check<D: Disk>(&self, disk: D, manifest: &Manifest) -> Result<Pool<D>, ReinstallError> {
        if manifest.pin() != self.pin {
            return Err(Refused);
        }
        let (mut p, _) = Pool::open_inner(disk, None, Admission::Recovery(&self.after.ring))
            .map_err(|_| Refused)?;
        self.after.check(&p, self.after.head()?)?;
        p.system_to_serve(None).map_err(|_| Refused)?;
        let vol = p.system_volume(self.uuid).map_err(|_| Refused)?;
        if p.volume(&staged_system_name(&self.uuid))? != Some(vol) {
            return Err(Refused);
        }
        drop(p.data_identity().map_err(|_| Refused)?);
        p.compatibility(vol).map_err(|_| Refused)?;
        verify_files(&mut p, vol, system_files(manifest))?;
        Ok(p)
    }
}

/// Read a complete pinned file set on a cold pool. A fresh installation
/// also uses this for the separate, user-editable copy of Sumi Edit.
pub(super) fn verify_files<'a>(
    p: &mut Pool<impl Disk>,
    vol: VolId,
    files: impl Iterator<Item = (&'a Entry, &'a str)>,
) -> Result<(), ReinstallError> {
    let mut buffer = alloc::vec![0; WINDOW];
    for (entry, path) in files {
        let mut obj = ROOT_OBJ;
        for part in path.split('/') {
            let stat = p.stat(vol, obj)?;
            if (stat.kind, stat.uid, stat.gid, stat.mode) != (ObjKind::Dir, 0, 0, DIR.mode) {
                return Err(Refused);
            }
            obj = p.lookup(vol, obj, part.as_bytes())?.ok_or(Refused)?;
        }
        let stat = p.stat(vol, obj)?;
        if (stat.kind, stat.uid, stat.gid, stat.mode, stat.size)
            != (ObjKind::File, 0, 0, u32::from(entry.mode), entry.size)
        {
            return Err(Refused);
        }
        let mut hash = ContentHasher::new();
        let mut at = 0;
        while at < entry.size {
            let count = (entry.size - at).min(WINDOW as u64) as usize;
            let bytes = buffer.get_mut(..count).ok_or(Refused)?;
            if p.read(vol, obj, at, bytes)? != count {
                return Err(Refused);
            }
            hash.update(bytes);
            at += count as u64;
        }
        hash.verify(entry).map_err(|_| Refused)?;
    }
    Ok(())
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
