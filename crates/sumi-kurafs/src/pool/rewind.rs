//! The whole-pool rewind preview (stage 6L-4; recovery spec "Three different
//! ways back", item 3, "Selections across rewind" and "Menu and
//! confirmation"). Read-only: nothing here writes, and nothing here rewinds.
//! Stage 7D binds the read-only preview to one [`super::RecoveryPlan`].
//! The plan rechecks the full token and installation under exclusion,
//! then publishes only the confirmed record and slot changes.
//!
//! - [`rewind_targets`] lists every retained root but the newest, newest
//!   first, each with every reason a rewind there is refused (empty when it
//!   is eligible). A refused root stays in the list with its reasons (6L-4
//!   unseen ruling 2: the implementer's reading of the spec's "Enumerate only
//!   eligible retained commits", with [`RewindTargets::eligible`] as that list).
//! - [`preview_rewind`] previews one root of that list, named by its
//!   [`RootId`] (commit number and the digest of its slot, since commit
//!   numbers recur after a rewind): what it discards, which volumes and
//!   accounts revert with a reliable count of changed files and directories
//!   or an explicit [`ChangeCount::Unknown`], what happens to the trial
//!   selector, and which maintenance records revert. Its [`RewindToken`]
//!   binds the pool, the installation record, the newest root, the
//!   target and the ordered retained roots. [`RewindToken::confirmation`]
//!   is the phrase the operator types (`REWIND 7C42-A891`). It names
//!   the installation and endpoints. The server compares the full
//!   history even if the phrase stays the same.
//! - [`confirm_rewind`] checks the typed phrase, then looks again and
//!   answers [`RewindError::Stale`] unless the pool, the record, the newest
//!   root and the target root are exactly those the token was made for.
//!
//! The newest open and the independent ring survey must agree on the
//! pool, device, installation record and full head identity. Check every
//! reopened slot against the survey before using its contents, including
//! for a refusal or a change count. Mixed evidence invalidates the entire
//! inspection. This does not replace the caller's media generation check.
//!
//! **Eligible** (every check is the one the writable open makes, or a
//! stricter one): a retained root (a slot that counts) that is not the
//! newest; at or above K-L1's provisioning boundary (owner ruling Q13);
//! holding the record's default system as a committed sealed volume (K-L2,
//! [`Pool::rewind_refusal`]); readable through a read-only `open_at`; no
//! `ro_compat` bit this build does not know (the writable open's
//! `Unsupported`); and not older than a purge. A purge retires every slot
//! but its own final one, so no retained root predates it; the preview also
//! refuses a root that lacks a purge trace the newest root holds, which can
//! only happen if older slots came back (a disk outside the `Disk`
//! contract). Not previewed: the writable open's ownership validation of
//! the selected and older roots and its publication-room check (both run
//! only on a writable open and may still refuse), and the disk's own state
//! at that time.
//!
//! **Counts.** A volume's change count is the number of objects (files and
//! directories) whose items differ between the two roots, from a comparison
//! of the two volume trees that skips every subtree both share. The older
//! root's nodes are read through the newest root's block store (a block a
//! retained root reaches is never released while that root is kept, so its
//! chunk is still mapped, K1); every read is checked against its pointer.
//! A read that fails, a node that is not what its parent says, or more than
//! [`CHANGE_NODES`] node reads in one preview make the count
//! [`ChangeCount::Unknown`], never a guess. The budget is spent on the
//! volumes whose loss the operator weighs first: every home, service and
//! other non-sealed volume, by volume id, before any sealed system volume
//! (clean-up wave A ruling: a system image's tree is large and changes only
//! with a host refresh or a staging, so counting it first could leave the
//! homes and the credentials `Unknown`). Each leaf item is kept as a
//! digest of its value while the trees are compared, not the value itself.
//!
//! **Settings.** A volume's settings are its room but for its snapshot
//! numbering ([`VolumeChange::settings`]): a snapshot taken or removed
//! since the target moves that numbering and is counted in
//! `snapshots_lost` and `snapshots_restored`, so on its own it lists no
//! volume, account or credentials as changing.
use super::compat::DataIdentity;
use super::system::SystemError;
use super::{Disk, KNOWN_RO_COMPAT, Pool, RootInfo, checked_header};
use crate::btree::read_checked;
use crate::format::history::Guid;
use crate::format::install::{InstallRecord, Place, TrialState};
use crate::format::{BlockPtr, Key, Node, Slot};
use crate::ring::read_ring;
use crate::volume::{Room, tree_id};
use crate::{Mode, OpenError, VolId, VolumeKind};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

/// The most tree nodes one preview reads to count changes; past it, the
/// counts not yet made are [`ChangeCount::Unknown`].
pub const CHANGE_NODES: usize = 4096;

/// What every rewind preview says before the operator confirms (recovery
/// spec: "Warn that credentials, service state and user changes can
/// revert. Offer external export first.").
pub const REWIND_WARNING: &str = "Rewinding returns the whole pool to the chosen commit. \
     Newer file and service changes will be lost. Recovery refuses a rewind if passwords, \
     account records or home ownership could revert. Copy what you need to an external disk first.";

/// The word the operator types before the target identifier.
pub const REWIND_ACTION: &str = "REWIND";

const ROOT_CONTEXT: &str = "org.sumi.kura.rewind.root.v1";
const TOKEN_CONTEXT: &str = "org.sumi.kura.rewind.target.v1";

/// A retained root's identity: its commit number and a digest of its slot
/// (its time, features, tree roots with their checksums and devices).
/// Commit numbers recur after a rewind; the digest tells two roots with one
/// number apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootId {
    pub commit: u64,
    pub digest: [u8; 32],
}

/// Why a rewind to a root is refused. [`rewind_targets`] and
/// [`preview_rewind`] name every reason that applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewindIneligible {
    /// The newest root: there is nothing to rewind.
    Current,
    /// The pool carries a `ro_compat` bit this build does not know, which a
    /// writable open refuses (`Unsupported`), so no rewind is possible.
    Unsupported,
    /// Older than provisioning completion (K-L1, owner ruling Q13).
    BeforeProvisioning { boundary: u64 },
    /// The installation is fresh and has no first administrator yet
    /// (6M-3): no root but the newest may be rewound to until provisioning
    /// completes.
    AwaitingFirstAdministrator,
    /// The root does not open read-only (its trees do not read or are
    /// damaged), so nothing about it can be shown or trusted.
    Unreadable(OpenError),
    /// The root lacks the record's default system as one committed,
    /// attached sealed volume (K-L2): `Missing` or `Unusable`.
    DefaultSystem(SystemError),
    /// The root is older than a purge the newest root records.
    PastPurge,
    /// The installed service or account data is unsupported, or the
    /// four settled files or ownership of homes cannot be proven equal.
    AccountState,
}

impl core::fmt::Display for RewindIneligible {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RewindIneligible::Current => f.write_str("this is the pool as it is now"),
            RewindIneligible::Unsupported => f.write_str(
                "the pool uses a KuraFS feature this build cannot write, so it cannot be rewound \
                 by this system",
            ),
            RewindIneligible::BeforeProvisioning { boundary } => write!(
                f,
                "this commit is older than the installation's setup (commit {boundary}), and a \
                 rewind never goes back past it"
            ),
            RewindIneligible::AwaitingFirstAdministrator => f.write_str(
                "this installation has no first administrator yet, and it cannot be rewound \
                 until its setup is complete",
            ),
            RewindIneligible::Unreadable(e) => {
                write!(
                    f,
                    "this commit cannot be read ({e}), so it cannot be rewound to"
                )
            }
            RewindIneligible::DefaultSystem(_) => f.write_str(
                "this commit does not hold the current default system; choose a default it holds \
                 first, or pick a newer commit",
            ),
            RewindIneligible::AccountState => f.write_str(
                "account records, home ownership or service data differ or cannot be verified",
            ),
            RewindIneligible::PastPurge => f.write_str(
                "this commit is older than a purge, and a rewind never brings purged data back",
            ),
        }
    }
}

/// One retained root as [`rewind_targets`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindTarget {
    pub root: RootId,
    pub time_ns: u64,
    /// Every reason a rewind here is refused; empty when it is eligible.
    pub refusals: Vec<RewindIneligible>,
}

impl RewindTarget {
    pub fn eligible(&self) -> bool {
        self.refusals.is_empty()
    }
}

/// The retained roots a rewind could select, as [`rewind_targets`] found
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindTargets {
    pub pool: Guid,
    /// The newest root: the pool as it is now.
    pub head: RootId,
    pub head_time_ns: u64,
    /// Every other retained root, newest first.
    pub targets: Vec<RewindTarget>,
}

impl RewindTargets {
    /// The targets a rewind may select (recovery spec: "Enumerate only
    /// eligible retained commits").
    pub fn eligible(&self) -> impl Iterator<Item = &RewindTarget> {
        self.targets.iter().filter(|t| t.eligible())
    }
}

/// A count the preview either knows exactly or says it does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeCount {
    Known(u64),
    Unknown,
}

/// What a rewind does to one volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeEffect {
    /// In both roots, and different: it goes back to the older contents.
    Reverts,
    /// Made after the target: the rewind removes it.
    Removed,
    /// Removed after the target: the rewind brings it back.
    Restored,
}

/// One volume a rewind changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeChange {
    pub id: VolId,
    pub uuid: Guid,
    pub name: String,
    pub kind: VolumeKind,
    pub effect: VolumeEffect,
    /// The volume's settings (copies, policy generation, limit, reserve,
    /// warning, flags, key slot, as `Room::same_settings` compares them, or
    /// its kind; not its snapshot numbering, module header "Settings")
    /// differ, whether or not its files do.
    pub settings: bool,
    /// Files and directories whose contents or metadata differ.
    pub objects: ChangeCount,
}

/// What a rewind does to the installation record's trial selector (K-L2,
/// "Rewind": the record is written before any slot is dropped).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialEffect {
    /// Nothing armed, or a consumed trial the target holds (kept, to be
    /// kept or discarded).
    Unchanged,
    /// An armed trial is disarmed: an old unconsumed selector never starts
    /// a trial after a rewind.
    Disarmed(Guid),
    /// A consumed trial whose system the target lacks is cleared.
    Cleared(Guid),
}

/// Maintenance records kept in the pool's trees that a rewind returns to the
/// target's state: progress and findings made since are lost with the
/// newer roots, and the target's own records apply again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Maintenance {
    /// The scrub's progress and marks.
    Scrub,
    /// Protection (copies) conversions.
    Conversion,
    /// Integrity findings and the known-fault mark (6I: a rewind drops
    /// findings made since).
    Findings,
    /// Resumable history work: snapshot range drains and clone staging.
    Work,
}

/// The binding a rewind's confirmation is made against: the pool, its
/// installation record (the whole record, generation included), the newest
/// root, target root and complete ordered history shown in the preview.
/// Made only by the preview routines. Checked by
/// [`confirm_rewind`] and by [`super::RecoveryPlan::execute`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindToken {
    pool: Guid,
    record: Option<InstallRecord>,
    head: RootId,
    target: RootId,
    digest: [u8; 32],
    // The operator sees the discarded history too. An intermediate
    // slot can disappear without changing either endpoint. Keep its
    // identity in the server token without changing the K-L3 phrase.
    retained: Vec<RootId>,
}

impl RewindToken {
    pub fn pool(&self) -> Guid {
        self.pool
    }

    pub fn record(&self) -> Option<InstallRecord> {
        self.record
    }

    /// The newest root the preview was made at.
    pub fn head(&self) -> RootId {
        self.head
    }

    /// The root the rewind would select.
    pub fn target(&self) -> RootId {
        self.target
    }

    /// The K-L3 digest of the pool, selector and both endpoints.
    /// Full token equality also compares the intervening history.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    /// The target identifier the operator types: the binding's first four
    /// digest bytes as `XXXX-XXXX` in uppercase hex. Any change to the pool,
    /// the record, the newest root or the target changes it (but for a
    /// 2^-32 chance; [`confirm_rewind`] compares the whole binding anyway).
    pub fn identifier(&self) -> String {
        let hex = |n: u8| {
            char::from_digit(u32::from(n), 16)
                .unwrap_or('0')
                .to_ascii_uppercase()
        };
        let mut s = String::new();
        for (i, b) in self.digest.iter().take(4).enumerate() {
            if i == 2 {
                s.push('-');
            }
            s.push(hex(b >> 4));
            s.push(hex(b & 15));
        }
        s
    }

    /// The exact phrase the operator types to confirm: `REWIND XXXX-XXXX`.
    pub fn confirmation(&self) -> String {
        let mut s = String::from(REWIND_ACTION);
        s.push(' ');
        s.push_str(&self.identifier());
        s
    }

    /// Whether `typed` is exactly [`RewindToken::confirmation`]. Nothing is
    /// trimmed or folded: the menu shows the phrase and the operator types it.
    pub fn confirms(&self, typed: &str) -> bool {
        typed == self.confirmation()
    }
}

/// What a rewind to one eligible root would do ([`preview_rewind`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindPreview {
    pub pool: Guid,
    pub head: RootId,
    pub head_time_ns: u64,
    pub target: RootId,
    pub target_time_ns: u64,
    /// The retained roots the rewind drops (every one newer than the
    /// target, the newest included), oldest first. A reliable count of
    /// retained states lost; commit numbers between them may have been
    /// skipped, so `head.commit - target.commit` is not one.
    pub discarded: Vec<RootInfo>,
    /// Every volume the rewind changes, by name.
    pub volumes: Vec<VolumeChange>,
    /// The accounts whose homes (`home/NAME`) change, by name.
    pub accounts: Vec<String>,
    /// The account service's volume (`service/accountd`, passwords and
    /// keys) changes.
    pub credentials: bool,
    /// Snapshots the newest root lists that the target does not (taken
    /// since: lost).
    pub snapshots_lost: u64,
    /// Snapshots the target lists that the newest root does not (removed
    /// since: back).
    pub snapshots_restored: u64,
    pub trial: TrialEffect,
    /// The maintenance records that differ between the two roots, sorted.
    pub maintenance: Vec<Maintenance>,
    pub token: RewindToken,
}

/// Why no preview or confirmation is given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindError {
    /// The pool does not open read-only at its newest root.
    Pool(OpenError),
    /// No retained root has this commit number.
    NotRetained(u64),
    /// The root shown, the newest root, the record or the pool changed
    /// since the preview: look again.
    Stale,
    /// The root is not eligible, for every reason given.
    Ineligible(Vec<RewindIneligible>),
    /// The typed phrase is not the token's confirmation.
    Unconfirmed,
}

impl core::fmt::Display for RewindError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RewindError::Pool(e) => write!(f, "the pool cannot be read: {e}"),
            RewindError::NotRetained(c) => {
                write!(f, "the pool no longer keeps commit {c}; look again")
            }
            RewindError::Stale => {
                f.write_str("the pool changed since this was shown; look again and confirm anew")
            }
            RewindError::Ineligible(why) => match why.first() {
                Some(first) => write!(f, "the pool cannot be rewound to this commit: {first}"),
                None => f.write_str("the pool cannot be rewound to this commit"),
            },
            RewindError::Unconfirmed => f.write_str(
                "the confirmation does not match; type the phrase shown exactly, or cancel",
            ),
        }
    }
}

/// One root's slot digest.
fn root_digest(slot: &Slot) -> Option<[u8; 32]> {
    let bytes = slot.encode().ok()?;
    Some(blake3::derive_key(ROOT_CONTEXT, &bytes))
}

fn damaged() -> OpenError {
    OpenError::Damaged(crate::Damage {
        addr: 0,
        what: crate::DamageKind::Decode,
        vol: None,
        obj: None,
    })
}

/// The ring as the newest root sees it, read after the newest root opened.
#[derive(PartialEq, Eq)]
pub(super) struct Ring {
    /// Require every reopen to have the same head evidence. In
    /// particular a complete password-backed survey cannot lose a slot.
    uncertain: bool,
    /// Every retained root, oldest first, with its identity.
    pub(super) kept: Vec<(RootId, u64)>,
    /// A `ro_compat` bit this build cannot write.
    unsupported: bool,
}

impl Ring {
    /// Validate the complete retained set from this reopen, including
    /// the digest of the *newest* slot while judging an older one.
    pub(super) fn matches(&self, found: &crate::ring::Found) -> bool {
        let held = found.ring.kept();
        !found.conflicting_roots
            && self.uncertain == found.ring.uncertain_at_open
            && self.unsupported == (found.ro_compat & !KNOWN_RO_COMPAT != 0)
            && held.len() == self.kept.len()
            && held.iter().zip(&self.kept).all(|(item, (root, time))| {
                item.commit == root.commit
                    && item.time_ns == *time
                    && found.slots.get(&item.commit).and_then(root_digest) == Some(root.digest)
            })
    }
}

fn read_kept(disk: &mut impl Disk, head: &Head) -> Result<Ring, OpenError> {
    let label = checked_header(disk)?;
    let found = read_ring(disk, label.pool_blocks).map_err(OpenError::Disk)?;
    // The survey performs its own reads after the first pool closed.
    // A changed installation record can leave every slot untouched.
    let origin = head.origin;
    if label.pool_uuid != origin.place.pool
        || label.pool_blocks != origin.place.blocks
        || found.ring.uncertain_at_open != origin.uncertain
        || found.conflicting_roots
        || !super::supports_incompat(found.incompat, found.common_incompat)
        || (super::STAGE6
            && (found.common_device.map(|d| d.uuid) != Some(origin.device)
                || Some(super::install::read_install(disk, &label)?.record) != origin.record))
    {
        return Err(damaged());
    }
    let ring = Ring::from_found(&found)?;
    if ring.kept.last().map(|(root, _)| *root) != Some(head.root) {
        return Err(damaged());
    }
    Ok(ring)
}

impl Ring {
    pub(super) fn from_found(found: &crate::ring::Found) -> Result<Self, OpenError> {
        let mut kept = Vec::new();
        for held in found.ring.kept() {
            let slot = found.slots.get(&held.commit).ok_or_else(damaged)?;
            let digest = root_digest(slot).ok_or_else(damaged)?;
            kept.push((
                RootId {
                    commit: held.commit,
                    digest,
                },
                held.time_ns,
            ));
        }
        Ok(Ring {
            uncertain: found.ring.uncertain_at_open,
            kept,
            unsupported: found.ro_compat & !KNOWN_RO_COMPAT != 0,
        })
    }
}

/// A volume as one root holds it.
#[derive(Clone)]
struct VolView {
    name: String,
    kind: VolumeKind,
    root: Option<BlockPtr>,
    room: Room,
}

/// The maintenance records one root holds.
struct Kept {
    scrub: Option<crate::scrub::ScrubRecord>,
    conversions: BTreeMap<u64, crate::protection::Conversion>,
    integrity: BTreeMap<(u64, u64), crate::integrity::IntegrityRecord>,
    fault: Option<u64>,
    loss: Option<crate::integrity::Loss>,
    ranges: BTreeSet<(u64, u64)>,
    staging: bool,
}

/// What the preview needs of one root, taken from a read-only open of it.
struct Side {
    /// By volume id and uuid: one volume in both roots has both.
    vols: BTreeMap<(u64, Guid), VolView>,
    traces: BTreeMap<(u64, u64), (Guid, u32, Guid)>,
    snapshots: BTreeSet<((u64, u64), Guid)>,
    kept: Kept,
}

impl<D: Disk> Pool<D> {
    /// Like [`rewind_targets`], but require the surveyed head to match this
    /// read-only mount. In particular, the installation record used to
    /// judge eligibility lives outside the commit ring. A separate read
    /// before or after the survey cannot prove which record it used.
    /// For an installed system with a default, also check service data
    /// and compare the current account and home identity at every target.
    /// A structural inspection of a pool without a default is still
    /// possible. Such a pool cannot prepare a recovery action.
    pub fn rewind_targets_for_mount(
        &self,
        disk: &mut impl Disk,
    ) -> Result<RewindTargets, OpenError> {
        list_if(disk, Scope::Recovery, |head| {
            self.recovery_head().is_some() && head.origin.matches(self, head.root)
        })
    }

    /// Preview only if this entire survey used the same complete ring
    /// evidence as the installation that authorized the operation.
    /// Require the same account and home checks as the mounted list.
    pub fn preview_rewind_for_mount(
        &self,
        disk: &mut impl Disk,
        target: &RootId,
    ) -> Result<RewindPreview, RewindError> {
        let s = survey(disk, target, Scope::Recovery)?;
        if self.recovery_head().is_none() || !s.origin.matches(self, s.head) {
            return Err(RewindError::Stale);
        }
        finish_preview(disk, s)
    }

    /// The device UUID and selected root of a read-only, single-device
    /// mount. A failed pool or a slot without a canonical encoding cannot
    /// establish this identity. The digest covers exactly the same bytes
    /// as [`rewind_targets`], including when a commit number recurs.
    ///
    /// This describes the held view, even on an earlier [`Pool::open_at`].
    /// It performs no I/O. Compare it with fresh media evidence before
    /// returning the result of a protected read.
    pub fn committed_root(&self) -> Option<(Guid, RootId)> {
        let [device] = self.devices.as_slice() else {
            return None;
        };
        let (held, bytes) = self.last_slot.as_ref()?;
        if self.mode() != Mode::ReadOnly || self.is_failed() || held.commit != self.last_commit() {
            return None;
        }
        let root = RootId {
            commit: held.commit,
            digest: blake3::derive_key(ROOT_CONTEXT, bytes.as_slice()),
        };
        Some((device.uuid, root))
    }

    /// Require the current head for password verification (K-R6).
    /// Two opens can agree on the wrong account database when a slot
    /// cannot be read. An explicitly selected older root also cannot
    /// authorize a recovery operation. This leaves public read-only
    /// admission and ordinary rewind eligibility unchanged.
    pub fn recovery_head(&self) -> Option<(Guid, RootId)> {
        if self.ring.uncertain_at_open || self.ring.newest()?.commit != self.last_commit() {
            return None;
        }
        self.committed_root()
    }

    fn rewind_side(&self) -> Side {
        let vols = self
            .vols
            .live
            .iter()
            .map(|(&id, v)| {
                (
                    (id, v.uuid),
                    VolView {
                        name: v.name.clone(),
                        kind: v.kind,
                        root: v.disk_root,
                        room: v.room.clone(),
                    },
                )
            })
            .collect();
        let catalogue = &self.history.catalogue;
        let r = &self.history.records;
        Side {
            vols,
            traces: catalogue.trace_marks(),
            snapshots: catalogue
                .rows
                .iter()
                .map(|(&row, s)| (row, s.guid))
                .collect(),
            kept: Kept {
                scrub: r.scrub,
                conversions: r.conversions.clone(),
                integrity: r.integrity.clone(),
                fault: r.integrity_fault,
                loss: r.integrity_loss.clone(),
                ranges: r.ranges.keys().copied().collect(),
                staging: r.stage.is_some(),
            },
        }
    }
}

/// A purge after `target`: a trace the newest root holds that the target
/// lacks or holds otherwise.
fn past_purge(head: &Side, target: &Side) -> bool {
    head.traces
        .iter()
        .any(|(row, mark)| target.traces.get(row) != Some(mark))
}

/// The installation and device are outside the history that changes
/// between retained roots. All opens in one inspection must agree.
#[derive(Clone, Copy)]
struct Origin {
    uncertain: bool,
    device: Guid,
    place: Place,
    record: Option<InstallRecord>,
}

impl Origin {
    /// Compare the actual selected slot, even on an earlier open. A
    /// new image can have the same commit, device and installation IDs.
    fn matches(self, pool: &Pool<impl Disk>, expected: RootId) -> bool {
        pool.uuid() == self.place.pool
            && pool.label.pool_blocks == self.place.blocks
            && pool.ring.uncertain_at_open == self.uncertain
            && pool.install_record() == self.record
            && pool.committed_root() == Some((self.device, expected))
    }
}

/// What the preview knows once both roots were opened.
struct Survey {
    origin: Origin,
    head: RootId,
    head_time_ns: u64,
    target: RootId,
    target_time_ns: u64,
    ring: Ring,
    refusals: Vec<RewindIneligible>,
    head_side: Side,
    /// The target's side and the trial selector a rewind there leaves:
    /// `None` when the target did not open.
    target_side: Option<(Side, TrialState)>,
}

/// The newest root's facts, read from a read-only open of it.
struct Head {
    origin: Origin,
    root: RootId,
    side: Side,
    // Offline inspection also covers pools without an installation. For
    // an installed Sumi system a failed read blocks every target. Compare
    // bytes in this scope only. The preview and token hold no account data.
    accounts: Option<Result<DataIdentity, super::Incompatibility>>,
}

#[derive(Clone, Copy)]
enum Scope {
    Offline,
    Recovery,
}

fn open_head<D: Disk>(disk: &mut D, scope: Scope) -> Result<(Head, Ring), OpenError> {
    let mut p = Pool::open(&mut *disk, Mode::ReadOnly)?;
    let (device, root) = p.committed_root().ok_or_else(damaged)?;
    let head = Head {
        origin: Origin {
            uncertain: p.ring.uncertain_at_open,
            device,
            place: Place {
                pool: p.uuid(),
                blocks: p.label.pool_blocks,
            },
            record: p.install_record(),
        },
        root,
        side: p.rewind_side(),
        accounts: (matches!(scope, Scope::Recovery)
            && p.install_record()
                .is_some_and(|r| r.provisioned.is_some() && r.default_system.is_some()))
        .then(|| p.data_identity()),
    };
    drop(p);
    let ring = read_kept(disk, &head)?;
    Ok((head, ring))
}

type Judgement = (Vec<RewindIneligible>, Option<(Side, TrialState)>);

/// Every reason a rewind to the retained root `target` is refused, and the
/// target's side when it opened. Opens `target` read-only.
fn judge<D: Disk>(
    disk: &mut D,
    head: &Head,
    ring: &Ring,
    target: RootId,
) -> Result<Judgement, OpenError> {
    let mut out = Vec::new();
    if target == head.root {
        out.push(RewindIneligible::Current);
    }
    if ring.unsupported {
        out.push(RewindIneligible::Unsupported);
    }
    let opened = Pool::open_inner(
        &mut *disk,
        Some(target.commit),
        super::Admission::Survey(ring),
    )
    .map(|(pool, _)| pool);
    let boundary = head.origin.record.and_then(|r| r.provisioned);
    match opened {
        Err(e @ (OpenError::Damaged(_) | OpenError::Disk(crate::DiskError::Io))) => {
            // A damaged retained tree is still listed as unreadable. A
            // missing or changed survey cannot support even that claim.
            if read_kept(disk, head)? != *ring {
                return Err(damaged());
            }
            // The boundary is the record's, the same whatever the root.
            if let Some(boundary) = boundary.filter(|&b| target.commit < b) {
                out.push(RewindIneligible::BeforeProvisioning { boundary });
            }
            // So is the fresh state (6M-3): any root but the newest.
            if head.origin.record.is_some_and(|r| r.fresh) && target != head.root {
                out.push(RewindIneligible::AwaitingFirstAdministrator);
            }
            out.push(RewindIneligible::Unreadable(e));
            Ok((out, None))
        }
        // A disappearing slot, lost device or changed format invalidates
        // the survey even if the old contents return on the next read.
        Err(e) => Err(e),
        Ok(mut p) => {
            if !head.origin.matches(&p, target) {
                return Err(damaged());
            }
            // The writable open's own checks, as the read-only open of
            // that root previews them (6L-2's `rewind_refusal`).
            if let Some(why) = p.rewind_refusal() {
                if why.before_provisioning {
                    out.push(RewindIneligible::BeforeProvisioning {
                        boundary: boundary.unwrap_or(0),
                    });
                }
                if why.awaiting_first_administrator {
                    out.push(RewindIneligible::AwaitingFirstAdministrator);
                }
                if let Some(e) = why.default_system {
                    out.push(RewindIneligible::DefaultSystem(e));
                }
            }
            if let Some(current) = &head.accounts
                && !matches!((current, p.data_identity()), (Ok(a), Ok(b)) if a == &b)
            {
                out.push(RewindIneligible::AccountState);
            }
            let side = p.rewind_side();
            let trial = p
                .install_record()
                .map_or(TrialState::None, |r| p.trial_after_rewind(r.trial));
            drop(p);
            if past_purge(&head.side, &side) {
                out.push(RewindIneligible::PastPurge);
            }
            Ok((out, Some((side, trial))))
        }
    }
}

/// Lists every retained root but the newest, newest first, each with every
/// reason a rewind there is refused (recovery spec "Whole-pool rewind":
/// "Enumerate only eligible retained commits"; [`RewindTargets::eligible`]
/// keeps those, and the menu shows the rest disabled with their reasons).
/// Opens the newest root and then each retained root read-only, one at a
/// time; writes nothing. A pool that does not open read-only at its newest
/// root (no pool, a guard that is not clear, damage) has no targets: the
/// open's own error. Discard the whole list on conflicting observations.
pub fn rewind_targets<D: Disk>(disk: &mut D) -> Result<RewindTargets, OpenError> {
    list_if(disk, Scope::Offline, |_| true)
}

fn list_if(
    disk: &mut impl Disk,
    scope: Scope,
    accepts: impl FnOnce(&Head) -> bool,
) -> Result<RewindTargets, OpenError> {
    let (head, ring) = open_head(disk, scope)?;
    if !accepts(&head) {
        return Err(damaged());
    }
    let (head_id, head_time_ns) = *ring.kept.last().ok_or_else(damaged)?;
    let mut targets = Vec::new();
    for &(root, time_ns) in ring.kept.iter().rev() {
        if root == head.root {
            continue;
        }
        let (refusals, _) = judge(disk, &head, &ring, root)?;
        targets.push(RewindTarget {
            root,
            time_ns,
            refusals,
        });
    }
    // Older slots can be identical across images with different heads.
    // The last target alone cannot vouch for the current ring.
    if read_kept(disk, &head)? != ring {
        return Err(damaged());
    }
    Ok(RewindTargets {
        pool: head.origin.place.pool,
        head: head_id,
        head_time_ns,
        targets,
    })
}

fn survey<D: Disk>(disk: &mut D, target: &RootId, scope: Scope) -> Result<Survey, RewindError> {
    let (head, ring) = open_head(disk, scope).map_err(RewindError::Pool)?;
    let (head_id, head_time_ns) = *ring.kept.last().ok_or(RewindError::Pool(damaged()))?;
    let &(found, target_time_ns) = ring
        .kept
        .iter()
        .find(|(id, _)| id.commit == target.commit)
        .ok_or(RewindError::NotRetained(target.commit))?;
    if found != *target {
        // The number recurred after a rewind, or the root changed.
        return Err(RewindError::Stale);
    }
    let (refusals, target_side) = judge(disk, &head, &ring, found).map_err(RewindError::Pool)?;
    Ok(Survey {
        origin: head.origin,
        head: head_id,
        head_time_ns,
        target: found,
        target_time_ns,
        ring,
        refusals,
        head_side: head.side,
        target_side,
    })
}

fn token(s: &Survey) -> Result<RewindToken, RewindError> {
    let mut h = blake3::Hasher::new_derive_key(TOKEN_CONTEXT);
    h.update(&s.origin.place.pool);
    match s.origin.record {
        Some(record) => {
            let [first, _] = s
                .origin
                .place
                .copies()
                .map_err(|_| RewindError::Pool(damaged()))?;
            let page = record
                .encode(s.origin.place, first)
                .map_err(|_| RewindError::Pool(damaged()))?;
            h.update(&[1]);
            h.update(&page);
        }
        None => {
            h.update(&[0]);
        }
    }
    for id in [s.head, s.target] {
        h.update(&id.commit.to_le_bytes());
        h.update(&id.digest);
    }
    Ok(RewindToken {
        pool: s.origin.place.pool,
        record: s.origin.record,
        head: s.head,
        target: s.target,
        digest: *h.finalize().as_bytes(),
        retained: s.ring.kept.iter().map(|(root, _)| *root).collect(),
    })
}

/// A key for a tree pointer: two pointers with one key name the same bytes.
type PtrKey = (u8, u64, u64, [u8; 32]);

fn ptr_key(p: &BlockPtr) -> PtrKey {
    (p.level, p.addr, p.birth, p.checksum)
}

/// The objects whose items differ between two versions of tree `tree`
/// (`None`: no tree), skipping every subtree both share. `None` when a
/// node does not read, is not what its parent says, or `budget` (node
/// reads) runs out. Each leaf item is kept as its key and a BLAKE3 digest
/// of its value, so a comparison at the full budget holds digests, not up
/// to [`CHANGE_NODES`] whole leaves.
fn changed_objects<D: Disk>(
    pool: &mut Pool<D>,
    tree: u64,
    a: Option<BlockPtr>,
    b: Option<BlockPtr>,
    budget: &mut usize,
) -> Option<u64> {
    let mut sides: [BTreeMap<PtrKey, BlockPtr>; 2] = [BTreeMap::new(), BTreeMap::new()];
    for (side, root) in sides.iter_mut().zip([a, b]) {
        if let Some(p) = root {
            side.insert(ptr_key(&p), p);
        }
    }
    let mut items: [BTreeMap<Key, [u8; 32]>; 2] = [BTreeMap::new(), BTreeMap::new()];
    loop {
        // A subtree both trees reach is the same: drop it from both.
        let [left, right] = &mut sides;
        let shared: Vec<PtrKey> = left
            .keys()
            .filter(|k| right.contains_key(*k))
            .copied()
            .collect();
        for k in &shared {
            left.remove(k);
            right.remove(k);
        }
        // Expand the highest level first, so a subtree shared at a lower
        // level is met on both sides before either is read.
        let Some(top) = sides.iter().flat_map(|s| s.keys()).map(|k| k.0).max() else {
            break;
        };
        for (side, out) in sides.iter_mut().zip(items.iter_mut()) {
            let at_top: Vec<PtrKey> = side.keys().filter(|k| k.0 == top).copied().collect();
            for k in at_top {
                let ptr = side.remove(&k)?;
                *budget = budget.checked_sub(1)?;
                match read_checked(&mut pool.store, tree, &ptr).ok()? {
                    Node::Leaf { items, .. } if top == 0 => out.extend(
                        items
                            .into_iter()
                            .map(|(k, v)| (k, *blake3::hash(&v).as_bytes())),
                    ),
                    Node::Interior { level, items, .. } if level == top && top > 0 => {
                        for (_, child) in items {
                            if usize::from(child.level) + 1 != usize::from(top) {
                                return None;
                            }
                            side.insert(ptr_key(&child), child);
                        }
                    }
                    _ => return None,
                }
            }
        }
    }
    let [a_items, b_items] = &items;
    let mut objs = BTreeSet::new();
    for (k, v) in a_items {
        if b_items.get(k) != Some(v) {
            objs.insert(k.obj);
        }
    }
    for k in b_items.keys() {
        if !a_items.contains_key(k) {
            objs.insert(k.obj);
        }
    }
    u64::try_from(objs.len()).ok()
}

fn maintenance(head: &Kept, target: &Kept) -> Vec<Maintenance> {
    let mut out = Vec::new();
    if head.scrub != target.scrub {
        out.push(Maintenance::Scrub);
    }
    if head.conversions != target.conversions {
        out.push(Maintenance::Conversion);
    }
    if head.integrity != target.integrity || head.fault != target.fault || head.loss != target.loss
    {
        out.push(Maintenance::Findings);
    }
    if head.ranges != target.ranges || head.staging != target.staging {
        out.push(Maintenance::Work);
    }
    out
}

fn details<D: Disk>(disk: &mut D, s: Survey) -> Result<RewindPreview, RewindError> {
    details_within(disk, s, CHANGE_NODES)
}

/// [`details`] with `budget` node reads for the change counts.
fn details_within<D: Disk>(
    disk: &mut D,
    s: Survey,
    budget: usize,
) -> Result<RewindPreview, RewindError> {
    let token = token(&s)?;
    let Some((target, trial_after)) = s.target_side else {
        return Err(RewindError::Pool(damaged()));
    };
    let head = s.head_side;
    let trial = match (s.origin.record.map(|r| r.trial), trial_after) {
        (Some(TrialState::Armed(t)), TrialState::None) => TrialEffect::Disarmed(t),
        (Some(TrialState::Consumed(t)), TrialState::None) => TrialEffect::Cleared(t),
        _ => TrialEffect::Unchanged,
    };
    // Every volume either root holds, and how the rewind changes it.
    let mut changes: Vec<(u64, Guid, VolView, VolumeEffect, bool, Option<BlockPtr>)> = Vec::new();
    for (key, now) in &head.vols {
        match target.vols.get(key) {
            None => changes.push((
                key.0,
                key.1,
                now.clone(),
                VolumeEffect::Removed,
                false,
                None,
            )),
            Some(then)
                if then.root != now.root
                    || !then.room.same_settings(&now.room)
                    || then.kind != now.kind =>
            {
                changes.push((
                    key.0,
                    key.1,
                    then.clone(),
                    VolumeEffect::Reverts,
                    !then.room.same_settings(&now.room) || then.kind != now.kind,
                    now.root,
                ));
            }
            Some(_) => {}
        }
    }
    for (key, then) in &target.vols {
        if !head.vols.contains_key(key) {
            changes.push((
                key.0,
                key.1,
                then.clone(),
                VolumeEffect::Restored,
                false,
                None,
            ));
        }
    }
    // Count through the newest root's store (module header, "Counts"), every
    // volume that is not a sealed system first.
    changes.sort_by_key(|c| (c.2.kind == VolumeKind::Sealed, c.0));
    let (mut pool, _) = Pool::open_inner(&mut *disk, None, super::Admission::Survey(&s.ring))
        .map_err(RewindError::Pool)?;
    if !s.origin.matches(&pool, s.head) {
        return Err(RewindError::Stale);
    }
    let mut budget = budget;
    let mut volumes = Vec::new();
    for (id, uuid, view, effect, settings, now_root) in changes {
        let (from, to) = match effect {
            VolumeEffect::Reverts => (now_root, view.root),
            VolumeEffect::Removed => (view.root, None),
            VolumeEffect::Restored => (None, view.root),
        };
        let objects = tree_id(id)
            .ok()
            .and_then(|tree| changed_objects(&mut pool, tree, from, to, &mut budget))
            .map_or(ChangeCount::Unknown, ChangeCount::Known);
        volumes.push(VolumeChange {
            id: VolId(id),
            uuid,
            name: view.name,
            kind: view.kind,
            effect,
            settings,
            objects,
        });
    }
    drop(pool);
    volumes.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.0.cmp(&b.id.0)));
    let mut accounts: Vec<String> = volumes
        .iter()
        .filter(|v| v.kind == VolumeKind::File)
        .filter_map(|v| v.name.strip_prefix("home/"))
        .map(String::from)
        .collect();
    accounts.sort();
    accounts.dedup();
    let credentials = volumes
        .iter()
        .any(|v| v.kind == VolumeKind::Service && v.name == "service/accountd");
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    Ok(RewindPreview {
        pool: s.origin.place.pool,
        head: s.head,
        head_time_ns: s.head_time_ns,
        target: s.target,
        target_time_ns: s.target_time_ns,
        discarded: s
            .ring
            .kept
            .iter()
            .filter(|(id, _)| id.commit > s.target.commit)
            .map(|&(id, time_ns)| RootInfo {
                commit: id.commit,
                time_ns,
            })
            .collect(),
        volumes,
        accounts,
        credentials,
        snapshots_lost: count(head.snapshots.difference(&target.snapshots).count()),
        snapshots_restored: count(target.snapshots.difference(&head.snapshots).count()),
        trial,
        maintenance: maintenance(&head.kept, &target.kept),
        token,
    })
}

/// Previews a rewind to `target`, a root [`rewind_targets`] listed: what it
/// discards and changes (module header), and the [`RewindToken`] whose
/// [`RewindToken::confirmation`] the operator types to confirm it. Opens
/// the newest root, the target and the newest root again, read-only;
/// writes nothing. `NotRetained` when no retained root has its commit,
/// `Stale` when the one that has it is another root (its number recurred
/// after a rewind), `Ineligible` with every reason when it is refused (the
/// newest root itself is `Current`).
pub fn preview_rewind<D: Disk>(
    disk: &mut D,
    target: &RootId,
) -> Result<RewindPreview, RewindError> {
    let s = survey(disk, target, Scope::Offline)?;
    finish_preview(disk, s)
}

fn finish_preview<D: Disk>(disk: &mut D, s: Survey) -> Result<RewindPreview, RewindError> {
    if !s.refusals.is_empty() {
        return Err(RewindError::Ineligible(s.refusals));
    }
    details(disk, s)
}

/// Accepts the operator's typed confirmation of a preview: `typed` must be
/// exactly the token's [`RewindToken::confirmation`] (else `Unconfirmed`,
/// before any read), and a fresh look must find the same pool, the same
/// installation record (generation included), the same newest root and the
/// same target root (else `Stale`: another pool plugged in, a commit, a
/// record change, any retained root that went), and the target still eligible. Answers
/// the fresh preview, whose token equals `token`. The token names no
/// device: the same pool unplugged and plugged back unchanged, or a
/// byte-identical copy of it on another disk, is not stale here, so the
/// rescue menu's own confirmation target (`sumi-rescue`'s `Confirm`, 6J-7)
/// must bind the device. This offline comparison performs no writes.
/// [`super::RecoveryPlan::execute`] additionally checks settled account
/// and service data and the entire ring under exclusion.
pub fn confirm_rewind<D: Disk>(
    disk: &mut D,
    token: &RewindToken,
    typed: &str,
) -> Result<RewindPreview, RewindError> {
    if !token.confirms(typed) {
        return Err(RewindError::Unconfirmed);
    }
    let s = recheck(disk, token, Scope::Offline)?;
    details(disk, s)
}

/// Share the complete token and eligibility check with the exclusive
/// action. It needs no second expensive estimate of changed file counts.
pub(super) fn recheck_recovery(
    disk: &mut impl Disk,
    token: &RewindToken,
    expected: &Ring,
) -> Result<(), RewindError> {
    let s = recheck(disk, token, Scope::Recovery)?;
    if &s.ring != expected {
        return Err(RewindError::Stale);
    }
    Ok(())
}

fn recheck(disk: &mut impl Disk, token: &RewindToken, scope: Scope) -> Result<Survey, RewindError> {
    let s = match survey(disk, &token.target, scope) {
        Ok(s) => s,
        Err(RewindError::NotRetained(_)) => return Err(RewindError::Stale),
        Err(e) => return Err(e),
    };
    // The whole binding, before eligibility: a changed pool is stale even
    // when the change also made the target ineligible.
    if self::token(&s)? != *token {
        return Err(RewindError::Stale);
    }
    if !s.refusals.is_empty() {
        return Err(RewindError::Ineligible(s.refusals));
    }
    Ok(s)
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
