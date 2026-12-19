//! Private owner notices. Kind numbers are the storage service's audit
//! reasons, so a client can decode every notice the service can deliver.
//!
//! Owners get only the kinds with a [`Notice::summary`] (3, 11, 12, 13,
//! 15, 18 and 19). Every other reason the service assigns, 1 to
//! [`LAST_REASON`] (for example 16, scrub verified, and 17, metadata
//! repaired, and the pool-wide alerts 20 to 22), is administrator history
//! only: it never reaches an owner and does not decode here, so a client
//! never shows one, even if a faulty service sent it.
//!
//! A kind above [`LAST_REASON`], newer than this build, still decodes,
//! with [`UNASSIGNED_TEXT`] as its line, so a client shows it and
//! acknowledges it: the owner's queue is delivered oldest first and would
//! otherwise stop behind it for good. The spec leaves this to the client
//! (6I fix wave choice, for the owner to see). A service sends only kinds
//! it knows, so the encoder still refuses them.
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
/// The line for a notice of a kind newer than this build.
pub const UNASSIGNED_TEXT: &str = "Storage notice";
/// The last reason the storage service assigns (`sumi_kurafs::Reason`,
/// whose variants `sumi-kurafs-serve`'s notice tests list exhaustively
/// against this): a kind at or below it without a summary is
/// administrator history; one above it is newer than this build.
pub const LAST_REASON: u8 = 22;

/// Who checks a notice: a sender sends only kinds it knows; a receiver
/// also takes a kind newer than this build (module header).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Sending,
    Receiving,
}

/// A character that could disguise or reorder text on a screen: a
/// control, a format character (Unicode Cf: bidi marks, embeddings,
/// overrides and isolates, zero-width characters, tags and the like), a
/// line or paragraph separator, another default-ignorable character
/// (the combining grapheme joiner, Hangul fillers, variation selectors)
/// or the blank Braille pattern, which draws as a space. The storage service escapes these in
/// what it sends ([`escape_hidden`]), and clients escape them again in
/// what they show.
pub fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{034f}'
                | '\u{0600}'..='\u{0605}'
                | '\u{061c}'
                | '\u{06dd}'
                | '\u{070f}'
                | '\u{0890}'..='\u{0891}'
                | '\u{08e2}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{110bd}'
                | '\u{110cd}'
                | '\u{13430}'..='\u{1343f}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e007f}'
                | '\u{e0100}'..='\u{e01ef}'
        )
}

/// `s` with each [`hidden`] character written as `\u{…}` (its hex code).
/// Nothing else changes, so escaping twice is the same as once. The result
/// is for display only: a literal `\u{…}` already in `s` reads the same
/// as an escape, unlike the service's own escaping, which also doubles
/// each backslash so its output is never ambiguous.
pub fn escape_hidden(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if hidden(c) {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// The longest prefix of `s` of at most `max` bytes that ends on a
/// character and outside any `\u{…}` escape ([`escape_hidden`]): a cut
/// that would split an escape goes back to before it.
pub fn cut_shown(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    if end < s.len()
        && let Some(start) = s[..end].rfind('\\')
        && escape_len(&s[start..]).is_some_and(|n| start + n > end)
    {
        end = start;
    }
    &s[..end]
}

/// The length of the `\u{hex}` escape `s` starts with, if it starts with one.
fn escape_len(s: &str) -> Option<usize> {
    let hex = s.strip_prefix("\\u{")?;
    let digits = hex.find('}')?;
    (1..=6).contains(&digits).then_some(())?;
    hex[..digits]
        .chars()
        .all(|c| c.is_ascii_hexdigit())
        .then_some(3 + digits + 1)
}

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
    /// One line for the owner's display. A file-integrity notice says
    /// which file; other kinds show their summary, as does a file notice
    /// whose detail is not a path (the service could not name the file
    /// under the owner's rights). A kind newer than this build (above
    /// [`LAST_REASON`]) shows [`UNASSIGNED_TEXT`]; an administrator
    /// history kind has none.
    pub fn text(&self) -> Option<String> {
        let Some(summary) = self.summary() else {
            return self.newer().then(|| UNASSIGNED_TEXT.into());
        };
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
    /// A kind above every reason this build knows (module header).
    fn newer(&self) -> bool {
        self.kind > LAST_REASON
    }
    fn validate(&self, side: Side) -> Result<(), Status> {
        let known = self.summary().is_some() || (side == Side::Receiving && self.newer());
        if self.detail.len() > DETAIL_MAX
            || self.detail.chars().any(|c| c.is_control())
            || (self.kind == 0 && (self.number != 0 || self.utc != 0 || !self.detail.is_empty()))
            || (self.kind != 0 && (self.id == 0 || !known))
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
        self.validate(Side::Sending)?;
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
        n.validate(Side::Receiving)?;
        Ok(n)
    }
}
codec!(Notice);
