//! KuraFS recovery export over one read-only tree connection (K-E3).
//!
//! Version 1 keeps the original tags and adds disjoint tags for 7C.
//! All lengths include the 16-byte header. All integers are little endian.
//! Requests carry no handles except an owner proof on Select or Run.
//! That proof follows the same BeginRead handshake as protected inspection.
//! Replies carry no handles. Unknown tags, flags, trailing data and non-OK
//! answer bodies are invalid. An older peer can refuse a new tag. No
//! refusal, timeout or lost answer authorizes a fallback to an older tag.
//!
//! * Inspect (1, 17 bytes), Admit (2, 50 bytes, exact digest and access),
//!   legacy Plan (3, up to 1044 bytes, flags and length-prefixed target)
//!   and End (4, 17 bytes) retain their original encoding. A legacy plan
//!   has no token and can never be run.
//! * Select (5) has a flags byte then three u16-length strings, at most
//!   1024 bytes total so the exact question fits BeginRead. The flag bits
//!   are best effort, skip collisions and start fresh in increasing order.
//!   The strings are the account name, relative source and target. Public
//!   selection uses two empty strings and the already-open directory.
//! * Run (6, 34 bytes) names the 16-byte reviewed plan and a privacy
//!   acknowledgement. Poll (7) and Cancel (8) name just the plan (33
//!   bytes). Cancel asks for a safe stop. Poll until the final report.
//!   End or loss of the connection revokes the session. A missing final
//!   reply leaves the result unknown. Reinspect before the next attempt.
//!
//! Replies are Candidate (1), NoDisk (2), Refused (3), Admitted (4),
//! Planned (5), Ended (6), Review (7, token followed by the same plan),
//! or Progress (8, completion boolean and u16-length text). No reply
//! exceeds EXPORT_MAX. Candidate and refusal strings are single lines.
//! Plans and progress allow line feeds. All other controls are forbidden.

use super::{BAD_MESSAGE, Body, Header, OK, Reader, Status, TEXT_MAX, Writer, codec};
use crate::HEADER_LEN;
use alloc::string::String;
use alloc::vec::Vec;

/// [`ExportAsk`] and its answer, [`ExportAnswer`]: the next ordinal after [`super::REWIND`].
pub const EXPORT: u32 = 0x112B;

/// The most bytes of a plan's target folder.
pub const TARGET_MAX: usize = 1024;
/// The most bytes of a candidate's alias.
pub const ALIAS_MAX: usize = 64;
/// The most bytes of a candidate's line and note.
pub const LINE_MAX: usize = 512;
/// The most bytes of a refusal's text.
pub const REASON_MAX: usize = 1024;
/// The counts of a [`PlanView`] on the wire.
const PLAN_COUNTS: usize = 11;
/// A whole [`ExportAnswer`] at its largest (a plan with the longest text).
pub const EXPORT_MAX: usize = HEADER_LEN + 1 + 16 + PLAN_COUNTS * 8 + 4 + 2 + TEXT_MAX;
/// Bound for a new selection, including its clean header inside BeginRead.
pub const EXPORT_ASK_MAX: usize = crate::kura::MAX;
/// Largest request on this ordinal, including legacy Plan.
pub const EXPORT_REQUEST_MAX: usize = HEADER_LEN + 4 + TARGET_MAX;

fn valid_selection(owner: &str, path: &str, target: &str) -> bool {
    HEADER_LEN + 8 + owner.len() + path.len() + target.len() <= EXPORT_ASK_MAX
        && owner.len() <= crate::accounts::NAME_LEN_MAX
        && !owner.contains('/')
        && !matches!(owner, "." | "..")
        && line_ok(owner)
        && (!owner.is_empty() || path.is_empty())
        && target_parts(path).is_some()
        && target_parts(target).is_some()
}

fn nonzero(token: [u8; 16]) -> Result<[u8; 16], Status> {
    (token != [0; 16]).then_some(token).ok_or(BAD_MESSAGE)
}

fn read_token(r: &mut Reader<'_>) -> Result<[u8; 16], Status> {
    nonzero(r.take(16)?.try_into().map_err(|_| BAD_MESSAGE)?)
}

/// What a disk is admitted for, or offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportAccess {
    /// Exported to.
    Write,
    /// Checked only (a dirty volume, or one recording disk errors).
    Check,
}

impl ExportAccess {
    fn byte(self) -> u8 {
        match self {
            ExportAccess::Write => 1,
            ExportAccess::Check => 2,
        }
    }

    fn from_byte(b: u8) -> Result<Self, Status> {
        match b {
            1 => Ok(ExportAccess::Write),
            2 => Ok(ExportAccess::Check),
            _ => Err(BAD_MESSAGE),
        }
    }
}

/// The export disk's format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    /// A FAT32 volume: no owners or permissions, times in two-second steps.
    Fat32,
    /// A Kura export disk: owners, permissions and times kept.
    Kura,
}

impl ExportFormat {
    fn byte(self) -> u8 {
        match self {
            ExportFormat::Fat32 => 1,
            ExportFormat::Kura => 2,
        }
    }

    fn from_byte(b: u8) -> Result<Self, Status> {
        match b {
            1 => Ok(ExportFormat::Fat32),
            2 => Ok(ExportFormat::Kura),
            _ => Err(BAD_MESSAGE),
        }
    }
}

/// A request of the export (module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportAsk {
    /// Look at the export disk.
    Inspect,
    /// The operator confirmed the disk shown, by the digest it was shown, for `access`.
    Admit {
        digest: [u8; 32],
        access: ExportAccess,
    },
    /// Plan the export of this connection's directory into `target` on the export disk.
    Plan {
        target: String,
        best_effort: bool,
        skip_collisions: bool,
    },
    /// Review one public directory or an authenticated home selection.
    Select {
        owner: String,
        path: String,
        target: String,
        best_effort: bool,
        skip_collisions: bool,
        fresh: bool,
    },
    /// Approve exactly the reviewed plan. Only private FAT32 needs privacy.
    Run { token: [u8; 16], privacy: bool },
    /// Fetch progress or the final report on the original connection.
    Poll { token: [u8; 16] },
    /// Stop taking new work. The report may still be pending.
    Cancel { token: [u8; 16] },
    /// Let the export disk go: the session ends.
    End,
}

/// The target folder's names, if `target` is one (module docs): empty for the root.
pub fn target_parts(target: &str) -> Option<Vec<&str>> {
    if target.len() > TARGET_MAX || !line_ok(target) {
        return None;
    }
    if target.is_empty() {
        return Some(Vec::new());
    }
    let parts: Vec<&str> = target.split('/').collect();
    parts
        .iter()
        .all(|p| !p.is_empty() && *p != "." && *p != "..")
        .then_some(parts)
}

/// No control character at all.
fn line_ok(s: &str) -> bool {
    !s.chars().any(char::is_control)
}

/// Not empty, within `max`, no control character but the line end.
fn text_ok(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(|c| c.is_control() && c != '\n')
}

impl<'a> Body<'a> for ExportAsk {
    const ORDINAL: u32 = EXPORT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        match self {
            ExportAsk::Inspect => w.u8(1),
            ExportAsk::Admit { digest, access } => {
                w.u8(2)?;
                w.bytes(digest)?;
                w.u8(access.byte())
            }
            ExportAsk::Plan {
                target,
                best_effort,
                skip_collisions,
            } => {
                if target_parts(target).is_none() {
                    return Err(BAD_MESSAGE);
                }
                w.u8(3)?;
                w.u8(u8::from(*best_effort) | u8::from(*skip_collisions) << 1)?;
                w.str16(target, TARGET_MAX)
            }
            ExportAsk::End => w.u8(4),
            Self::Select {
                owner,
                path,
                target,
                best_effort,
                skip_collisions,
                fresh,
            } => {
                if !valid_selection(owner, path, target) {
                    return Err(BAD_MESSAGE);
                }
                w.u8(5)?;
                w.u8(*best_effort as u8 | (*skip_collisions as u8) << 1 | (*fresh as u8) << 2)?;
                w.str16(owner, crate::accounts::NAME_LEN_MAX)?;
                w.str16(path, TARGET_MAX)?;
                w.str16(target, TARGET_MAX)
            }
            Self::Run { token, privacy } => {
                w.u8(6)?;
                w.bytes(&nonzero(*token)?)?;
                w.bool(*privacy)
            }
            Self::Poll { token } | Self::Cancel { token } => {
                w.u8(if matches!(self, Self::Poll { .. }) {
                    7
                } else {
                    8
                })?;
                w.bytes(&nonzero(*token)?)
            }
        }
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        match r.u8()? {
            1 => Ok(ExportAsk::Inspect),
            2 => Ok(ExportAsk::Admit {
                digest: r.take(32)?.try_into().map_err(|_| BAD_MESSAGE)?,
                access: ExportAccess::from_byte(r.u8()?)?,
            }),
            3 => {
                let flags = r.u8()?;
                if flags & !3 != 0 {
                    return Err(BAD_MESSAGE);
                }
                let target = r.str16(TARGET_MAX)?;
                if target_parts(target).is_none() {
                    return Err(BAD_MESSAGE);
                }
                Ok(ExportAsk::Plan {
                    target: target.into(),
                    best_effort: flags & 1 != 0,
                    skip_collisions: flags & 2 != 0,
                })
            }
            4 => Ok(ExportAsk::End),
            5 => {
                let flags = r.u8()?;
                let owner = r.str16(crate::accounts::NAME_LEN_MAX)?;
                let path = r.str16(TARGET_MAX)?;
                let target = r.str16(TARGET_MAX)?;
                if flags & !7 != 0 || !valid_selection(owner, path, target) {
                    return Err(BAD_MESSAGE);
                }
                Ok(Self::Select {
                    owner: owner.into(),
                    path: path.into(),
                    target: target.into(),
                    best_effort: flags & 1 != 0,
                    skip_collisions: flags & 2 != 0,
                    fresh: flags & 4 != 0,
                })
            }
            6 => Ok(Self::Run {
                token: read_token(r)?,
                privacy: r.bool()?,
            }),
            7 => Ok(Self::Poll {
                token: read_token(r)?,
            }),
            8 => Ok(Self::Cancel {
                token: read_token(r)?,
            }),
            _ => Err(BAD_MESSAGE),
        }
    }
}

codec!(ExportAsk);

/// The export disk as admission saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateView {
    /// What the operator confirms: [`ExportAsk::Admit`] echoes it.
    pub digest: [u8; 32],
    pub format: ExportFormat,
    /// The most it can be admitted for.
    pub access: ExportAccess,
    /// The short name shown (`7C42-A891`); not unique, the digest binds.
    pub alias: String,
    /// Label, size, node and layout, on one line.
    pub line: String,
    /// Why it can be checked only; empty when it can be written.
    pub note: String,
}

impl CandidateView {
    fn valid(&self) -> bool {
        let line = |s: &str, max: usize| s.len() <= max && line_ok(s);
        !self.alias.is_empty()
            && line(&self.alias, ALIAS_MAX)
            && !self.line.is_empty()
            && line(&self.line, LINE_MAX)
            && line(&self.note, LINE_MAX)
            && self.note.is_empty() == (self.access == ExportAccess::Write)
    }
}

/// Why an export request was refused (the class; the text says it to the operator).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportRefusal {
    /// Admission will not write this disk (the pool's own disk, installation media, another
    /// pool, a volume the engine refuses, a disk for checking only).
    Disk,
    /// The disk is not the one confirmed any more, or the confirmation is old or for another
    /// disk: look at it again and confirm it again.
    Changed,
    /// Another export holds the export disk.
    Busy,
    /// The request does not follow the export's order (nothing inspected, admitted or
    /// planned on this connection, or already planned).
    Order,
    /// The session ended for good (the disk changed or went during it).
    Stale,
    /// The directory cannot be exported (not a folder of a volume, not open to everyone, or
    /// the pool could not be read).
    Source,
    /// Planning stopped (the engine's reason).
    Stopped,
}

impl ExportRefusal {
    fn byte(self) -> u8 {
        match self {
            ExportRefusal::Disk => 1,
            ExportRefusal::Changed => 2,
            ExportRefusal::Busy => 3,
            ExportRefusal::Order => 4,
            ExportRefusal::Stale => 5,
            ExportRefusal::Source => 6,
            ExportRefusal::Stopped => 7,
        }
    }

    fn from_byte(b: u8) -> Result<Self, Status> {
        Ok(match b {
            1 => ExportRefusal::Disk,
            2 => ExportRefusal::Changed,
            3 => ExportRefusal::Busy,
            4 => ExportRefusal::Order,
            5 => ExportRefusal::Stale,
            6 => ExportRefusal::Source,
            7 => ExportRefusal::Stopped,
            _ => return Err(BAD_MESSAGE),
        })
    }
}

/// What the operator reviews before starting the copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanView {
    /// Files planned to be written, and the bytes they take on the destination.
    pub files: u64,
    pub bytes: u64,
    /// The destination's free bytes now.
    pub free: u64,
    /// Earlier complete copies verified again. Partial pairs count separately in the text.
    pub kept: u64,
    /// Files an earlier run's record named that did not validate (planned again).
    pub lost: u64,
    /// Files refused before anything of them is written (too large, a collision skipped, …).
    pub refused: u64,
    /// Files (or a folder above them) given a numbered name.
    pub renamed: u64,
    /// Entries excluded by access checks. Their names are withheld.
    pub private: u64,
    /// Entries left out otherwise (symbolic links, too deep, unreadable).
    pub skipped: u64,
    /// Entries left untouched on the destination.
    pub left: u64,
    /// Files belonging to accounts other than the one exporting.
    pub other_owners: u64,
    /// A read found damage on the export disk: nothing would be written.
    pub damaged: bool,
    /// The destination keeps no owners or permissions.
    pub unprotected: bool,
    /// Times are kept in coarse steps.
    pub coarse_times: bool,
    /// What the operator reads: the summary, the warnings and the first lines of each list.
    pub text: String,
}

/// An answer of the export (module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportAnswer {
    Candidate(CandidateView),
    /// No export disk is attached.
    NoDisk,
    Refused {
        reason: ExportRefusal,
        text: String,
    },
    /// The disk is admitted for this connection: plan next.
    Admitted,
    Planned(PlanView),
    /// A single-use review. Check-only sessions never accept Run.
    Review {
        token: [u8; 16],
        plan: PlanView,
    },
    /// A bounded human-readable update. A final report can describe failure.
    Progress {
        done: bool,
        text: String,
    },
    /// The session ended; the disk is free.
    Ended,
}

impl<'a> Body<'a> for ExportAnswer {
    const ORDINAL: u32 = EXPORT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        match self {
            ExportAnswer::Candidate(c) => {
                if !c.valid() {
                    return Err(BAD_MESSAGE);
                }
                w.u8(1)?;
                w.bytes(&c.digest)?;
                w.u8(c.format.byte())?;
                w.u8(c.access.byte())?;
                w.str16(&c.alias, ALIAS_MAX)?;
                w.str16(&c.line, LINE_MAX)?;
                w.str16(&c.note, LINE_MAX)
            }
            ExportAnswer::NoDisk => w.u8(2),
            ExportAnswer::Refused { reason, text } => {
                if !text_ok(text, REASON_MAX) || text.contains('\n') {
                    return Err(BAD_MESSAGE);
                }
                w.u8(3)?;
                w.u8(reason.byte())?;
                w.str16(text, REASON_MAX)
            }
            ExportAnswer::Admitted => w.u8(4),
            ExportAnswer::Planned(p) | Self::Review { plan: p, .. } => {
                if !text_ok(&p.text, TEXT_MAX) {
                    return Err(BAD_MESSAGE);
                }
                if let Self::Review { token, .. } = self {
                    w.u8(7)?;
                    w.bytes(&nonzero(*token)?)?;
                } else {
                    w.u8(5)?;
                }
                for n in [
                    p.files,
                    p.bytes,
                    p.free,
                    p.kept,
                    p.lost,
                    p.refused,
                    p.renamed,
                    p.private,
                    p.skipped,
                    p.left,
                    p.other_owners,
                ] {
                    w.u64(n)?;
                }
                w.bool(p.damaged)?;
                w.bool(p.unprotected)?;
                w.bool(p.coarse_times)?;
                w.u8(0)?;
                w.str16(&p.text, TEXT_MAX)
            }
            ExportAnswer::Ended => w.u8(6),
            Self::Progress { done, text } => {
                if !text_ok(text, TEXT_MAX) {
                    return Err(BAD_MESSAGE);
                }
                w.u8(8)?;
                w.bool(*done)?;
                w.str16(text, TEXT_MAX)
            }
        }
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let answer = match r.u8()? {
            1 => {
                let c = CandidateView {
                    digest: r.take(32)?.try_into().map_err(|_| BAD_MESSAGE)?,
                    format: ExportFormat::from_byte(r.u8()?)?,
                    access: ExportAccess::from_byte(r.u8()?)?,
                    alias: r.str16(ALIAS_MAX)?.into(),
                    line: r.str16(LINE_MAX)?.into(),
                    note: r.str16(LINE_MAX)?.into(),
                };
                if !c.valid() {
                    return Err(BAD_MESSAGE);
                }
                ExportAnswer::Candidate(c)
            }
            2 => ExportAnswer::NoDisk,
            3 => {
                let reason = ExportRefusal::from_byte(r.u8()?)?;
                let text: String = r.str16(REASON_MAX)?.into();
                if !text_ok(&text, REASON_MAX) || text.contains('\n') {
                    return Err(BAD_MESSAGE);
                }
                ExportAnswer::Refused { reason, text }
            }
            4 => ExportAnswer::Admitted,
            tag @ (5 | 7) => {
                let reviewed = if tag == 7 { Some(read_token(r)?) } else { None };
                let mut n = [0u64; PLAN_COUNTS];
                for v in &mut n {
                    *v = r.u64()?;
                }
                let damaged = r.bool()?;
                let unprotected = r.bool()?;
                let coarse_times = r.bool()?;
                if r.u8()? != 0 {
                    return Err(BAD_MESSAGE);
                }
                let text: String = r.str16(TEXT_MAX)?.into();
                if !text_ok(&text, TEXT_MAX) {
                    return Err(BAD_MESSAGE);
                }
                let [
                    files,
                    bytes,
                    free,
                    kept,
                    lost,
                    refused,
                    renamed,
                    private,
                    skipped,
                    left,
                    other_owners,
                ] = n;
                let plan = PlanView {
                    files,
                    bytes,
                    free,
                    kept,
                    lost,
                    refused,
                    renamed,
                    private,
                    skipped,
                    left,
                    other_owners,
                    damaged,
                    unprotected,
                    coarse_times,
                    text,
                };
                match reviewed {
                    Some(token) => Self::Review { token, plan },
                    None => Self::Planned(plan),
                }
            }
            6 => ExportAnswer::Ended,
            8 => {
                let done = r.bool()?;
                let text = r.str16(TEXT_MAX)?;
                if !text_ok(text, TEXT_MAX) {
                    return Err(BAD_MESSAGE);
                }
                Self::Progress {
                    done,
                    text: text.into(),
                }
            }
            _ => return Err(BAD_MESSAGE),
        };
        Ok(answer)
    }
}

codec!(ExportAnswer);
