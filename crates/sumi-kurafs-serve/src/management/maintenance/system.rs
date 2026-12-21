//! `kura system` (KuraFS stage 6L-3): list the sealed systems, arm one for
//! the next start that consumes trials (6L-2b), keep the trial a start
//! consumed, or discard a trial. Owner ruling Q12 covers keep (and a rescue
//! action); list, try and discard are 6L-3's own rulings, not yet seen by
//! the owner (ruling 13 in the plan's "Rulings the owner has not yet seen
//! (6L-3)"). Each is one privd approval under `kura.maintenance` for
//! the exact request, like every other maintenance operation (no uid is
//! special: a personal connection is refused, uid 0 included). The approval
//! binds the mount, the pool, the committed revision and, here, the
//! installation record as prepared: a record that changed between the box
//! and the answer refuses the change (`BUSY`, the engine's `Stale`), so the
//! operator never confirms one trial and changes another.
//!
//! Refusals are typed statuses, decided at prepare time before any box,
//! from the engine's [`TrialRefusal`] (`refusal_status`); the `kura` command
//! explains each. A try or keep of a system the engine's compatibility check
//! refuses (6L-3b, owner ruling 2026-12-19) is `INCOMPATIBLE`, but one whose
//! manifest cannot be read is `DAMAGED` (clean-up wave A: damage a repair may
//! clear, not a system made for another, as for an unusable system), and the list
//! carries each system's check (`SystemCheck`), so `kura system list` says
//! why. The answer is always the systems as they stand after the
//! operation, a `Row::Systems`; a change writes only the record (no commit),
//! so its page's revision is the one it was approved at.
use super::super::{Fs, status};
use alloc::{format, string::String, vec::Vec};
use sumi_kurafs::{
    Compatibility, Disk, Error, Incompatibility, InstallRecord, Mode, SystemEntry, TrialChoice,
    TrialError, TrialMark, TrialRefusal, TrialState,
};
use sumi_proto::{
    BAD_MESSAGE, BUSY, DAMAGED, EXISTS, INCOMPATIBLE, NOT_EMPTY, NOT_FOUND, Status, UNSUPPORTED,
    kura::{Op, Page, Request, Row, SYSTEMS_MAX, SystemCheck, SystemRow, SystemTrial, row_carries},
};

/// What an approved `kura system` request does, and the record it saw.
#[derive(Debug)]
pub(in super::super) struct SystemPlan {
    /// `None` for the list.
    choice: Option<TrialChoice>,
    /// The record at prepare time; a change is refused if it moved.
    seen: InstallRecord,
    /// The system the choice names, for the trusted prompt.
    subject: String,
    /// The default system's name, for the trusted prompt.
    default: String,
}

/// The engine's refusal as the status the `kura` command explains.
pub(super) fn refusal_status(r: TrialRefusal) -> Status {
    match r {
        TrialRefusal::NoRecord | TrialRefusal::NoDefault => UNSUPPORTED,
        TrialRefusal::Uncommitted | TrialRefusal::Stale => BUSY,
        TrialRefusal::NoSuchSystem(_) | TrialRefusal::NoTrial | TrialRefusal::NotStarted(_) => {
            NOT_FOUND
        }
        TrialRefusal::Unusable(_) | TrialRefusal::Incompatible(_, Incompatibility::Unreadable) => {
            DAMAGED
        }
        TrialRefusal::IsDefault(_) => EXISTS,
        TrialRefusal::AlreadyArmed(_) => NOT_EMPTY,
        TrialRefusal::Incompatible(..) => INCOMPATIBLE,
    }
}

/// The engine's compatibility check as the row's byte (6L-3b).
pub(super) fn system_check(c: Compatibility) -> SystemCheck {
    match c {
        Compatibility::NotChecked => SystemCheck::NotChecked,
        Compatibility::Compatible => SystemCheck::Compatible,
        Compatibility::Incompatible(why) => match why {
            Incompatibility::NoManifest => SystemCheck::NoManifest,
            Incompatibility::Unreadable => SystemCheck::Unreadable,
            Incompatibility::Malformed => SystemCheck::Malformed,
            Incompatibility::Arch(_) => SystemCheck::Arch,
            Incompatibility::Format(_) => SystemCheck::Format,
            Incompatibility::UnknownFeatures { .. } => SystemCheck::UnknownFeatures,
            Incompatibility::MissingFeatures { .. } => SystemCheck::MissingFeatures,
            Incompatibility::DataVersion(_) | Incompatibility::Data => SystemCheck::Data,
        },
    }
}

fn trial_status(e: TrialError) -> Status {
    match e {
        TrialError::Refused(r) => refusal_status(r),
        TrialError::Pool(e) => status(e),
    }
}

/// The longest volume name the trusted prompt shows: a staged system's,
/// `system/` and 32 hex digits. A longer name is shown as its uuid (32 hex
/// digits), so every prompt fits privd's box (`SystemPlan::preview`).
const SHOWN_MAX: usize = 39;

/// A system's name for a person: its volume, else its uuid.
fn shown(entry: Option<&SystemEntry>, uuid: Option<[u8; 16]>) -> String {
    match (entry.and_then(|e| e.volume.as_ref()), uuid) {
        (Some((_, name)), _) if name.chars().count() <= SHOWN_MAX => name.clone(),
        (_, Some(u)) => format!("{:032x}", u128::from_be_bytes(u)),
        (_, None) => String::from("none"),
    }
}

impl SystemPlan {
    /// The trusted prompt's action: privd shows `<program> wants to
    /// <action>` only if `sumi_style::admin_box::fits` it (three rows of
    /// 56 characters, broken only at spaces and commas), else it refuses the
    /// request before any box. Short enough that it fits with both the
    /// subject and the default staged (`system/` and 32 hex digits, one
    /// unbreakable 39-character word each) and the program privd names:
    /// `session N` for any 32-bit N, or `a system service`. (The serve
    /// tests check `session 2`, `session 4294967295` and `kura`, not yet `a
    /// system service`.)
    pub(super) fn preview(&self, q: &Request, revision: u64) -> String {
        let (subject, default) = (&self.subject, &self.default);
        match self.choice {
            None => format!("Kura {} at commit {revision}.", q.description()),
            Some(TrialChoice::Try(_)) => format!("boot {subject} once; default stays {default}"),
            Some(TrialChoice::Keep) => {
                format!("make trial {subject} the default; {default} is kept")
            }
            Some(TrialChoice::Discard) => {
                let how = match self.seen.trial {
                    TrialState::Armed(_) => "armed",
                    _ => "started",
                };
                format!("discard the {how} trial {subject}; default stays {default}")
            }
        }
    }

    /// Whether this plan needs a pool without uncommitted changes: the
    /// changes do (as every maintenance change does), the list does not.
    pub(super) fn changes(&self) -> bool {
        self.choice.is_some()
    }
}

impl<D: Disk> Fs<D> {
    /// The systems as a row: at most `SYSTEMS_MAX`, the default and the
    /// trial first (the engine's order), and how many more there are. A
    /// name the row cannot carry is sent empty (`row_carries`), so the
    /// answer never fails on a name the pool allows.
    fn systems_page(&mut self) -> Result<Page, Status> {
        let list = self.pool.systems().map_err(status)?;
        let more = u32::try_from(list.len().saturating_sub(SYSTEMS_MAX)).unwrap_or(u32::MAX);
        let systems: Vec<SystemRow> = list
            .into_iter()
            .take(SYSTEMS_MAX)
            .map(|e| SystemRow {
                name: e
                    .volume
                    .map(|(_, name)| name)
                    .filter(|name| row_carries(name))
                    .unwrap_or_default(),
                uuid: e.uuid,
                default: e.default,
                trial: match e.trial {
                    None => SystemTrial::None,
                    Some(TrialMark::Armed) => SystemTrial::Armed,
                    Some(TrialMark::Consumed) => SystemTrial::Consumed,
                },
                usable: e.usable,
                check: system_check(e.compatibility),
            })
            .collect();
        Ok(Page {
            revision: self.pool.last_commit(),
            next: 0,
            row: Row::Systems { systems, more },
        })
    }

    /// Decide what `q` would do now, or refuse it before any box.
    pub(super) fn prepare_system(&mut self, q: &Request) -> Result<SystemPlan, Status> {
        let seen = self
            .pool
            .install_record()
            .ok_or(refusal_status(TrialRefusal::NoRecord))?;
        let list = self.pool.systems().map_err(status)?;
        let named = |name: &str| {
            list.iter()
                .find(|e| e.volume.as_ref().is_some_and(|(_, n)| n == name))
        };
        let choice = match q.op {
            Op::Systems => None,
            Op::SystemTry => Some(TrialChoice::Try(named(&q.volume).ok_or(NOT_FOUND)?.uuid)),
            Op::SystemKeep => Some(TrialChoice::Keep),
            Op::SystemDiscard => Some(TrialChoice::Discard),
            _ => return Err(BAD_MESSAGE),
        };
        if let Some(choice) = choice {
            if self.pool.mode() == Mode::ReadOnly {
                return Err(status(Error::ReadOnly));
            }
            if let Some(r) = self.pool.trial_refusal(choice) {
                return Err(refusal_status(r));
            }
        }
        let by_uuid = |uuid: Option<[u8; 16]>| {
            shown(uuid.and_then(|u| list.iter().find(|e| e.uuid == u)), uuid)
        };
        let subject = by_uuid(match (choice, seen.trial) {
            (Some(TrialChoice::Try(uuid)), _) => Some(uuid),
            (_, TrialState::Armed(t) | TrialState::Consumed(t)) => Some(t),
            _ => None,
        });
        Ok(SystemPlan {
            choice,
            seen,
            subject,
            default: by_uuid(seen.default_system),
        })
    }

    /// Make the approved choice against the record it was prepared on, then
    /// answer the systems as they now stand (an answer that cannot fail: a
    /// name the row cannot carry is sent empty, `row_carries`).
    pub(super) fn consume_system(&mut self, plan: SystemPlan) -> Result<Page, Status> {
        if let Some(choice) = plan.choice {
            self.pool
                .choose_trial(choice, &plan.seen)
                .map_err(trial_status)?;
        }
        self.systems_page()
    }
}
