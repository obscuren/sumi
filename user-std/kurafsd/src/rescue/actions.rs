//! Exclusive recovery actions (K-R2, K-L1–K-L3, D03, D26 and D31).
//!
//! A proposal is data, never a writer. One password buys the review,
//! another buys just its application. Only [`Confirmed`] can cross the
//! teardown boundary. The guest drops every target reader before it asks
//! the driver for WRITE. Only reinstall keeps a separate read-only
//! source on the second disk. Final verification uses a new reader.
//! No ordinary writable open, maintenance, retry or remount can run here.

use super::authority::{Action, Client, Principal, Request, Source};
use super::install::{Identity, Medium};
use super::*;
use crate::rewind_view;
use rescue::{ActionAsk, ActionReply, Change};
use sumi_kurafs::gpt::RecoveryPartition;
use sumi_kurafs::{RecoveryError, RecoveryPlan, RootId, TrialChoice, TrialState};
use sumi_kurafs::{
    RecoveryReceipt, ReinstallError, ReinstallPlan, ReinstallReceipt, ReinstallStep,
};
use sumi_rescue::Access;

const REVIEW_NS: u64 = 120_000_000_000;
const STALE: &str = "The disk or review changed. Look for disks again and review the action.";
const UNKNOWN: &str =
    "The change could not be verified. Stop and inspect the disk before trying anything else.";

/// A device-local generation does not identify a partition. Bind the GPT
/// IDs, physical extent, media generation and size as well as the engine's
/// complete installation and ring evidence.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Device {
    partition: RecoveryPartition,
    bytes: u64,
    generation: u64,
}

impl Device {
    fn read(disk: &mut impl Disk, generation: u64) -> Option<Self> {
        Some(Self {
            partition: gpt::recovery_partition(disk).ok()?,
            bytes: disk.size(),
            generation,
        })
    }

    fn reopen<D: Disk>(&self, mut disk: D, generation: u64) -> Option<Partition<D>> {
        if Self::read(&mut disk, generation)? != *self {
            return None;
        }
        Partition::new(disk, self.partition.start, self.partition.len).ok()
    }
}

/// Only immutable evidence survives the review. The second bay may be
/// removed while the operator reads it, so never hold its connection.
enum Plan {
    Control(RecoveryPlan),
    Reinstall(Box<ReinstallPlan>, Identity),
}

enum Receipt {
    Control(RecoveryReceipt),
    Reinstall(ReinstallReceipt),
}

pub(super) struct Proposal {
    client: Client,
    principal: Principal,
    source: Source,
    device: Device,
    change: Change,
    plan: Plan,
    ticket: [u8; 16],
    phrase: String,
    pub(super) deadline: u64,
}

impl Proposal {
    pub(super) fn connection(&self) -> u64 {
        self.client.connection
    }
}

/// A non-cloneable transition to be spent by the service loop. A failed
/// open consumes it too. The request's deadline bounds the first write.
pub(crate) struct Confirmed {
    proposal: Proposal,
    // Apply acquires this read-only connection after the second proof.
    // It is independent of every target connection being retired.
    medium: Option<Box<Medium>>,
}

/// Only an answer may be sent immediately. A transition is handed to
/// the serving loop, where all readers can be retired before execution.
pub(crate) enum Step<T = ActionReply> {
    Answer(T),
    Transition(Box<Confirmed>),
}

fn refused(reason: impl Into<String>) -> Step {
    Step::Answer(ActionReply::Refused(reason.into()))
}

fn reason(error: RecoveryError) -> String {
    match error {
        RecoveryError::Trial(why) => why.to_string(),
        _ => "The change is unsafe. Check the system, account and home records and disk health. Export current files first.".into()
    }
}

impl<D: Disk + 'static> Served<RescueDisk<D>> {
    fn action_device(&self, source: Source) -> Option<Device> {
        let mut disk = self.view.clone().into_inner();
        let device = Device::read(&mut disk, source.media_generation)?;
        (device.partition.start == self.view.start()
            && device.partition.len == self.view.size()
            && disk.denied() == 0)
            .then_some(device)
    }

    /// Build the display from the very same root used by the engine's
    /// preparation check. No clipped preview can lead to confirmation.
    fn review_change(
        &mut self,
        device: Device,
        change: Change,
        source: Source,
    ) -> Result<(Plan, String, String), String> {
        let pool = self.fs.pool();
        let rec = pool.install_record().ok_or(STALE)?;
        let mut text = format!(
            "Disk {}, {} bytes.\nKura partition {} at byte {}, {} bytes.\nPool {}. Installation generation {}.\n",
            rewind_view::uuid(&device.partition.disk),
            device.bytes,
            rewind_view::uuid(&device.partition.partition),
            device.partition.start,
            device.partition.len,
            rewind_view::uuid(&pool.uuid()),
            rec.generation
        );
        let (plan, phrase) = match change {
            Change::Rewind(root) => {
                let target = RootId {
                    commit: root.commit,
                    digest: root.digest,
                };
                let preview = pool
                    .preview_rewind_for_mount(&mut self.view, &target)
                    .map_err(|why| why.to_string())?;
                let plan = pool
                    .prepare_recovery_rewind(&mut self.view, &preview.token)
                    .map_err(reason)?;
                text.push_str(&rewind_view::preview(&preview));
                text.push_str("\nPasswords, groups, account identities and home ownership stay unchanged. Lost states cannot be restored.");
                (Plan::Control(plan), preview.token.confirmation())
            }
            Change::Keep | Change::Discard => {
                let keep = change == Change::Keep;
                let choice = if keep {
                    TrialChoice::Keep
                } else {
                    TrialChoice::Discard
                };
                let plan = pool
                    .prepare_recovery_trial(&mut self.view, choice)
                    .map_err(reason)?;
                let (state, trial) = match rec.trial {
                    TrialState::None => return Err(STALE.into()),
                    TrialState::Armed(id) => ("armed", id),
                    TrialState::Consumed(id) => ("attempt used", id),
                };
                text.push_str(&format!(
                    "Default system {}.\nTrial system {} ({state}).\n",
                    rewind_view::uuid(&rec.default_system.ok_or(STALE)?),
                    rewind_view::uuid(&trial)
                ));
                text.push_str(if keep {
                    "Keep makes this trial the default for future boots."
                } else {
                    "Discard cancels this trial. The current default stays selected."
                });
                text.push_str(
                    " This changes only the boot selection. No volumes or files are deleted.",
                );
                (Plan::Control(plan), String::new())
            }
            Change::Reinstall => {
                if rec.trial != TrialState::None {
                    return Err(
                        "A trial is pending. Keep or discard it before reinstalling.".into(),
                    );
                }
                let media = Medium::verify(self.export.as_mut(), self.install_pin, source, None)?;
                let uuid = (self.random)().map_err(|_| STALE)?;
                let plan = pool
                    .prepare_reinstall(&mut self.view, &media.manifest, &media.system, uuid)
                    .map_err(|err| err.to_string())?;
                text.push_str(&format!(
                    "Verified installation disk {}. Build {}. {} files, {} bytes.\n\
                     Space required {} bytes. New system {}.\n\
                     Accounts, home folders, applications, service data and compatible snapshots stay in place. The boot partition stays unchanged.\n\
                     The new system can occupy space after interruption or Discard. Files saved during the trial stay saved.\n\
                     Sumi will try the new system once. Keep it to make it the default. Otherwise the next start uses the old default {}. If that system cannot start, expect recovery. Export important files first.",
                    rewind_view::uuid(&media.id.pool), media.manifest.identity().label,
                    media.manifest.entries().len(), media.manifest.total_size(),
                    plan.required_bytes(), rewind_view::uuid(&uuid),
                    rewind_view::uuid(&rec.default_system.ok_or(STALE)?),
                ));
                (Plan::Reinstall(Box::new(plan), media.id), String::new())
            }
        };
        if text.len() > rescue::TEXT_MAX || text.chars().any(|c| c.is_control() && c != '\n') {
            return Err("The full review cannot be shown safely. No change is available.".into());
        }
        Ok((plan, text, phrase))
    }

    /// Spend the exact verifier decision first, even on stale input.
    /// The kernel stamp, mount and caller are independently reconstructed
    /// after authentication. A matching ticket alone carries no authority.
    pub(super) fn protected_change(
        &mut self,
        asker: Asker<'_>,
        current: Request,
        principal: Principal,
        msg: &[u8],
    ) -> Option<Step> {
        let auth_end = self.authority.deadline()?;
        let action = self.authority.consume(
            asker.clock,
            current,
            Some(principal),
            std::convert::identity,
        )?;
        let client = current.client;
        let source = current.source;
        if !matches!(action, Action::SourceChange(_))
            || password::action(msg)? != action
            || self.client(client.connection, asker.stamp)? != client
            || source.access != Access::Admitted
            || self.source(source.mount, source.media_generation)? != source
        {
            return None;
        }
        let ask = ActionAsk::decode(msg).ok()?;
        let previous = self.proposal.take();
        if self.copy.is_some() || self.export.as_ref().is_some_and(Export::busy) {
            return Some(refused(
                "End the export session and review the action again.",
            ));
        }
        let Some(device) = self.action_device(source) else {
            return Some(refused(STALE));
        };
        match ask {
            ActionAsk::Review(change) => {
                let (plan, text, phrase) = match self.review_change(device, change, source) {
                    Ok(p) => p,
                    Err(why) => return Some(refused(why)),
                };
                let ticket = (self.random)().ok().filter(|t| *t != [0; 16])?;
                self.proposal = Some(Proposal {
                    client,
                    principal,
                    source,
                    device,
                    change,
                    plan,
                    ticket,
                    phrase: phrase.clone(),
                    deadline: asker.clock.checked_add(REVIEW_NS)?,
                });
                Some(Step::Answer(ActionReply::Review {
                    ticket,
                    text,
                    phrase,
                }))
            }
            ActionAsk::Apply { ticket, typed } => {
                let Some(mut p) = previous else {
                    return Some(refused(STALE));
                };
                if p.client != client
                    || p.principal != principal
                    || p.source != source
                    || p.device != device
                    || p.ticket != ticket
                    || p.phrase != typed
                    || asker.clock >= p.deadline
                {
                    return Some(refused(STALE));
                }
                // execute revalidates the *stored* plan on the exclusive
                // disk, including the complete token and D31 evidence.
                p.deadline = p.deadline.min(auth_end);
                let medium = match &p.plan {
                    Plan::Control(_) => None,
                    Plan::Reinstall(_, identity) => {
                        match Medium::verify(
                            self.export.as_mut(),
                            self.install_pin,
                            source,
                            Some(*identity),
                        ) {
                            Ok(media) => Some(media),
                            Err(why) => return Some(refused(why)),
                        }
                    }
                };
                self.authority.revoke();
                Some(Step::Transition(Box::new(Confirmed {
                    proposal: p,
                    medium,
                })))
            }
        }
    }
}

/// Check the console and verifier immediately before the first write.
/// After that point interruption may leave a partially published change.
/// Finish the ordered writes and verification even if the reply is lost.
struct Writer<'a, D, F> {
    disk: D,
    live: F,
    started: &'a mut bool,
}

impl<D: Disk, F: Fn() -> bool> Disk for Writer<'_, D, F> {
    fn revalidate(&mut self) -> Result<(), DiskError> {
        self.disk.revalidate()
    }

    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        if !*self.started && !(self.live)() {
            return Err(DiskError::Gone);
        }
        *self.started = true;
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        if !*self.started {
            return Err(DiskError::Gone);
        }
        self.disk.flush()
    }
}

impl Confirmed {
    /// The opener must supply fresh independent connections. WRITE is
    /// exclusive in the block driver, even against outstanding I/O from
    /// closed clients. A failed write is never replayed here.
    pub(super) fn execute<D: Disk>(
        self,
        mut open: impl FnMut(bool) -> Option<(D, u64)>,
        live: impl Fn(u64) -> bool,
    ) -> ActionReply {
        let Self {
            proposal: p,
            mut medium,
        } = self;
        let stale = || ActionReply::Refused(STALE.into());
        if !live(p.deadline) {
            return stale();
        }
        let Some((disk, generation)) = open(true) else {
            return ActionReply::Refused(
                "Could not acquire exclusive disk access. Look for disks again.".into(),
            );
        };
        let Some(part) = p.device.reopen(disk, generation) else {
            return stale();
        };
        let mut started = false;
        let result = {
            let mut writer = Writer {
                disk: part,
                live: || live(p.deadline),
                started: &mut started,
            };
            let typed = (!p.phrase.is_empty()).then_some(p.phrase.as_str());
            match (p.plan, medium.as_mut()) {
                (Plan::Control(plan), None) => plan
                    .execute(&mut writer, typed)
                    .map(Receipt::Control)
                    .map_err(|_| UNKNOWN.to_owned()),
                (Plan::Reinstall(plan, _), Some(media)) if typed.is_none() => {
                    // Only the confirmed image supplies bytes. The engine
                    // hashes them again and reopens the staged system
                    // before publishing the one-shot selector.
                    #[cfg(target_os = "sumi")]
                    let now = crate::mount::now();
                    #[cfg(not(target_os = "sumi"))]
                    let now = 0;
                    let payload = &mut media.payload;
                    plan.execute(&mut writer, &media.manifest, now, |entry, off, out| {
                        payload.read(entry, off, out)
                    })
                    .map(Receipt::Reinstall)
                    .map_err(|failure| failure.to_string())
                }
                _ => return stale(),
            }
        }; // Drop the exclusive connection before even requesting a reader.
        // A console expiry at the first write can trip the engine's
        // attempt flag without reaching the device. Only this outer
        // writer knows whether the driver received a write request.
        if !started {
            return stale();
        }
        let receipt = match result {
            Ok(r) => r,
            Err(evidence) => return ActionReply::Uncertain(evidence),
        };
        // A reinstall receipt proves both selector readbacks, but
        // losing this independent reader still precludes success.
        let uncertain = || {
            ActionReply::Uncertain(if p.change == Change::Reinstall {
                ReinstallError::Uncertain(ReinstallStep::Trial).to_string()
            } else {
                UNKNOWN.into()
            })
        };
        let Some((disk, generation)) = open(false) else {
            return uncertain();
        };
        let Some(mut part) = p.device.reopen(ReadOnlyDisk::new(disk), generation) else {
            return uncertain();
        };
        let verified = match (receipt, medium) {
            (Receipt::Control(receipt), None) => receipt.verify(&mut part).is_ok(),
            (Receipt::Reinstall(receipt), Some(media)) => {
                receipt.verify(&mut part, &media.manifest).is_ok()
            }
            _ => false,
        };
        if !verified || part.into_inner().denied() != 0 {
            return uncertain();
        }
        ActionReply::Verified(match p.change {
            Change::Reinstall => "Verified. Restart normally to try the new system once. Only Keep changes the default.".into(),
            Change::Keep => "Verified. The trial is now the default system.".into(),
            Change::Discard => "Verified. The trial is cleared. The default is unchanged.".into(),
            Change::Rewind(root) => format!("Verified. The pool is now at commit {}.", root.commit),
        })
    }
}

#[cfg(target_os = "sumi")]
impl Served<crate::mount::RescuePoolDisk> {
    pub(crate) fn tree_readers(&self, except: u64) -> Vec<u64> {
        self.conns.readers(except)
    }

    /// Keep only the private verifier and the reply route. Dropping
    /// Served revokes directory views and checks, ends export admission
    /// and releases both read-only partition references before WRITE.
    pub(crate) fn transition(
        mut self,
        action: Confirmed,
        header: Header,
        connected: impl Fn() -> bool,
        log: sumi_rt::Handle,
    ) -> Vec<u8> {
        let endpoint = self.verifier.take();
        let refused = self.source_refusals();
        drop(self);
        let _ = sumi_rt::debug_write(log, "rescue action: read-only views retired");
        let answer = action.execute(
            |write| {
                let opened = crate::mount::action_disk(write)?;
                let _ = sumi_rt::debug_write(
                    log,
                    if write {
                        "rescue action: exclusive disk acquired"
                    } else {
                        "rescue action: exclusive disk released, read-only verification"
                    },
                );
                Some(opened)
            },
            |deadline| {
                refused() == 0
                    && connected()
                    && endpoint.as_ref().is_some_and(|v| v.live())
                    && sumi_rt::clock_get() < deadline
            },
        );
        let _ = sumi_rt::debug_write(
            log,
            match answer {
                ActionReply::Verified(_) => "rescue action: verified",
                ActionReply::Uncertain(_) => "rescue action: outcome uncertain",
                _ => "rescue action: refused before write",
            },
        );
        encoded(&header, rescue::ACTION_MAX, |b| answer.encode(b))
    }
}
