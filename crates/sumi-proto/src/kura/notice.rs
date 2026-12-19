//! Private owner notices. Kind numbers are the storage service's audit
//! reasons, so a client can decode every notice the service can deliver.
//!
//! Kinds 16 (scrub verified) and 17 (metadata repaired) are reserved:
//! they are administrator-only audit reasons for pool history and status,
//! so they never reach an owner and do not decode here. The same holds
//! for the pool-wide alerts that follow the file kinds (20 to 22).
//!
//! File-integrity notices (`FILE_REPAIRED` and `FILE_DAMAGED`, owner
//! ruling 2026-12-18) name the file in `detail`, as resolved under the
//! owner's current rights. They go only to the file's owner. The path is
//! private: administrator history, alerts, the event ring and every
//! public reply (`Row::Health`, `Row::Report`) must never carry it. One
//! notice names one file, so `number` stays zero; it would otherwise be a
//! count the owner cannot act on. Ranges and repair state are read
//! through the file's INTEGRITY request.
use super::{BAD_MESSAGE, Body, Header, OK, Reader, Status, String, Writer, codec, format};

/// On a stamped personal /home connection only. A zero ID fetches
/// the oldest outstanding notice. A nonzero ID acknowledges just that row.
pub const NOTICE: u32 = 0x1123;

/// Longest detail in bytes, for every kind.
pub const DETAIL_MAX: usize = 160;
/// Contents of the named file were repaired and verified.
pub const FILE_REPAIRED: u8 = 18;
/// The named file has an unrecoverable range.
pub const FILE_DAMAGED: u8 = 19;

/// The most characters of a file's name in [`Notice::text`].
pub const NAME_CHARS: usize = 16;

/// `name` cut in the middle to at most `max` characters: its start and
/// its end (the extension) around an ellipsis.
fn short(name: &str, max: usize) -> String {
    let count = name.chars().count();
    if count <= max {
        return name.into();
    }
    let front = (max - 1) / 2;
    let back = max - 1 - front;
    let mut out: String = name.chars().take(front).collect();
    out.push('…');
    out.extend(name.chars().skip(count - back));
    out
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct Notice {
    pub detail: String,
    pub utc: u64,
    pub id: u64,
    pub kind: u8,
    pub number: u64,
}
impl Notice {
    pub fn summary(&self) -> Option<&'static str> {
        match self.kind {
            3 => Some("Snapshot trimmed"),
            11 => Some("File cleaned"),
            12 => Some("History cleaned"),
            13 => Some("File purged"),
            15 => Some("Quota warning"),
            FILE_REPAIRED => Some("File repaired"),
            FILE_DAMAGED => Some("File damaged"),
            _ => None,
        }
    }
    /// One line for the owner's login display. A file-integrity notice
    /// says which file; other kinds show their summary, as does a file
    /// notice whose detail is not a path (the service could not name the
    /// file under the owner's rights).
    pub fn text(&self) -> Option<String> {
        let summary = self.summary()?;
        let verb = match self.kind {
            FILE_REPAIRED => "repaired",
            FILE_DAMAGED => "damaged",
            _ => return Some(summary.into()),
        };
        if !self.detail.starts_with('/') {
            return Some(summary.into());
        }
        // The panel shows about 25 characters and cuts the end, so the
        // file's own name comes first, shortened in the middle so the
        // verb stays. The detail keeps the full path.
        Some(format!("{} {verb}", short(self.file_name(), NAME_CHARS)))
    }
    /// The last component of the path in `detail`.
    pub fn file_name(&self) -> &str {
        let path = self.detail.trim_end_matches('/');
        match path.rsplit('/').next() {
            Some(name) if !name.is_empty() => name,
            _ => &self.detail,
        }
    }
    /// A file-integrity notice names exactly one of the owner's files.
    fn file_integrity(&self) -> bool {
        matches!(self.kind, FILE_REPAIRED | FILE_DAMAGED)
    }
    fn validate(&self) -> Result<(), Status> {
        if self.detail.len() > DETAIL_MAX
            || self.detail.chars().any(|c| c.is_control())
            || (self.kind == 0 && (self.number != 0 || self.utc != 0 || !self.detail.is_empty()))
            || (self.kind != 0 && (self.id == 0 || self.summary().is_none()))
            || (self.file_integrity() && (self.number != 0 || self.detail.trim().is_empty()))
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
}
impl<'a> Body<'a> for Notice {
    const ORDINAL: u32 = NOTICE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.validate()?;
        w.u64(self.id)?;
        w.u8(self.kind)?;
        w.u64(self.number)?;
        w.u64(self.utc)?;
        w.str8(&self.detail, DETAIL_MAX)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let n = Self {
            id: r.u64()?,
            kind: r.u8()?,
            number: r.u64()?,
            utc: r.u64()?,
            detail: r.str8(DETAIL_MAX)?.into(),
        };
        n.validate()?;
        Ok(n)
    }
}
codec!(Notice);
