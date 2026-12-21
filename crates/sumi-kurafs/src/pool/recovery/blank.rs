//! New installations on an entirely empty disk (Stage 7F, D18 and D33).
//!
//! A missing GPT, a missing installation record and missing accounts
//! prove nothing about prior use. Read every sector before proposing a
//! change and repeat the proof under exclusion. Never open a target pool
//! for writing. Build the exact image twice in a bounded private overlay,
//! including the complete sealed system and first-boot volumes.
//!
//! The first sector is the publication point. Both new GPT arrays name
//! the guard (see [`crate::gpt`]). No valid header is written until the
//! entire pool has passed a cold readback. A cut before the final MBR
//! leaves either no discoverable pool or a guarded partition that every
//! launcher refuses. Nothing here resumes a partial installation.

use super::ReinstallError;
use super::reinstall::{
    DIR, STAGING_LIMIT, WINDOW, copy_files, reservation, system_files, verify_files,
};
use crate::{
    Disk, DiskError, Error, FormatOptions, Guid, MIN_POOL_BYTES, Mode, NAMED_SYSTEM, ObjKind,
    Owner, Partition, Pool, ROOT_OBJ, SECTOR, SystemArch, SystemManifest, TrialState, VolumeKind,
    allocator::{Need, Purpose},
    format::system::MANIFEST_PATH,
    gpt::{self, RecoveryPartition},
    quota::Trial,
};
use alloc::{collections::BTreeMap, vec, vec::Vec};
use sumi_install::{Entry, Manifest, Pin, verify_entry};

use BlankError::{Incompatible, Media, NoSpace, Refused, Uncertain};

/// Last durable evidence. These steps cannot authorize resumption.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlankStep {
    /// Only the inputs are known good. The first write may have reached disk.
    Inputs,
    /// The pending marker was flushed and read back.
    Guard,
    /// The guarded pool, its selected system and both GPT arrays were verified.
    Body,
    /// Both GPT headers are durable. Publication may have reached disk.
    Tables,
    /// The writer read back the final MBR. Independent verification is pending.
    Published,
}

/// Refusal before any target write, or the last completed check after
/// the first write was attempted. Never retry a failed write automatically.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlankError {
    /// The disk, identity, authorization or current attachment is unsuitable.
    Refused,
    /// The system cannot be installed by the running build.
    Incompatible,
    /// The disk or the bounded staging space is too small.
    NoSpace,
    /// The trusted source could not supply the reviewed files.
    Media,
    /// One or more writes may be durable. Reinspect on a new connection.
    Uncertain(BlankStep),
}

impl core::fmt::Display for BlankError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Refused => "Cannot confirm a blank disk and a current review. No installation started.",
            Incompatible => "The system build is incompatible with this installation.",
            NoSpace => "The system cannot fit on this disk or in installation staging memory.",
            Media => "The installation disk changed or could not be verified.",
            Uncertain(step) => {
                let last = match step {
                    BlankStep::Inputs => "Inputs checked. The first write is unconfirmed.",
                    BlankStep::Guard => "Installation started. System contents are unconfirmed.",
                    BlankStep::Body => "System verified. Partition tables are unconfirmed.",
                    BlankStep::Tables => "Partition tables verified. Publication is unconfirmed.",
                    BlankStep::Published => {
                        "Publication read back. Independent verification failed."
                    }
                };
                return write!(
                    f,
                    "{last} Stop and inspect the disk. Do not retry automatically."
                );
            }
        })
    }
}

impl From<Error> for BlankError {
    fn from(error: Error) -> Self {
        match error {
            Error::NoSpace | Error::TooBig | Error::Disk(DiskError::OutOfRange) => NoSpace,
            _ => Refused,
        }
    }
}

impl From<ReinstallError> for BlankError {
    fn from(error: ReinstallError) -> Self {
        match error {
            ReinstallError::NoSpace => NoSpace,
            ReinstallError::Media => Media,
            _ => Refused,
        }
    }
}

/// A plan retains the choices and a fingerprint of all projected writes,
/// never payload data, a device handle or authority. The service must bind
/// this value to the exact device, generation, console, deadline and text.
pub struct BlankPlan {
    target: u64,
    pin: Pin,
    conf: Vec<u8>,
    now: u64,
    ids: Ids,
    required: u64,
    digest: [u8; 32],
}

/// All identities are fixed during review. A failed random source or
/// a repeated identifier cannot produce an ambiguous installation.
struct Ids {
    disk: Guid,
    partition: Guid,
    pool: Guid,
    device: Guid,
    installation: Guid,
    sys: Guid,
    usr: Guid,
    apps: Guid,
    etc: Guid,
    var: Guid,
}

impl Ids {
    fn new(mut random: impl FnMut() -> Option<Guid>) -> Result<Self, BlankError> {
        let mut ids = [[0; 16]; 10];
        for id in &mut ids {
            *id = random().ok_or(Refused)?;
        }
        for (i, id) in ids.iter().enumerate() {
            if *id == [0; 16] || ids.iter().take(i).any(|other| other == id) {
                return Err(Refused);
            }
        }
        let [
            disk,
            partition,
            pool,
            device,
            installation,
            sys,
            usr,
            apps,
            etc,
            var,
        ] = ids;
        Ok(Self {
            disk,
            partition,
            pool,
            device,
            installation,
            sys,
            usr,
            apps,
            etc,
            var,
        })
    }
}

/// A successful writer cannot vouch for itself. Drop it and check the
/// complete installation using [`BlankReceipt::verify`] on a fresh reader.
#[must_use = "reopen the installed disk independently and verify the receipt"]
pub struct BlankReceipt {
    plan: BlankPlan,
    partition: RecoveryPartition,
    spans: Vec<(u64, usize)>,
}

/// The zero check has no fast path for an apparently missing GPT. Reject
/// a short last sector and every failed transfer, including at the tail.
fn empty(disk: &mut impl Disk, size: u64) -> Result<(), BlankError> {
    if disk.size() != size || !size.is_multiple_of(SECTOR as u64) {
        return Err(Refused);
    }
    if size < MIN_POOL_BYTES {
        return Err(NoSpace);
    }
    disk.revalidate().map_err(|_| Refused)?;
    let mut buffer = vec![0; WINDOW];
    let mut at = 0;
    while at < size {
        let n = (size - at).min(WINDOW as u64) as usize;
        let bytes = buffer.get_mut(..n).ok_or(Refused)?;
        // A short transfer must not inherit zeros from the preceding window.
        bytes.fill(0xff);
        disk.read(at, bytes).map_err(|_| Refused)?;
        if bytes.iter().any(|b| *b != 0) {
            return Err(Refused);
        }
        at += n as u64;
    }
    disk.revalidate().map_err(|_| Refused)
}

// Use the same physical overlay as preserving reinstall. Cap even the
// total writes to it, including format, commit and selector overwrites.
struct Projection<'a> {
    trial: Trial<'a>,
    remaining: u64,
}

impl Disk for Projection<'_> {
    fn size(&self) -> u64 {
        self.trial.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.trial.read(off, buf)
    }
    fn write(&mut self, off: u64, bytes: &[u8]) -> Result<(), DiskError> {
        crate::disk::check(off, bytes.len(), self.size())?;
        self.remaining = self
            .remaining
            .checked_sub(bytes.len() as u64)
            .ok_or(DiskError::OutOfRange)?;
        self.trial.write(off, bytes)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        Ok(())
    }
}

type Writes = BTreeMap<u64, Vec<u8>>;

/// Only the pinned Edit bundle also gets a writable copy. The system
/// volume keeps its installation source, as on host-built desktop disks.
fn applications(manifest: &Manifest) -> impl Iterator<Item = (&Entry, &str)> {
    manifest.entries().iter().filter_map(|entry| {
        let path = entry.path.strip_prefix("share/applications/")?;
        path.starts_with("Edit.app/").then_some((entry, path))
    })
}

impl BlankPlan {
    /// Validate the whole target and the exact installation before offering
    /// confirmation. The caller verifies the manifest against its boot pin
    /// and supplies the trusted boot console configuration (1–65,536 bytes),
    /// wall time in nanoseconds and ten independent GUIDs. Every file read
    /// must fill the requested window from the same verified attachment.
    pub fn prepare(
        disk: &mut impl Disk,
        manifest: &Manifest,
        system: &[u8],
        console_conf: &[u8],
        now_ns: u64,
        random: impl FnMut() -> Option<Guid>,
        mut read: impl FnMut(&Entry, u64, &mut [u8]) -> bool,
    ) -> Result<Self, BlankError> {
        let target = disk.size();
        empty(disk, target)?;
        let arch = SystemArch::this().ok_or(Incompatible)?;
        let entry = manifest.entry(MANIFEST_PATH).ok_or(Incompatible)?;
        verify_entry(entry, system).map_err(|_| Media)?;
        if manifest.identity().arch.name() != arch.name()
            || SystemManifest::decode(system) != Some(SystemManifest::for_arch(arch))
            || !(1..=65536).contains(&console_conf.len())
        {
            return Err(Incompatible);
        }
        let mut plan = Self {
            target,
            pin: manifest.pin(),
            conf: console_conf.to_vec(),
            now: now_ns,
            ids: Ids::new(random)?,
            required: 0,
            digest: [0; 32],
        };
        let (_, writes) = plan.project(disk, manifest, &mut read)?;
        plan.required = writes.values().map(|b| b.len() as u64).sum();
        plan.digest = fingerprint(&writes);
        let last = manifest.entries().last().ok_or(Media)?;
        if !read(last, last.size, &mut []) {
            return Err(Media);
        }
        disk.revalidate().map_err(|_| Refused)?;
        Ok(plan)
    }

    /// Bytes in the final physical write set, including GPT, labels and
    /// metadata. Additional unallocated space remains for normal operation.
    pub fn required_bytes(&self) -> u64 {
        self.required
    }

    /// Consume the exact plan on the exclusive device. The owner of that
    /// connection checks the device identity and generation independently.
    /// `ready` is the final authorization check before the first write.
    /// A zero-length read at the last entry's end checks the medium before
    /// every phase. No write, flush or publication is retried.
    pub fn execute(
        self,
        disk: &mut impl Disk,
        manifest: &Manifest,
        mut read: impl FnMut(&Entry, u64, &mut [u8]) -> bool,
        mut ready: impl FnMut() -> bool,
    ) -> Result<BlankReceipt, BlankError> {
        if manifest.pin() != self.pin {
            return Err(Media);
        }
        let (layout, writes) = self.project(disk, manifest, &mut read)?;
        if fingerprint(&writes) != self.digest {
            return Err(Refused);
        }
        let last = manifest.entries().last().ok_or(Media)?;
        let mut current = || read(last, last.size, &mut []);
        empty(disk, self.target)?;
        if !current() {
            return Err(Media);
        }
        if !ready() {
            return Err(Refused);
        }
        self.publish(disk, manifest, layout, writes, &mut current)
    }

    /// Project all work without forwarding a single write or flush to
    /// either attachment. Format, the tree commit and both selector copies
    /// must fit together before the service can spend the operator's consent.
    fn project(
        &self,
        disk: &mut impl Disk,
        manifest: &Manifest,
        read: &mut impl FnMut(&Entry, u64, &mut [u8]) -> bool,
    ) -> Result<(RecoveryPartition, Writes), BlankError> {
        if disk.size() != self.target {
            return Err(Refused);
        }
        let mut stage = Projection {
            trial: Trial::new(disk),
            remaining: STAGING_LIMIT,
        };
        let ids = &self.ids;
        let (start, len) =
            gpt::write_fresh(&mut stage, ids.partition, ids.disk).map_err(|_| NoSpace)?;
        if len < MIN_POOL_BYTES {
            return Err(NoSpace);
        }
        let opts = FormatOptions {
            pool_uuid: ids.pool,
            device_uuid: ids.device,
            install_uuid: ids.installation,
            now_ns: self.now,
        };
        let part = Partition::new(&mut stage, start, len).map_err(|_| Refused)?;
        let mut p = Pool::format_fresh_install(part, &opts)?;
        let now = self.now;
        let sys = p.create_volume(NAMED_SYSTEM, ids.sys, VolumeKind::Sealed, DIR, now)?;
        let usr = p.create_volume("usr", ids.usr, VolumeKind::File, DIR, now)?;
        let apps = p.create_volume("applications", ids.apps, VolumeKind::File, DIR, now)?;
        let etc = p.create_volume("etc", ids.etc, VolumeKind::File, DIR, now)?;
        let var = p.create_volume("var", ids.var, VolumeKind::File, DIR, now)?;
        let local = p.create(usr, ROOT_OBJ, b"local", ObjKind::Dir, DIR, now)?;
        for parent in [ROOT_OBJ, local] {
            for name in [b"bin", b"lib"] {
                p.create(usr, parent, name, ObjKind::Dir, DIR, now)?;
            }
        }
        for name in ["log", "state", "private"] {
            p.create(var, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, DIR, now)?;
        }
        let conf = p.create(
            etc,
            ROOT_OBJ,
            b"console.conf",
            ObjKind::File,
            Owner { mode: 0o644, ..DIR },
            now,
        )?;
        p.write(etc, conf, 0, &self.conf, now)?;

        // The metadata batch covers both copies of Edit. File writes
        // continue to reserve their own data with normal margins intact.
        let need = reservation(manifest, applications(manifest))?;
        p.reserve(
            Need {
                meta: need.meta,
                ..Need::default()
            },
            Purpose::Normal,
        )?;
        p.history.restoring = true;
        p.store.space_mut().start_batch();
        copy_files(&mut p, sys, system_files(manifest), now, read)?;
        copy_files(&mut p, apps, applications(manifest), now, read)?;
        p.commit(now)?;
        p.set_default_system(ids.sys)?;
        drop(p);
        let layout = gpt::recovery_partition(&mut stage).map_err(|_| Refused)?;
        if layout
            != (RecoveryPartition {
                disk: ids.disk,
                partition: ids.partition,
                start,
                len,
            })
        {
            return Err(Refused);
        }
        let writes = stage.trial.into_writes();
        // Ordered, disjoint ranges give the same view to the writer and
        // both readers. Only the exact publication sector can overlap the
        // pending marker.
        let mut end = 0;
        for (&off, bytes) in &writes {
            if off < end || bytes.is_empty() || bytes.len() > WINDOW {
                return Err(Refused);
            }
            end = off + bytes.len() as u64;
        }
        for header in self.headers() {
            if writes.get(&header).map(Vec::len) != Some(SECTOR) {
                return Err(Refused);
            }
        }
        if writes.get(&0).map(Vec::len) != Some(SECTOR) {
            return Err(Refused);
        }
        Ok((layout, writes))
    }

    fn headers(&self) -> [u64; 2] {
        [SECTOR as u64, self.target - SECTOR as u64]
    }

    fn publish(
        self,
        disk: &mut impl Disk,
        manifest: &Manifest,
        layout: RecoveryPartition,
        writes: Writes,
        current: &mut impl FnMut() -> bool,
    ) -> Result<BlankReceipt, BlankError> {
        // Preserve the actual protective partition entry and signature.
        // Mark only the boot-code area. Even if no further writes reach
        // disk, the MBR makes this a used disk with a damaged table.
        let mbr = writes.get(&0).ok_or(Refused)?;
        let mut pending = [0; SECTOR];
        pending.copy_from_slice(mbr);
        pending[..446].fill(0xa5);
        let mut error = Uncertain(BlankStep::Inputs);
        disk.write(0, &pending).map_err(|_| error)?;
        disk.flush().map_err(|_| error)?;
        let mut buffer = vec![0; WINDOW];
        compare(disk, 0, &pending, &mut buffer).map_err(|_| error)?;

        error = Uncertain(BlankStep::Guard);
        let headers = self.headers();
        let body = || {
            writes
                .iter()
                .filter(|(off, _)| **off != 0 && !headers.contains(off))
        };
        if !current() {
            return Err(error);
        }
        disk.revalidate().map_err(|_| error)?;
        for (&off, bytes) in body() {
            disk.write(off, bytes).map_err(|_| error)?;
        }
        disk.flush().map_err(|_| error)?;
        for (&off, bytes) in body() {
            compare(disk, off, bytes, &mut buffer).map_err(|_| error)?;
        }
        // Verify the pool using its known bounds. No launcher can find
        // the partition yet. The projection supplies no reads or caches.
        self.check(disk, layout.start, layout.len, manifest)
            .map_err(|_| error)?;
        compare(disk, 0, &pending, &mut buffer).map_err(|_| error)?;

        error = Uncertain(BlankStep::Body);
        if !current() {
            return Err(error);
        }
        disk.revalidate().map_err(|_| error)?;
        for off in headers {
            disk.write(off, writes.get(&off).ok_or(error)?)
                .map_err(|_| error)?;
        }
        disk.flush().map_err(|_| error)?;
        // Read back every projected byte again. A misplaced header could
        // have damaged a block checked at the preceding barrier.
        for (&off, bytes) in writes.range(1..) {
            compare(disk, off, bytes, &mut buffer).map_err(|_| error)?;
        }
        compare(disk, 0, &pending, &mut buffer).map_err(|_| error)?;

        error = Uncertain(BlankStep::Tables);
        if !current() {
            return Err(error);
        }
        disk.revalidate().map_err(|_| error)?;
        disk.write(0, mbr).map_err(|_| error)?;
        disk.flush().map_err(|_| error)?;
        compare(disk, 0, mbr, &mut buffer).map_err(|_| error)?;
        let partition = gpt::recovery_partition(disk).map_err(|_| error)?;
        if partition != layout {
            return Err(error);
        }
        let spans = writes
            .into_iter()
            .map(|(at, bytes)| (at, bytes.len()))
            .collect();
        Ok(BlankReceipt {
            plan: self,
            partition,
            spans,
        })
    }

    /// Check the fresh state and the actual paths, modes and bytes on
    /// a cold reader. No provisioned account or trial is permitted.
    fn check(
        &self,
        disk: &mut impl Disk,
        start: u64,
        len: u64,
        manifest: &Manifest,
    ) -> Result<(), BlankError> {
        let part = Partition::new(disk, start, len).map_err(|_| Refused)?;
        let mut p = Pool::open(part, Mode::ReadOnly).map_err(|_| Refused)?;
        let record = p.install_record().ok_or(Refused)?;
        let system = p.system_to_serve(None).map_err(|_| Refused)?;
        if p.uuid() != self.ids.pool
            || record.install != self.ids.installation
            || !record.fresh
            || record.provisioned.is_some()
            || record.trial != TrialState::None
            || system.uuid != self.ids.sys
            || p.volume(NAMED_SYSTEM)? != Some(system.vol)
            || p.volumes()?.len() != 5
            || p.volume("service/accountd")?.is_some()
        {
            return Err(Refused);
        }
        let apps = p.volume("applications")?.ok_or(Refused)?;
        verify_files(&mut p, system.vol, system_files(manifest))?;
        verify_files(&mut p, apps, applications(manifest))?;
        p.revalidate_disk().map_err(|_| Refused)?;
        Ok(())
    }
}

fn compare(
    disk: &mut impl Disk,
    off: u64,
    expected: &[u8],
    buffer: &mut [u8],
) -> Result<(), BlankError> {
    let bytes = buffer.get_mut(..expected.len()).ok_or(Refused)?;
    disk.read(off, bytes).map_err(|_| Refused)?;
    (bytes == expected).then_some(()).ok_or(Refused)
}

fn include(h: &mut blake3::Hasher, off: u64, bytes: &[u8]) {
    h.update(&off.to_le_bytes());
    h.update(&(bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

// Compare the same physical plan at review, execution and an unrelated
// reopen. Sorted offsets and exact lengths bind even zero-filled ranges.
fn fingerprint(writes: &Writes) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    for (&off, bytes) in writes {
        include(&mut h, off, bytes);
    }
    *h.finalize().as_bytes()
}

impl BlankReceipt {
    /// Confirm publication on an independent read-only connection of the
    /// same generation. Any disagreement is an uncertain outcome. Stop.
    pub fn verify(self, disk: &mut impl Disk, manifest: &Manifest) -> Result<(), BlankError> {
        let error = Uncertain(BlankStep::Published);
        disk.revalidate().map_err(|_| error)?;
        if disk.size() != self.plan.target
            || manifest.pin() != self.plan.pin
            || gpt::recovery_partition(disk) != Ok(self.partition)
        {
            return Err(error);
        }
        let mut buffer = vec![0; WINDOW];
        let mut h = blake3::Hasher::new();
        for (off, len) in self.spans {
            let bytes = buffer.get_mut(..len).ok_or(error)?;
            disk.read(off, bytes).map_err(|_| error)?;
            include(&mut h, off, bytes);
        }
        if h.finalize().as_bytes() != &self.plan.digest {
            return Err(error);
        }
        self.plan
            .check(disk, self.partition.start, self.partition.len, manifest)
            .map_err(|_| error)
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
