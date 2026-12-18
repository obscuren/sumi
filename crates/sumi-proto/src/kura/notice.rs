//! Private owner notices. Kind numbers are the storage service's audit
//! reasons, so a client can decode every notice the service can deliver.
use super::{BAD_MESSAGE, Body, Header, OK, Reader, Status, String, Writer, codec};

/// On a stamped personal /home connection only. A zero ID fetches
/// the oldest outstanding notice. A nonzero ID acknowledges just that row.
pub const NOTICE: u32 = 0x1123;

/// Contents of one or more of the owner's files were repaired and verified.
pub const FILE_REPAIRED: u8 = 18;
/// One or more of the owner's files have an unrecoverable range.
pub const FILE_DAMAGED: u8 = 19;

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
    /// A health notice summarizes files without naming or counting them.
    /// The owner reads the evidence through each file's INTEGRITY request.
    fn health(&self) -> bool {
        matches!(self.kind, FILE_REPAIRED | FILE_DAMAGED)
    }
    fn validate(&self) -> Result<(), Status> {
        if self.detail.len() > 160
            || self.detail.chars().any(|c| c.is_control())
            || (self.kind == 0 && (self.number != 0 || self.utc != 0 || !self.detail.is_empty()))
            || (self.kind != 0 && (self.id == 0 || self.summary().is_none()))
            || (self.health() && (self.number != 0 || !self.detail.is_empty()))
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
        w.str8(&self.detail, 160)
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
            detail: r.str8(160)?.into(),
        };
        n.validate()?;
        Ok(n)
    }
}
codec!(Notice);
