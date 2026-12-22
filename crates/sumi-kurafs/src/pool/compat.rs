//! The trial system compatibility check (stage 6L-3b; owner ruling
//! 2026-12-19: "Compatibility check: add one to `kura system try`, and to any
//! trial choice, before the Stage 6 merge"; its scope is the coordinator's
//! recommendation, to which the owner answered "Agree with your
//! recommendations": "Offer or boot only sealed systems for this
//! architecture whose pool format and feature bits this system can read,
//! as the recovery spec requires. Refuse others with a clear message.").
//! One predicate,
//! `Pool::compatibility`, crate-internal, used by every path that offers,
//! arms, keeps or boots a trial: [`Pool::systems`] (each system other than
//! the default is marked), [`Pool::trial_refusal`] and so
//! [`Pool::choose_trial`], [`Pool::arm_trial`] and [`Pool::promote_trial`],
//! and the start's [`Pool::system_to_serve`] for the trial it consumed. A
//! restart within that boot does not check it again
//! ([`Pool::system_to_serve_again`]: the boot latch carries the first
//! start's decision). The default system is not checked: it is the system
//! the pool was made or last kept with, and a trial is checked before it
//! can be kept.
//!
//! A system is compatible only when its manifest (`etc/system` in its
//! tree, [`crate::format::system`]) reads and decodes strictly, and:
//!
//! 1. its architecture is the one this engine was compiled for
//!    ([`SystemArch::this`]: on Sumi, the boot module's `kurafsd`, which
//!    both serves `kura system` and makes the start's choice);
//! 2. its format revision is this engine's `FORMAT_VERSION`, which is the
//!    pool's own (the open refuses any other label revision);
//! 3. it declares no incompat or ro_compat bit this engine does not read
//!    (it would need what this system cannot give it);
//! 4. it reads every incompat and ro_compat bit this pool carries (the
//!    incompat bits the open admitted, which are exactly the required ones,
//!    and the pool's current ro_compat bits).
//! 5. its system data version matches the one supported by this boot
//!    module, and the actual account and service stores pass the checks
//!    in `compat::data` before the choice can be published (7D, D31).
//!
//! Anything else is an [`Incompatibility`], never a guess: no manifest,
//! one that cannot be read, or one in any other form, unknown versions
//! included. No trial can authorize a data migration.
use super::{Disk, KNOWN_INCOMPAT, KNOWN_RO_COMPAT, Pool, REQUIRED_INCOMPAT};
use crate::format::FORMAT_VERSION;
use crate::format::system::{
    MANIFEST_DIR, MANIFEST_FILE, MANIFEST_MAX, MANIFEST_PATH, SYSTEM_DATA_VERSION, SystemArch,
    SystemManifest,
};
use crate::{Error, ObjKind, ROOT_OBJ, VolId};

mod data;
pub(super) use data::DataIdentity;

/// Why a sealed system is not compatible with this system and pool. Each
/// `Display` says what it means for the operator.
///
/// The check itself is crate-internal (KuraFS stage 6 clean-up wave A: it trusts
/// that its volume is one usable sealed system volume, which every caller
/// in the crate has found first); outside the crate a system is checked
/// through the paths that find it ([`Pool::systems`],
/// [`Pool::trial_refusal`]):
///
/// ```
/// fn listed(p: &mut sumi_kurafs::Pool<sumi_kurafs::sim::SimDisk>) {
///     let _ = p.systems().map(|list| list.into_iter().map(|e| e.compatibility));
/// }
/// ```
///
/// ```compile_fail
/// fn direct(p: &mut sumi_kurafs::Pool<sumi_kurafs::sim::SimDisk>, v: sumi_kurafs::VolId) {
///     let _ = p.compatibility(v);
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incompatibility {
    /// No `etc/system` in its tree: a system sealed before KuraFS 6L-3b, or
    /// made without a manifest.
    NoManifest,
    /// Its manifest could not be read (a damaged block, or a file shorter
    /// than its size).
    Unreadable,
    /// `etc/system` is not a manifest in the one form this system reads: not
    /// a regular file, longer than the bound, another version or any other
    /// byte string.
    Malformed,
    /// Built for another architecture.
    Arch(SystemArch),
    /// Built for another pool format revision.
    Format(u32),
    /// It declares feature bits this system does not read.
    UnknownFeatures { incompat: u64, ro_compat: u64 },
    /// This pool carries feature bits it does not read.
    MissingFeatures { incompat: u64, ro_compat: u64 },
    /// The trial requires a system data version this boot cannot validate.
    DataVersion(u32),
    /// The stored account or service schema could not be established.
    /// No account, service name or private contents reach the requester.
    Data,
}

impl core::fmt::Display for Incompatibility {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Incompatibility::DataVersion(version) => write!(
                f,
                "it requires system data version {version}, but this boot supports {SYSTEM_DATA_VERSION}"
            ),
            Incompatibility::Data => {
                f.write_str("the account or service data cannot be verified for this system")
            }
            Incompatibility::NoManifest => write!(
                f,
                "it carries no system manifest ({MANIFEST_PATH}), so what it was built for is \
                 unknown; a system sealed before KuraFS 6L-3b has none"
            ),
            Incompatibility::Unreadable => {
                write!(f, "its system manifest ({MANIFEST_PATH}) cannot be read")
            }
            Incompatibility::Malformed => write!(
                f,
                "its {MANIFEST_PATH} is not a system manifest this system understands"
            ),
            Incompatibility::Arch(arch) => write!(
                f,
                "it was built for {}, and this system runs on {}",
                arch.name(),
                SystemArch::this().map_or("another architecture", SystemArch::name)
            ),
            Incompatibility::Format(format) => write!(
                f,
                "it was built for pool format {format:08x}, and this pool and system use \
                 {FORMAT_VERSION:08x}"
            ),
            Incompatibility::UnknownFeatures {
                incompat,
                ro_compat,
            } => write!(
                f,
                "it uses pool features this system cannot read (incompat {incompat:#x}, \
                 ro_compat {ro_compat:#x})"
            ),
            Incompatibility::MissingFeatures {
                incompat,
                ro_compat,
            } => write!(
                f,
                "it cannot read pool features this pool carries (incompat {incompat:#x}, \
                 ro_compat {ro_compat:#x})"
            ),
        }
    }
}

/// How a listed system fared against `Pool::compatibility`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compatibility {
    /// Not checked: the default system, or a system that is not one usable
    /// sealed volume (it cannot be tried whatever it holds).
    NotChecked,
    /// It can be tried and kept.
    Compatible,
    /// It cannot be tried, kept or booted as a trial.
    Incompatible(Incompatibility),
}

/// The judgement on a decoded manifest, against this engine and a pool of
/// format revision `pool_format` carrying `pool_incompat` and `pool_ro`.
pub(crate) fn judge(
    m: &SystemManifest,
    pool_format: u32,
    pool_incompat: u64,
    pool_ro: u64,
) -> Result<(), Incompatibility> {
    if SystemArch::this() != Some(m.arch) {
        return Err(Incompatibility::Arch(m.arch));
    }
    if m.format != FORMAT_VERSION || m.format != pool_format {
        return Err(Incompatibility::Format(m.format));
    }
    let (incompat, ro_compat) = (m.incompat & !KNOWN_INCOMPAT, m.ro_compat & !KNOWN_RO_COMPAT);
    if incompat | ro_compat != 0 {
        return Err(Incompatibility::UnknownFeatures {
            incompat,
            ro_compat,
        });
    }
    let (incompat, ro_compat) = (pool_incompat & !m.incompat, pool_ro & !m.ro_compat);
    if incompat | ro_compat != 0 {
        return Err(Incompatibility::MissingFeatures {
            incompat,
            ro_compat,
        });
    }
    if m.data != SYSTEM_DATA_VERSION {
        return Err(Incompatibility::DataVersion(m.data));
    }
    Ok(())
}

impl<D: Disk> Pool<D> {
    /// The manifest in `vol`'s live tree (its committed tree whenever the
    /// pool has no unsaved changes, as for every try and at the start's
    /// choice). Reads; writes nothing.
    fn system_manifest(&mut self, vol: VolId) -> Result<SystemManifest, Incompatibility> {
        let absent = |e: Error| match e {
            Error::NotDir => Incompatibility::NoManifest,
            _ => Incompatibility::Unreadable,
        };
        let etc = self
            .lookup(vol, ROOT_OBJ, MANIFEST_DIR)
            .map_err(absent)?
            .ok_or(Incompatibility::NoManifest)?;
        let file = self
            .lookup(vol, etc, MANIFEST_FILE)
            .map_err(absent)?
            .ok_or(Incompatibility::NoManifest)?;
        let stat = self
            .stat(vol, file)
            .map_err(|_| Incompatibility::Unreadable)?;
        let len = usize::try_from(stat.size).unwrap_or(usize::MAX);
        if stat.kind != ObjKind::File || len > MANIFEST_MAX {
            return Err(Incompatibility::Malformed);
        }
        let mut buf = [0; MANIFEST_MAX];
        let bytes = buf.get_mut(..len).ok_or(Incompatibility::Malformed)?;
        let mut at = 0;
        while let Some(rest) = bytes.get_mut(at..).filter(|rest| !rest.is_empty()) {
            let n = self
                .read(vol, file, at as u64, rest)
                .map_err(|_| Incompatibility::Unreadable)?;
            if n == 0 {
                return Err(Incompatibility::Unreadable);
            }
            at += n;
        }
        SystemManifest::decode(bytes).ok_or(Incompatibility::Malformed)
    }

    /// The compatibility predicate ([module docs](self)) for the system in
    /// volume `vol`, which the caller found to be one usable sealed volume
    /// (`system_volume`): crate-internal, since it does not check that
    /// itself. Reads the manifest and stored data. Writes nothing.
    pub(crate) fn compatibility(&mut self, vol: VolId) -> Result<(), Incompatibility> {
        self.compatibility_in_view(vol, &mut None)
    }

    /// The caller can reuse a data verdict only while producing the
    /// system list for one immutable view. Every other operation gets
    /// a fresh check and every sealed volume needs its own manifest.
    pub(super) fn compatibility_in_view(
        &mut self,
        vol: VolId,
        data: &mut Option<Result<(), Incompatibility>>,
    ) -> Result<(), Incompatibility> {
        let manifest = self.system_manifest(vol)?;
        judge(
            &manifest,
            self.label.version,
            REQUIRED_INCOMPAT,
            self.ro_compat,
        )?;
        *data.get_or_insert_with(|| self.trial_data())
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
pub(crate) fn put_account_files<D: Disk>(p: &mut Pool<D>, vol: VolId) {
    // The production serializers produce all four texts, including retired
    // IDs. Use a valid dummy credential so these are never usable logins.
    let record =
        sumi_accounts::Accounts::first_admin("alice", "Alice", sumi_accounts::dummy_hash())
            .unwrap()
            .record();
    let owner = crate::Owner {
        uid: 0,
        gid: 0,
        mode: 0o600,
    };
    for (name, body) in sumi_accounts::files::RECORD_FILES.into_iter().zip([
        &record.passwd,
        &record.group,
        &record.hashes,
        &record.retired,
    ]) {
        let obj = p
            .create(vol, ROOT_OBJ, name.as_bytes(), ObjKind::File, owner, 1)
            .unwrap();
        p.write(vol, obj, 0, body.as_bytes(), 1).unwrap();
    }
}

/// A complete private record and its two home bindings. The caller
/// commits and marks the provisioning boundary.
#[cfg(all(test, feature = "stage6-fixtures"))]
pub(crate) fn put_accounts<D: Disk>(p: &mut Pool<D>) {
    let owner = crate::Owner {
        uid: 0,
        gid: 0,
        mode: 0o700,
    };
    let vol = p
        .create_volume(
            "service/accountd",
            [0x51; 16],
            crate::VolumeKind::Service,
            owner,
            1,
        )
        .unwrap();
    put_account_files(p, vol);
    p.create_volume("home/root", [0x52; 16], crate::VolumeKind::File, owner, 1)
        .unwrap();
    p.create_volume(
        "home/alice",
        [0x53; 16],
        crate::VolumeKind::File,
        crate::Owner {
            uid: 1000,
            gid: 1000,
            mode: 0o700,
        },
        1,
    )
    .unwrap();
}

/// Test fixtures: put `bytes` as the manifest of `vol` (made if missing,
/// replaced if there), uncommitted.
#[cfg(all(test, feature = "stage6-fixtures"))]
pub(crate) fn put_manifest<D: Disk>(p: &mut Pool<D>, vol: VolId, bytes: &[u8]) {
    let owner = crate::Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    let etc = match p.lookup(vol, ROOT_OBJ, MANIFEST_DIR).unwrap() {
        Some(etc) => etc,
        None => p
            .create(vol, ROOT_OBJ, MANIFEST_DIR, ObjKind::Dir, owner, 1)
            .unwrap(),
    };
    if p.lookup(vol, etc, MANIFEST_FILE).unwrap().is_some() {
        p.unlink(vol, etc, MANIFEST_FILE, 1).unwrap();
    }
    let file = p
        .create(vol, etc, MANIFEST_FILE, ObjKind::File, owner, 1)
        .unwrap();
    p.write(vol, file, 0, bytes, 1).unwrap();
}

/// The manifest of a system this engine can try, on the architecture the
/// tests run on.
#[cfg(all(test, feature = "stage6-fixtures"))]
pub(crate) fn this_manifest() -> SystemManifest {
    SystemManifest::for_arch(SystemArch::this().unwrap())
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
