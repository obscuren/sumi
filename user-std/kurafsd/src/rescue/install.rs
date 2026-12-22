//! Read the second disk as a same-build installation source (K-R1).
//!
//! A review drops its reader. Apply opens the bay again, checks the
//! original identity and repeats *all* payload checks before the target
//! can be written. A valid checksum on a removable disk proves nothing
//! about who supplied its contents. Only the boot module supplies a pin.
//! No path, owner or mode from the disk chooses a target path or mode.

use super::{ReadOnlyDisk, authority::Source};
use crate::{
    blk::BlkDisk,
    export::{Export, ExportLink},
};
use sumi_install::{self as media, ContentHasher, Entry, Manifest, Pin};
use sumi_kurafs::{
    Disk, Guid, Mode, ObjId, ObjKind, Pool, ROOT_OBJ, RootId, SystemArch, TrialState, VolId,
    VolumeKind,
    format::system::{MANIFEST_MAX, MANIFEST_PATH},
};

type Reader = ReadOnlyDisk<BlkDisk<ExportLink>>;
const NO_PIN: &str = "This recovery image has no valid installation pin for this processor.";
const NO_MEDIA: &str =
    "Connect the matching Sumi installation disk as the second disk. It will only be read.";
const UNTRUSTED: &str =
    "The installation disk is damaged or does not match this build. No system was staged.";
const CHANGED: &str = "The installation disk changed. Start a new review.";

#[cfg(target_os = "sumi")]
pub(super) fn boot_pin() -> Option<Pin> {
    use std::io::Read;
    // The longest spelling is under 128 bytes. Read one bounded prefix
    // including enough for the strict decoder to reject trailing data.
    let path = format!("/boot/{}", media::PIN_PATH);
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(128)
        .read_to_end(&mut bytes)
        .ok()?;
    Pin::decode(&bytes).ok()
}

/// Physical and logical identity. Even an identical copy on a new
/// generation needs a new review. A commit number alone can be reused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    pub pool: Guid,
    device: Guid,
    root: RootId,
    generation: u64,
    size: u64,
    pin: Pin,
}

/// One read-only driver connection. Keep the parsed manifest separate
/// from the payload reader so staging can check every streamed chunk
/// against the entries without cloning a potentially 4 MiB manifest.
pub(super) struct Medium {
    pub id: Identity,
    pub manifest: Manifest,
    pub system: Vec<u8>,
    pub payload: Payload,
}

pub(super) struct Payload {
    pool: Pool<Reader>,
    volume: VolId,
    sys: ObjId,
}

impl Medium {
    pub(super) fn verify(
        bay: Option<&mut Export>,
        pin: Option<Pin>,
        target: Source,
        expected: Option<Identity>,
    ) -> Result<Box<Self>, &'static str> {
        let disk = bay.and_then(Export::installation_reader).ok_or(NO_MEDIA)?;
        Self::read(disk, pin, Some(target), expected)
    }

    /// An all-zero target has no pool identifiers to compare. For that
    /// operation the two distinct device nodes, a verified nonempty
    /// source and a second whole-disk zero check establish separation.
    pub(super) fn read(
        disk: BlkDisk<ExportLink>,
        pin: Option<Pin>,
        target: Option<Source>,
        expected: Option<Identity>,
    ) -> Result<Box<Self>, &'static str> {
        let pin = pin
            .filter(|p| SystemArch::this().is_some_and(|a| a.name() == p.arch.name()))
            .ok_or(NO_PIN)?;
        let generation = disk.generation();
        let size = disk.size();
        let mut pool = Pool::open(ReadOnlyDisk::new(disk), Mode::ReadOnly).map_err(|_| NO_MEDIA)?;
        let (device, root) = pool.recovery_head().ok_or(UNTRUSTED)?;
        let id = Identity {
            pool: pool.uuid(),
            device,
            root,
            generation,
            size,
            pin,
        };
        if expected.is_some_and(|reviewed| reviewed != id) {
            return Err(CHANGED);
        }
        let record = pool.install_record().ok_or(UNTRUSTED)?;
        if target.is_some_and(|target| {
            id.pool == target.pool
                || device == target.device
                || record.install == target.installation
        }) || record.default_system.is_some()
            || record.trial != TrialState::None
            || record.provisioned.is_some()
            || record.fresh
            || !pool.pending_homes().map_err(|_| UNTRUSTED)?.is_empty()
        {
            return Err(NO_MEDIA);
        }
        let volumes = pool.volumes().map_err(|_| UNTRUSTED)?;
        let [v] = volumes.as_slice() else {
            return Err(NO_MEDIA);
        };
        if v.kind != VolumeKind::File
            || v.name != media::MEDIA_VOLUME
            || pool.volume(media::MEDIA_VOLUME).ok().flatten() != Some(v.id)
        {
            return Err(NO_MEDIA);
        }
        let (obj, len) = file(&mut pool, v.id, ROOT_OBJ, media::MEDIA_MANIFEST).ok_or(UNTRUSTED)?;
        if len > media::MAX_MANIFEST_BYTES as u64 {
            return Err(UNTRUSTED);
        }
        let mut bytes = vec![0; len as usize];
        if pool.read(v.id, obj, 0, &mut bytes).ok() != Some(bytes.len()) {
            return Err(UNTRUSTED);
        }
        let manifest = media::verify_manifest(&bytes, &pin).map_err(|_| UNTRUSTED)?;
        drop(bytes);

        let sys = pool
            .lookup(v.id, ROOT_OBJ, media::MEDIA_CONTENT.as_bytes())
            .ok()
            .flatten()
            .ok_or(UNTRUSTED)?;
        let mut payload = Payload {
            pool,
            volume: v.id,
            sys,
        };
        let system = payload.verify(&manifest).ok_or(UNTRUSTED)?;
        Ok(Box::new(Self {
            id,
            manifest,
            system,
            payload,
        }))
    }
}

/// Resolve exact components inside the volume. A symlink cannot provide
/// a directory or file, even when it names another entry of the build.
fn file(
    pool: &mut Pool<Reader>,
    volume: VolId,
    mut parent: ObjId,
    path: &str,
) -> Option<(ObjId, u64)> {
    for name in path.split('/') {
        parent = pool.lookup(volume, parent, name.as_bytes()).ok()??;
    }
    let st = pool.stat(volume, parent).ok()?;
    (st.kind == ObjKind::File).then_some((parent, st.size))
}

impl Payload {
    /// Read at most one extent at a time. Capture etc/system from the
    /// same digest-verified stream used for the compatibility decision.
    fn verify(&mut self, manifest: &Manifest) -> Option<Vec<u8>> {
        let system_len = manifest.entry(MANIFEST_PATH)?.size;
        if system_len > MANIFEST_MAX as u64 {
            return None;
        }
        let mut system = Vec::with_capacity(system_len as usize);
        let mut data = vec![0; 128 * 1024];
        for entry in manifest.entries() {
            let (obj, len) = file(&mut self.pool, self.volume, self.sys, &entry.path)?;
            if len != entry.size {
                return None;
            }
            let mut hasher = ContentHasher::new();
            let mut offset = 0;
            while offset < len {
                let n = (len - offset).min(data.len() as u64) as usize;
                if self
                    .pool
                    .read(self.volume, obj, offset, &mut data[..n])
                    .ok()?
                    != n
                {
                    return None;
                }
                hasher.update(&data[..n]);
                if entry.path == MANIFEST_PATH {
                    system.extend_from_slice(&data[..n]);
                }
                offset += n as u64;
            }
            hasher.verify(entry).ok()?;
        }
        self.pool.revalidate_disk().ok()?;
        Some(system)
    }

    /// The engine hashes the staged bytes again. An empty request is a
    /// generation check at a publication boundary, including the last
    /// check before arming the trial. A lost connection never reopens.
    pub(super) fn read(&mut self, entry: &Entry, offset: u64, out: &mut [u8]) -> bool {
        if self.pool.revalidate_disk().is_err() {
            return false;
        }
        if out.is_empty() {
            return offset == entry.size;
        }
        let Some((obj, len)) = file(&mut self.pool, self.volume, self.sys, &entry.path) else {
            return false;
        };
        len == entry.size && self.pool.read(self.volume, obj, offset, out).ok() == Some(out.len())
    }
}
