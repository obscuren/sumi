//! Destination admission (KuraFS stage 6, step 6K-5; recovery spec "Export and partial
//! recovery" and "Entry and trust"; invariant K-E3): which device may become the export disk,
//! what it is, and the operator's consent to it.
//!
//! Admission has three steps, and nothing is written in any of them:
//!
//! 1. [`inspect`] looks at a device opened **without** write rights. It refuses, before
//!    reading anything, the pool's own device node and every node that is not the export disk
//!    ([`EXPORT_NODE`], owner ruling Q8: one export disk, `blk1`, in rescue only). It then
//!    probes the device ([`super::probe`]) and opens its FAT32 volume as the engine would
//!    ([`FatDestination::open`], [`FatDestination::open_to_check`]), so it refuses what the
//!    engine refuses: a device holding a Kura pool, an ambiguous layout, no FAT32 volume, a
//!    volume `sumi-fat` cannot use, and a volume whose FAT copies disagree (owner ruling
//!    2026-12-19: never opened, not even to read; export again). A Kura label carrying the
//!    source pool's UUID is the pool's own disk reached through another node (an alias of
//!    it): [`AdmitRefusal::SourceDisk`]. Any other Kura pool is a Kura export disk
//!    ([`Format::Kura`], 6K-4b, K-E4) only when it is shown to be one: its pool, raw on the
//!    whole device or the only partition of a GPT, opens read-only and holds exactly one
//!    live volume, a file volume `export` (a home being removed counts), no system, and no
//!    installation record or one naming no default system, trial or provisioning (module
//!    docs of `super::kura`); else it is [`OpenRefusal::KuraPool`]. Installation media is a
//!    Kura pool on `blk1` with the volume `install` (Q15), so it fails that rule, and so
//!    does every system disk. A dirty volume, or one with disk errors recorded, whose
//!    copies agree is admitted for checking only ([`Access::Check`]). The answer is a
//!    [`Candidate`]: the disk's [`Identity`], with the alias the operator is shown
//!    ([`Identity::alias`]).
//! 2. The operator is shown [`Identity::describe`] and confirms; that confirmation is a
//!    [`Consent`], made from the identity shown and the access asked
//!    ([`Consent::confirmed`]). It names the identity's digest, not the device: a consent
//!    for one disk does not admit another. 6K-6 makes it (rescue's affirmative console
//!    confirmation; rescue runs without `privd`, and physical console access is its
//!    authority, recovery spec "Entry and trust"). No uid is consulted.
//! 3. [`Candidate::admit`] takes the consent, which it consumes (one confirmation, one
//!    session), and an opener for the export disk with write rights. It checks the consent
//!    first (the identity it names, its age, the access it asks) and only then opens the
//!    device, so a wrong, old or check-only consent, or a busy disk ([`super::Sessions`]),
//!    never opens a writer: write authority is taken for the confirmed operation alone. It
//!    then inspects the opened device again and admits it only if it is still the disk the
//!    consent names: another disk, a moved volume, a volume that became dirty or a Kura pool
//!    in its place is [`AdmitRefusal::Changed`] (or the refusal it now earns). The answer is
//!    a [`Session`].
//!
//! # What "the same disk" means
//!
//! The recovery contract asks to revalidate "device identity, media generation" before
//! writing. Since KuraFS 6K-1 the export disk's driver reports a media generation
//! ([`Device::generation`]: the clock when the driver came up, moved on at every medium change
//! it sees) and ends every client connection on such a change (invariant D17), so a replug
//! inside a session is seen as `Gone`. The digest (below) binds the generation, so between
//! [`inspect`] and [`Candidate::admit`], two connections, a medium change the driver saw makes
//! the admission's digest differ: [`AdmitRefusal::Changed`]. A change the driver never sees
//! (a backing file swapped at the same size, a byte-identical copy) leaves the generation as
//! it was, and such a disk, its identity sectors unchanged, is still admitted even if its
//! files changed elsewhere in between (the test `gap_a_swap_the_driver_does_not_see_is_not_seen`).
//!
//! # Identity
//!
//! [`Identity::digest`] is BLAKE3 in derive-key mode ([`IDENTITY_CONTEXT`]) over the node name, the
//! device size, the format ([`Format`]), the layout, the volume's byte range,
//! for Kura the export volume UUID, the medium
//! generation the driver reports (none, or its value: 6K-1b), sector 0, sector 1
//! when the volume does not start at byte 0 (a GPT header, or the gap after an MBR), and the
//! volume's boot sector. `sumi-fat` never writes any of these (it writes FATs, FSInfo, directories
//! and clusters), so an export leaves the identity as it found it, and any change to them is a
//! changed disk. Two disks whose identity sectors are equal byte for byte (a `dd` copy, or the same
//! disk changed elsewhere) are the same disk to admission; inside a session the exclusive write
//! connection, which the driver is to end on a detach, is the guard against a swap that keeps them
//! (module docs of [`super::session`]). [`Identity::stable`] substitutes
//! tag 2 for the medium generation and is only a restart lookup key.
//!
//! On a Kura export disk the "volume's boot sector" is the first sector of the pool's label
//! (its magic, UUID, size and creation time), and on a GPT sector 1 is the GPT header. The
//! Kura engine writes its label only when the pool is formatted, and an export writes only
//! inside the pool's range, so a Kura export leaves the identity as it found it too.

use alloc::format;
use alloc::string::String;
use alloc::vec;

use sumi_fat::{CheckReason, Device, DeviceError};
use sumi_kurafs::BLOCK;
use sumi_kurafs::format::Label;
use sumi_tz::Rule;

use super::fat::{AsDisk, FatDestination, OpenRefusal};
use super::session::Session;

/// The export disk's device node (owner ruling Q8: one export disk, `blk1`, in rescue only).
/// 6K-1 binds it; no other node is ever admitted.
pub const EXPORT_NODE: &str = "/dev/blk1";

/// The derive-key context of [`Identity::digest`]. Public: the digest proves which disk was
/// shown, not who computed it.
pub const IDENTITY_CONTEXT: &str = "org.sumi.kurafs.export.identity.v1";

/// How long a [`Consent`] admits a disk: given, admitted and opened within this, or asked
/// again (120 s, as `privd`'s prepared approvals last).
pub const CONSENT_TTL_NS: u64 = 120_000_000_000;

const SECTOR: u64 = sumi_fat::SECTOR as u64;

/// Where the volume (FAT32) or pool (Kura) lies on the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// The whole device is the volume or pool.
    Whole,
    /// The one FAT32 partition of an MBR (FAT only).
    Mbr,
    /// The one basic data partition of a GPT (FAT), or a GPT's only partition, of the Kura
    /// type (Kura).
    Gpt,
}

/// What an export disk holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// A FAT32 volume ([`super::FatDestination`]).
    Fat32,
    /// A Kura pool holding one volume, `export` ([`super::KuraDestination`], 6K-4b).
    Kura,
}

/// What a disk is, as admission saw it (module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The device node it was reached through ([`EXPORT_NODE`]).
    pub node: String,
    /// The device's size in bytes.
    pub size: u64,
    pub format: Format,
    pub layout: Layout,
    /// The volume's (or pool's) byte range on the device.
    pub offset: u64,
    pub len: u64,
    /// FAT: the volume serial number and label from its boot sector. Kura: the first four
    /// bytes of the pool's UUID (big-endian) and the volume's name, `export`.
    pub volume_id: u32,
    pub label: [u8; 11],
    /// Kura: the pool's UUID (zero for FAT).
    pub pool: [u8; 16],
    /// Kura's export volume UUID, checked again before writable open.
    pub(crate) volume: [u8; 16],
    /// Same sectors and volume as the live digest, without a driver's
    /// per-boot generation. Only for locating a possible earlier export.
    /// Admission and write checks always use the live digest.
    pub stable: [u8; 32],
    /// Transient observation bound into the live digest. Use only in
    /// this boot and session, never as the durable resume ID.
    pub generation: Option<u64>,
    /// Binds everything above and the identity sectors (module docs).
    pub digest: [u8; 32],
}

impl Identity {
    /// The short name the operator is shown and may be asked to type: the volume serial as
    /// other systems show it (`7C42-A891`), or a Kura pool's UUID's first four bytes in the
    /// same form. Not unique across disks; the digest is what binds.
    pub fn alias(&self) -> String {
        format!(
            "{:04X}-{:04X}",
            self.volume_id >> 16,
            self.volume_id & 0xFFFF
        )
    }

    /// The volume label, trimmed; empty when it has none (`NO NAME`).
    pub fn label_text(&self) -> String {
        let s: String = self
            .label
            .iter()
            .map(|&b| {
                if b.is_ascii_graphic() || b == b' ' {
                    char::from(b)
                } else {
                    '?'
                }
            })
            .collect();
        let t = s.trim_end();
        if t == "NO NAME" {
            String::new()
        } else {
            String::from(t)
        }
    }

    /// The line the operator confirms: what, where and how large.
    pub fn describe(&self) -> String {
        let label = self.label_text();
        let name = if label.is_empty() {
            String::from("unnamed")
        } else {
            format!("\"{label}\"")
        };
        let place = match self.layout {
            Layout::Whole => "the whole disk",
            Layout::Mbr => "an MBR partition",
            Layout::Gpt => "a GPT partition",
        };
        match self.format {
            Format::Fat32 => format!(
                "FAT32 volume {name}, serial {}, {} on {} ({place}).",
                self.alias(),
                size_text(self.len),
                self.node
            ),
            Format::Kura => format!(
                "Kura export pool {}, volume {name}, {} on {} ({place}); files keep their \
                 owners and permissions.",
                self.alias(),
                size_text(self.len),
                self.node
            ),
        }
    }
}

/// `n` bytes in MiB or GiB with one decimal.
fn size_text(n: u64) -> String {
    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;
    let (unit, div) = if n >= GIB { ("GiB", GIB) } else { ("MiB", MIB) };
    let tenths = n.saturating_mul(10) / div;
    format!("{}.{} {unit}", tenths / 10, tenths % 10)
}

/// What a session may do with the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Export to it ([`super::execute_watched`]).
    Write,
    /// Validate what an earlier export left on it ([`super::check`]), writing nothing.
    Check,
}

/// What admission compares a device with: where the pool being exported from lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Context<'a> {
    /// The device node the pool is served from (`/dev/blk0`): never admitted.
    pub source_node: &'a str,
    /// The pool's UUID: a Kura label carrying it is the pool's own disk.
    pub source_pool: [u8; 16],
}

/// Why a device is not admitted. Nothing is written for any of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmitRefusal {
    /// The node is not the export disk ([`EXPORT_NODE`], Q8). Nothing was read.
    NotExportDisk,
    /// It is the pool's own disk: its node, or a Kura label with the source pool's UUID
    /// (the same disk reached through another node).
    SourceDisk,
    /// The probe or the volume refused it ([`OpenRefusal`]; [`OpenRefusal::KuraPool`] is
    /// installation media or another pool). Never [`OpenRefusal::NeedsCheck`]: such a
    /// volume is admitted for [`Access::Check`].
    Volume(OpenRefusal),
    /// The consent asks to write a volume admitted for checking only (dirty, or disk errors
    /// recorded).
    CheckOnly(CheckReason),
    /// The consent names another disk than this candidate.
    WrongIdentity,
    /// The device is no longer the disk the operator confirmed: another disk, its volume
    /// moved, it became dirty since it was shown, or its driver saw a medium change (6K-1b).
    /// Show it again and ask again. (A swap the driver never sees, its identity sectors
    /// unchanged, is not seen: module docs.)
    Changed,
    /// The consent is older than [`CONSENT_TTL_NS`]: ask again.
    Expired,
    /// Another session holds the export disk ([`super::Sessions`]).
    Busy,
}

impl AdmitRefusal {
    /// The sentence 6K-6 shows.
    pub fn message(&self) -> &'static str {
        match self {
            AdmitRefusal::NotExportDisk => {
                "Only the export disk can be exported to. Attach the disk as the second disk \
                 and try again."
            }
            AdmitRefusal::SourceDisk => {
                "This is the disk the files are being recovered from. An export never writes \
                 to it: attach another disk."
            }
            AdmitRefusal::Volume(r) => r.message(),
            AdmitRefusal::CheckOnly(r) => OpenRefusal::NeedsCheck(*r).message(),
            AdmitRefusal::WrongIdentity => {
                "The confirmation was given for another disk. Look at the disk again and \
                 confirm it."
            }
            AdmitRefusal::Changed => {
                "The disk changed since it was shown (it was replaced or plugged in again). \
                 Look at it again and confirm it."
            }
            AdmitRefusal::Expired => {
                "The confirmation is too old. Look at the disk again and confirm it."
            }
            AdmitRefusal::Busy => "Another export is using the export disk.",
        }
    }
}

/// The operator's explicit approval of one disk for one kind of access (module docs). Neither
/// `Clone` nor `Copy`: [`Candidate::admit`] consumes it, so one confirmation admits at most
/// one session.
///
/// ```compile_fail
/// fn twice(k: sumi_kurafs_serve::export::Consent) {
///     let _ = (k, k);
/// }
/// ```
///
/// ```compile_fail
/// use sumi_kurafs_serve::export::Consent;
/// fn copy(k: &Consent) -> Consent {
///     k.clone()
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct Consent {
    digest: [u8; 32],
    access: Access,
    given_ns: u64,
}

impl Consent {
    /// The operator confirmed `access` to the disk `identity` describes, after being shown
    /// [`Identity::describe`], at `now_ns`.
    pub fn confirmed(identity: &Identity, access: Access, now_ns: u64) -> Self {
        Consent {
            digest: identity.digest,
            access,
            given_ns: now_ns,
        }
    }

    pub fn access(&self) -> Access {
        self.access
    }

    /// When it stops admitting anything.
    pub fn expires_ns(&self) -> u64 {
        self.given_ns.saturating_add(CONSENT_TTL_NS)
    }
}

/// A device [`inspect`] found usable, holding no device: nothing can be written through it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    identity: Identity,
    access: Access,
    check: Option<CheckReason>,
}

impl Candidate {
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The most it can be admitted for.
    pub fn access(&self) -> Access {
        self.access
    }

    /// Why it can be checked only (dirty, or disk errors recorded), with
    /// [`AdmitRefusal::CheckOnly`]'s message to show.
    pub fn check_only(&self) -> Option<CheckReason> {
        self.check
    }

    /// Admits the export disk for the consent's access (module docs, step 3), consuming the
    /// consent. `open` opens the device with write rights; it is called only once the consent
    /// passed, and a device error there is [`AdmitRefusal::Volume`]. Reads only. `owner`
    /// names whoever the session belongs to (6K-6: the connection that asked); `now_ns` is
    /// the time now.
    pub fn admit<Dv: Device>(
        self,
        consent: Consent,
        open: impl FnOnce() -> Result<Dv, DeviceError>,
        ctx: &Context<'_>,
        owner: u64,
        now_ns: u64,
    ) -> Result<Session<Dv>, AdmitRefusal> {
        self.authorize(&consent, now_ns)?;
        let mut dev = open().map_err(|e| AdmitRefusal::Volume(OpenRefusal::Device(e)))?;
        let again = inspect_device(&self.identity.node, &mut dev, ctx)?;
        if again != self {
            return Err(AdmitRefusal::Changed);
        }
        Ok(Session::new(
            self.identity,
            consent.access,
            dev,
            owner,
            consent.expires_ns(),
        ))
    }

    /// Whether `consent` admits this candidate now: its identity, age and access.
    pub(crate) fn authorize(&self, consent: &Consent, now_ns: u64) -> Result<(), AdmitRefusal> {
        if consent.digest != self.identity.digest {
            return Err(AdmitRefusal::WrongIdentity);
        }
        if now_ns >= consent.expires_ns() || now_ns < consent.given_ns {
            return Err(AdmitRefusal::Expired);
        }
        if consent.access == Access::Write
            && let Some(r) = self.check
        {
            return Err(AdmitRefusal::CheckOnly(r));
        }
        Ok(())
    }
}

/// Step 1 of admission (module docs): what the device on `node`, opened without write
/// rights, is, or why it cannot be the export disk. Reads only; never writes.
pub fn inspect<Dv: Device>(
    node: &str,
    mut dev: Dv,
    ctx: &Context<'_>,
) -> Result<Candidate, AdmitRefusal> {
    inspect_device(node, &mut dev, ctx)
}

fn inspect_device<Dv: Device>(
    node: &str,
    dev: &mut Dv,
    ctx: &Context<'_>,
) -> Result<Candidate, AdmitRefusal> {
    if node == ctx.source_node {
        return Err(AdmitRefusal::SourceDisk);
    }
    if node != EXPORT_NODE {
        return Err(AdmitRefusal::NotExportDisk);
    }
    // (access, why check-only, format, volume id, label, pool UUID, placement)
    let seen = match FatDestination::open(&mut *dev, Rule::UTC) {
        Ok(d) => {
            let i = d.info();
            (
                Access::Write,
                None,
                Format::Fat32,
                i.volume_id,
                i.label,
                [0; 16],
                [0; 16],
                d.placed(),
            )
        }
        Err(OpenRefusal::NeedsCheck(r)) => {
            let d = FatDestination::open_to_check(&mut *dev, Rule::UTC)
                .map_err(AdmitRefusal::Volume)?;
            let i = d.info();
            (
                Access::Check,
                Some(r),
                Format::Fat32,
                i.volume_id,
                i.label,
                [0; 16],
                [0; 16],
                d.placed(),
            )
        }
        Err(OpenRefusal::KuraPool) => {
            match holds_pool(dev, &ctx.source_pool) {
                Ok(true) => return Err(AdmitRefusal::SourceDisk),
                Ok(false) => {}
                Err(e) => return Err(AdmitRefusal::Volume(OpenRefusal::Device(e))),
            }
            // Any other Kura pool is refused unless it is shown to be an export disk
            // (installation media and system disks are not: `super::kura` module docs).
            let k = super::kura::inspect(&mut *dev).map_err(AdmitRefusal::Volume)?;
            let [a, b, c, d, ..] = k.uuid;
            let mut label = [b' '; 11];
            let name = super::kura::EXPORT_VOLUME.as_bytes();
            label
                .get_mut(..name.len())
                .ok_or(AdmitRefusal::Volume(OpenRefusal::KuraPool))?
                .copy_from_slice(name);
            let id = u32::from_be_bytes([a, b, c, d]);
            (
                Access::Write,
                None,
                Format::Kura,
                id,
                label,
                k.uuid,
                k.volume,
                k.placed,
            )
        }
        Err(e) => return Err(AdmitRefusal::Volume(e)),
    };
    let (access, check, format, volume_id, label, pool, volume, placed) = seen;
    let (offset, len, layout) = placed;
    let Digests {
        digest,
        stable,
        generation,
    } = identity_digests(dev, node, format, layout, offset, len, volume)
        .map_err(|e| AdmitRefusal::Volume(OpenRefusal::Device(e)))?;
    Ok(Candidate {
        identity: Identity {
            node: String::from(node),
            size: dev.size(),
            format,
            layout,
            offset,
            len,
            volume_id,
            label,
            pool,
            volume,
            stable,
            generation,
            digest,
        },
        access,
        check,
    })
}

impl Identity {
    /// Read the live identity again before a session opens or writes.
    /// The volume UUID comes from admission. Kura rechecks it when
    /// opening the exclusively held volume.
    pub(crate) fn current<Dv: Device>(&self, dev: &mut Dv) -> Result<[u8; 32], DeviceError> {
        identity_digests(
            dev,
            &self.node,
            self.format,
            self.layout,
            self.offset,
            self.len,
            self.volume,
        )
        .map(|now| now.digest)
    }
}

/// The live identity, resume key and generation from the same observation.
pub(crate) struct Digests {
    pub(crate) digest: [u8; 32],
    pub(crate) stable: [u8; 32],
    pub(crate) generation: Option<u64>,
}

/// Read at most three sectors once, so the two digests cannot reflect
/// different reads of an unstable device. The generation tag separates
/// a resume fingerprint (2) from both kinds of live identity (0 or 1).
pub(crate) fn identity_digests<Dv: Device>(
    dev: &mut Dv,
    node: &str,
    format: Format,
    layout: Layout,
    offset: u64,
    len: u64,
    volume: [u8; 16],
) -> Result<Digests, DeviceError> {
    let mut h = blake3::Hasher::new_derive_key(IDENTITY_CONTEXT);
    h.update(&(node.len() as u64).to_le_bytes());
    h.update(node.as_bytes());
    h.update(&dev.size().to_le_bytes());
    h.update(&[match format {
        Format::Fat32 => 0,
        Format::Kura => 1,
    }]);
    h.update(&[match layout {
        Layout::Whole => 0,
        Layout::Mbr => 1,
        Layout::Gpt => 2,
    }]);
    h.update(&offset.to_le_bytes());
    h.update(&len.to_le_bytes());
    if format == Format::Kura {
        h.update(&volume);
    }
    let mut stable = h.clone();
    stable.update(&[2]);
    // The medium generation (6K-1b), tagged so that none and a value never hash alike.
    let generation = dev.generation();
    match generation {
        Some(g) => {
            h.update(&[1]);
            h.update(&g.to_le_bytes());
        }
        None => {
            h.update(&[0]);
        }
    }
    let mut s = vec![0u8; sumi_fat::SECTOR];
    let mut sector = |off| -> Result<(), DeviceError> {
        dev.read(off, &mut s)?;
        h.update(&s);
        stable.update(&s);
        Ok(())
    };
    sector(0)?;
    if offset != 0 {
        sector(SECTOR)?;
        sector(offset)?;
    }
    Ok(Digests {
        digest: *h.finalize().as_bytes(),
        stable: *stable.finalize().as_bytes(),
        generation,
    })
}

/// Whether a Kura label (one that decodes, its seal checked) with `pool`'s UUID is at block
/// 0, at the last block, or at the first or last block of a GPT partition: the source pool's
/// own disk.
fn holds_pool<Dv: Device>(dev: &mut Dv, pool: &[u8; 16]) -> Result<bool, DeviceError> {
    let size = dev.size();
    let block = BLOCK as u64;
    let mut at = vec![0];
    if size >= block {
        at.push((size / block - 1) * block);
    }
    // A table that does not read names no partition to look at; the probe refused it anyway.
    if let Ok(parts) = sumi_kurafs::gpt::partitions(&mut AsDisk(&mut *dev)) {
        for &(_, start, len) in &parts {
            at.push(start);
            if let Some(last) = start.checked_add(len).and_then(|e| e.checked_sub(block)) {
                at.push(last);
            }
        }
    }
    let mut b = vec![0u8; BLOCK];
    for off in at {
        if off.checked_add(block).is_none_or(|end| end > size) {
            continue;
        }
        dev.read(off, &mut b)?;
        let label = <&[u8; BLOCK]>::try_from(b.as_slice())
            .ok()
            .and_then(|b| Label::decode(b).ok());
        if label.is_some_and(|l| l.pool_uuid == *pool) {
            return Ok(true);
        }
    }
    Ok(false)
}
