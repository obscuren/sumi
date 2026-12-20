//! The recovery export's requests (KuraFS 6K-6a; recovery spec "Export and partial recovery";
//! invariant K-E3): [`ExportAsk`] at [`EXPORT`], answered [`ExportAnswer`] under the same
//! ordinal, on a connection to the rescue `kurafsd`'s read-only tree (as the menu's other
//! requests, module docs of [`super`]), with no handles.
//!
//! One connection carries one export, and it is a connection to the directory being exported,
//! opened through the console's own view: [`ExportAsk::Inspect`] looks at the export disk,
//! [`ExportAsk::Admit`] is the operator's confirmation of the disk shown (the digest it was
//! shown, echoed), [`ExportAsk::Plan`] plans the export of that directory into a folder of
//! the export disk, and [`ExportAsk::End`] lets the disk go. Running the plan is 6K-6b.
//!
//! **Requests.** A tag byte, then:
//!
//! - `Inspect` (1), `End` (4): nothing;
//! - `Admit` (2): the digest (32 bytes) and the access byte (1 write, 2 check);
//! - `Plan` (3): a flags byte (bit 0 best effort, bit 1 skip collisions; no other bit) and the
//!   target folder (two-byte length, at most [`TARGET_MAX`] bytes): empty for the disk's
//!   root, else names joined by `/`, none empty, `.` or `..`, no control character.
//!
//! **Answers.** A tag byte, then:
//!
//! - `Candidate` (1): the digest, the format byte (1 FAT32, 2 Kura), the access byte offered
//!   (1 write, 2 check only), then three texts: the alias (at most [`ALIAS_MAX`] bytes), the
//!   line describing the disk and the check-only note (each at most [`LINE_MAX`]; the note
//!   empty exactly when the access is write); alias and line not empty;
//! - `NoDisk` (2), `Admitted` (4), `Ended` (6): nothing;
//! - `Refused` (3): the reason byte ([`ExportRefusal`]) and its text (at most
//!   [`REASON_MAX`], not empty);
//! - `Planned` (5): [`PlanView`]'s counts (eleven `u64`, little-endian), its three flags
//!   (one byte each: damaged, unprotected, coarse times), a zero byte, and its text (at most
//!   [`super::TEXT_MAX`], not empty).
//!
//! Texts are UTF-8 with no control character but, in the plan's text alone, the line end.
//! A refusal of the request itself (`ACCESS_DENIED`, `BAD_MESSAGE`, `BUSY`) is a bare status;
//! an answer whose header status is not `OK`, or anything else, is [`BAD_MESSAGE`].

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
pub const EXPORT_MAX: usize = HEADER_LEN + 1 + PLAN_COUNTS * 8 + 4 + 2 + TEXT_MAX;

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

/// What the plan found, for the operator to see before the export starts (6K-6b runs it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanView {
    /// Files planned to be written, and the bytes they take on the destination.
    pub files: u64,
    pub bytes: u64,
    /// The destination's free bytes now.
    pub free: u64,
    /// Files an earlier run of this export published, validated again: not written again.
    pub kept: u64,
    /// Files an earlier run's record named that did not validate (planned again).
    pub lost: u64,
    /// Files refused before anything of them is written (too large, a collision skipped, …).
    pub refused: u64,
    /// Files (or a folder above them) given a numbered name.
    pub renamed: u64,
    /// Entries left out as not open to everyone.
    pub private: u64,
    /// Entries left out otherwise (symbolic links, too deep, unreadable).
    pub skipped: u64,
    /// Entries on the disk the export leaves where they are and names.
    pub left: u64,
    /// Files that belong to an account (all public: private ones are left out).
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
            ExportAnswer::Planned(p) => {
                if !text_ok(&p.text, TEXT_MAX) {
                    return Err(BAD_MESSAGE);
                }
                w.u8(5)?;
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
            5 => {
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
                ExportAnswer::Planned(PlanView {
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
                })
            }
            6 => ExportAnswer::Ended,
            _ => return Err(BAD_MESSAGE),
        };
        Ok(answer)
    }
}

codec!(ExportAnswer);
