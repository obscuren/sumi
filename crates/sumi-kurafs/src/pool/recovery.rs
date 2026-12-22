//! A single rescue publication (K-L1–K-L3, D03, D26, D31).
//!
//! A plan describes the source at inspection. It carries no authority,
//! disk handle or account data. The storage service authenticates and
//! checks the console and media generation, drains *all* readers and
//! acquires an exclusive driver connection before consuming the plan.
//!
//! Use the writable admission checks but stop with the store still
//! read-only. Ordinary open-time repair, pending releases and service
//! wipes are outside the operator's consent. [`RecoveryPlan`] can write
//! the two installation pages and, on rewind, retire slots under R14.
//! Only [`ReinstallPlan`] can add one new sealed system in a separate
//! tree transaction. Never retry a write automatically. Drop this view
//! even on success. A separate reader checks the actual
//! publication against the predicted installation and retained history.

use super::{
    Admission, Disk, KNOWN_RO_COMPAT, Mode, Pool, RewindToken, RootId, TrialChoice, TrialRefusal,
    checked_header, install::read_install, read_ledger, rewind, supports_incompat,
};
use crate::format::{DeviceEntry, Label, ledger::Ledger};
use crate::ring::read_ring;
use crate::{DiskError, InstallRecord, TrialState};
use alloc::boxed::Box;

/// Whether the caller can still establish that no change occurred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryError {
    /// No write attempted. Discard permission and ask for fresh inspection.
    Refused,
    /// The trial choice was refused before any write.
    Trial(TrialRefusal),
    /// A write may have reached disk, or independent verification failed.
    /// Stop, close the session and inspect afresh. Never retry this plan.
    Uncertain,
}

use RecoveryError::{Refused, Uncertain};

mod blank;
pub use blank::{BlankError, BlankPlan, BlankReceipt, BlankStep};
mod reinstall;
pub use reinstall::{ReinstallError, ReinstallPlan, ReinstallReceipt, ReinstallStep};

/// Includes evidence *outside* the target's slot checksum. In particular
/// a quarantine or a newer selector can change without a tree commit.
#[derive(PartialEq, Eq)]
struct State {
    label: Label,
    device: DeviceEntry,
    ledger: Ledger,
    record: InstallRecord,
    ring: rewind::Ring,
}

impl State {
    /// An eligible installation has a single device, clear guards and a
    /// complete history. Refuse even a stale but repairable selector copy.
    fn read(disk: &mut impl Disk) -> Result<Self, RecoveryError> {
        disk.revalidate().map_err(|_| Refused)?;
        let label = checked_header(disk).map_err(|_| Refused)?;
        let found = read_ring(disk, label.pool_blocks).map_err(|_| Refused)?;
        if found.ring.uncertain_at_open
            || found.conflicting_roots
            || !supports_incompat(found.incompat, found.common_incompat)
            || found.ro_compat & !KNOWN_RO_COMPAT != 0
        {
            return Err(Refused);
        }
        let device = found.common_device.ok_or(Refused)?;
        let ledger = read_ledger(disk, &label, device, Mode::ReadWrite).map_err(|_| Refused)?;
        let selected = read_install(disk, &label).map_err(|_| Refused)?;
        let record = selected.record;
        let ring = rewind::Ring::from_found(&found).map_err(|_| Refused)?;
        let head = ring.kept.last().ok_or(Refused)?.0;
        if selected.stale != [false; 2]
            || record.fresh
            || record.default_system.is_none()
            || record
                .provisioned
                .is_none_or(|boundary| boundary > head.commit)
        {
            return Err(Refused);
        }
        Ok(Self {
            label,
            device,
            ledger,
            record,
            ring,
        })
    }

    fn head(&self) -> Result<RootId, RecoveryError> {
        self.ring.kept.last().map(|(root, _)| *root).ok_or(Refused)
    }

    fn check(&self, pool: &Pool<impl Disk>, root: RootId) -> Result<(), RecoveryError> {
        if pool.label != self.label
            || pool.committed_root() != Some((self.device.uuid, root))
            || pool.install_record() != Some(self.record)
            || pool.store.chunks().ledger() != &self.ledger
            || pool.ring.uncertain_at_open
        {
            return Err(Refused);
        }
        Ok(())
    }

    fn recheck(&self, disk: &mut impl Disk) -> Result<(), RecoveryError> {
        if &Self::read(disk)? != self {
            return Err(Refused);
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
enum Change {
    Trial(TrialChoice),
    Rewind(Box<RewindToken>),
}

/// A read-only proposal for one operation. Compare by value on resuming a
/// prompt. Creating a second plan never copies the first plan's approval.
#[derive(PartialEq, Eq)]
pub struct RecoveryPlan {
    before: State,
    change: Change,
}

/// Expected result of a flushed operation, pending independent verification.
#[must_use = "drop the writer and verify the receipt on a new read-only connection"]
pub struct RecoveryReceipt {
    after: State,
    action: Change,
}

impl<D: Disk> Pool<D> {
    fn recovery_state(&self, disk: &mut impl Disk) -> Result<State, RecoveryError> {
        let state = State::read(disk)?;
        let head = state.head()?;
        state.check(self, head)?;
        if self.recovery_head() != Some((state.device.uuid, head)) {
            return Err(Refused);
        }
        Ok(state)
    }

    /// Re-read both rings after flushing all intermediate removals.
    /// The logical comparison binds the original head, reviewed target
    /// and older history. Also compare every physical position against
    /// the expected writes. A silently retained intermediate can hide
    /// behind the head's timed slot until its twin is removed.
    pub(super) fn verify_rewind_barrier(
        &mut self,
        expected: &rewind::Ring,
    ) -> Result<(), crate::Error> {
        use crate::ring::{COPIES, RING_SLOTS, slot_block};
        use crate::{BLOCK, Error};

        let blocks = self.label.pool_blocks;
        let disk = self.store.disk_mut();
        let found = read_ring(disk, blocks).map_err(Error::Disk)?;
        if !expected.matches(&found) || found.common_device.as_slice() != self.devices.as_slice() {
            return Err(Error::Disk(DiskError::Io));
        }
        for copy in 0..COPIES {
            for pos in 0..RING_SLOTS {
                let held = found.ring.get(copy, pos);
                if held != self.ring.get(copy, pos) {
                    return Err(Error::Disk(DiskError::Io));
                }
                // A hidden timed copy with the target's number will tie
                // after R40. Require the exact target bytes before it
                // can count, since commit numbers can be reused.
                if held.is_some_and(|h| h.commit == self.last)
                    && found.ring.counted(copy, pos).is_none()
                {
                    let mut bytes = alloc::vec![0; BLOCK];
                    disk.read(slot_block(blocks, copy, pos) * BLOCK as u64, &mut bytes)
                        .map_err(Error::Disk)?;
                    if self
                        .last_slot
                        .as_ref()
                        .is_none_or(|(_, b)| b.as_slice() != bytes)
                    {
                        return Err(Error::Disk(DiskError::Io));
                    }
                }
            }
        }
        Ok(())
    }

    /// Check Keep or Discard on the active read-only installation. The
    /// fresh device view must agree with this mount and the choice must
    /// pass the same gates as [`Pool::choose_trial`]. Never arm a trial.
    pub fn prepare_recovery_trial(
        &self,
        disk: &mut impl Disk,
        choice: TrialChoice,
    ) -> Result<RecoveryPlan, RecoveryError> {
        if matches!(choice, TrialChoice::Try(_)) {
            return Err(Refused);
        }
        let before = self.recovery_state(disk)?;
        let (mut current, _) = Pool::open_inner(&mut *disk, None, Admission::Survey(&before.ring))
            .map_err(|_| Refused)?;
        before.check(&current, before.head()?)?;
        if choice == TrialChoice::Discard && current.system_to_serve(None).is_err() {
            return Err(Refused);
        }
        if let Some(why) = current.trial_refusal(choice) {
            return Err(RecoveryError::Trial(why));
        }
        Ok(RecoveryPlan {
            before,
            change: Change::Trial(choice),
        })
    }

    /// Bind an authorized read-only [`Pool::preview_rewind_for_mount`] to
    /// this source. Reject stale or ineligible targets, including changes
    /// to settled account files or home ownership. No writes or flushes.
    pub fn prepare_recovery_rewind(
        &self,
        disk: &mut impl Disk,
        token: &RewindToken,
    ) -> Result<RecoveryPlan, RecoveryError> {
        let before = self.recovery_state(disk)?;
        rewind::recheck_recovery(disk, token, &before.ring).map_err(|_| Refused)?;
        Ok(RecoveryPlan {
            before,
            change: Change::Rewind(Box::new(token.clone())),
        })
    }
}

impl RecoveryPlan {
    /// Consume one confirmed plan on an *exclusive* partition connection
    /// supplied by the storage service. Require the exact phrase for rewind
    /// and `None` for trial control. No writes occur on refusal. A failed
    /// publication must be treated as uncertain even if the driver reported
    /// that its very first write failed. See [`RecoveryReceipt::verify`].
    pub fn execute(
        self,
        disk: &mut impl Disk,
        typed: Option<&str>,
    ) -> Result<RecoveryReceipt, RecoveryError> {
        let mut writer = Writer {
            disk,
            allowed: false,
            attempted: false,
        };
        match self.publish(&mut writer, typed) {
            Err(_) if writer.attempted => Err(Uncertain),
            other => other,
        }
    }

    fn publish(
        self,
        disk: &mut Writer<'_, impl Disk>,
        typed: Option<&str>,
    ) -> Result<RecoveryReceipt, RecoveryError> {
        let Self { before, change } = self;
        let root = match (&change, typed) {
            (Change::Trial(_), None) => before.head()?,
            (Change::Rewind(token), Some(phrase)) if token.confirms(phrase) => {
                // Both roots, including the settled account bytes and
                // home bindings, are surveyed again under exclusion.
                rewind::recheck_recovery(disk, token, &before.ring).map_err(|_| Refused)?;
                token.target()
            }
            _ => return Err(Refused),
        };
        // Compare the entire ring in this exact load. Do not pass a bare
        // commit number across an intervening writable open.
        let (mut pool, _) =
            Pool::open_inner(disk, Some(root.commit), Admission::Recovery(&before.ring))
                .map_err(|_| Refused)?;
        before.check(&pool, root)?;
        let mut expected = before.record;
        match change {
            Change::Trial(choice) => {
                if choice == TrialChoice::Discard && pool.system_to_serve(None).is_err() {
                    return Err(Refused);
                }
                if let Some(why) = pool.trial_refusal(choice) {
                    return Err(RecoveryError::Trial(why));
                }
                if choice == TrialChoice::Keep {
                    let TrialState::Consumed(system) = expected.trial else {
                        return Err(Refused);
                    };
                    expected.default_system = Some(system);
                }
                expected.trial = TrialState::None;
            }
            Change::Rewind(_) => {
                expected.trial = pool.trial_after_rewind(expected.trial);
            }
        }
        if expected != before.record {
            expected.generation = expected.generation.checked_add(1).ok_or(Refused)?;
        }

        // Recheck the label, both guards, selector, ledger and every
        // retained root immediately before permitting any publication.
        before.recheck(pool.store.disk_mut())?;
        let mut after = before;
        pool.store.disk_mut().allowed = true;
        pool.mode = Mode::ReadWrite;
        match change {
            Change::Trial(choice) => {
                // Leave store repairs disabled even during the last
                // compatibility read. publish_install writes its two
                // fixed pages directly in K-L1 order.
                pool.choose_trial(choice, &after.record)
                    .map_err(|_| Refused)?;
            }
            Change::Rewind(_) => {
                // Durable selection comes first. A cut in the ring can
                // never expose a rewound root with an armed trial.
                pool.reconcile_rewind().map_err(|_| Refused)?;
                if pool.install_record() != Some(expected) {
                    return Err(Uncertain);
                }
                // Predict the durable boundary between dropping the
                // intermediate roots and retiring the current head.
                // Discard the allocator afterwards. No reuse is allowed
                // until a new checked open succeeds.
                let head = after.head()?;
                after
                    .ring
                    .kept
                    .retain(|(id, _)| id.commit <= root.commit || *id == head);
                pool.store.set_read_only(false);
                pool.drop_newer(root.commit, Some(&after.ring))
                    .map_err(|_| Refused)?;
                after.ring.kept.retain(|(id, _)| id.commit <= root.commit);
            }
        }
        drop(pool);
        after.record = expected;
        Ok(RecoveryReceipt {
            after,
            action: change,
        })
    }
}

impl RecoveryReceipt {
    /// Consume the predicted result on a fresh independent read-only
    /// connection. Verify the entire surviving history, both installation
    /// copies, device, quarantine and selected root. A verified root digest
    /// binds the account bytes proven equal before mutation. Check they
    /// can still be read and validated after the last flush.
    pub fn verify(self, disk: &mut impl Disk) -> Result<(), RecoveryError> {
        let mut pool = Pool::open(&mut *disk, Mode::ReadOnly).map_err(|_| Uncertain)?;
        let root = self.after.head().map_err(|_| Uncertain)?;
        self.after.check(&pool, root).map_err(|_| Uncertain)?;
        if pool.recovery_head() != Some((self.after.device.uuid, root)) {
            return Err(Uncertain);
        }
        let default = pool.system_to_serve(None).map_err(|_| Uncertain)?;
        match self.action {
            Change::Rewind(_) => drop(pool.data_identity().map_err(|_| Uncertain)?),
            Change::Trial(TrialChoice::Keep) => {
                pool.compatibility(default.vol).map_err(|_| Uncertain)?
            }
            Change::Trial(_) => pool.trial_data().map_err(|_| Uncertain)?,
        }
        drop(pool);
        self.after.recheck(disk).map_err(|_| Uncertain)
    }
}

/// Recovery never retries an uncertain sector. In particular the ordinary
/// slot protocol may continue after a refused write, so convert the first
/// such error to device loss and stop immediately. Revalidate the medium
/// before every write and flush, including between selector and slot phases.
struct Writer<'a, D> {
    disk: &'a mut D,
    allowed: bool,
    attempted: bool,
}

impl<D: Disk> Writer<'_, D> {
    fn begin_io(&mut self) -> Result<(), DiskError> {
        if !self.allowed || self.disk.revalidate().is_err() {
            return Err(DiskError::Gone);
        }
        self.attempted = true;
        Ok(())
    }
}

impl<D: Disk> Disk for Writer<'_, D> {
    fn size(&self) -> u64 {
        self.disk.size()
    }

    fn revalidate(&mut self) -> Result<(), DiskError> {
        self.disk.revalidate()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.read(off, buf)
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.begin_io()?;
        self.disk.write(off, buf).map_err(|_| DiskError::Gone)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        self.begin_io()?;
        self.disk.flush().map_err(|_| DiskError::Gone)
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
