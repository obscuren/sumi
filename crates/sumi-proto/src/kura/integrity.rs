//! Private integrity evidence on an already open file connection. No
//! transferred handles. Evidence is owner-only (owner ruling 2026-12-18):
//! the service answers only the file's owner, and read access, group
//! membership or administrator rights grant none of it. Recheck access
//! and the complete binding on every continuation. Neither a binding nor
//! a restore candidate grants access.
//!
//! A reply describes only the evidence the current root holds. A
//! whole-pool rewind drops findings saved after the chosen root.
use super::{BAD_MESSAGE, Body, Header, Id, OK, Reader, Status, Vec, Writer, codec, id};

pub const INTEGRITY: u32 = 0x1127;
const VERSION: u8 = 1;
pub const PAGE_SIZE: usize = 16;
/// Largest encoded page, header included: sixteen ranges and a valid time.
pub const PAGE_MAX: usize = crate::HEADER_LEN + 75 + PAGE_SIZE * 18;

/// Evidence for exactly one file incarnation and generation. A fresh file
/// can have data generation zero. Revision changes also invalidate cursors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding {
    pub volume: Id,
    pub object: u64,
    pub data_gen: u64,
    pub length: u64,
    pub revision: u64,
}

impl Binding {
    fn validate(&self) -> Result<(), Status> {
        // Object one is the root directory.
        if self.volume == [0; 16] || self.object <= 1 {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }

    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.bytes(&self.volume)?;
        w.u64(self.object)?;
        w.u64(self.data_gen)?;
        w.u64(self.length)?;
        w.u64(self.revision)
    }

    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        Ok(Self {
            volume: id(r)?,
            object: r.u64()?,
            data_gen: r.u64()?,
            length: r.u64()?,
            revision: r.u64()?,
        })
    }
}

/// Start with the default request. A nonzero cursor counts already
/// returned detail rows and must carry the original binding.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Request {
    pub cursor: u16,
    pub binding: Option<Binding>,
}

impl Request {
    fn validate(&self) -> Result<(), Status> {
        match (self.cursor, self.binding) {
            (0, None) => Ok(()),
            (cursor, Some(binding)) if cursor > 0 && cursor < u16::MAX => binding.validate(),
            _ => Err(BAD_MESSAGE),
        }
    }
}

impl<'a> Body<'a> for Request {
    const ORDINAL: u32 = INTEGRITY;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.validate()?;
        w.u8(VERSION)?;
        w.u16(self.cursor)?;
        if let Some(binding) = self.binding {
            binding.put(w)?;
        }
        Ok(())
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK || r.u8()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let cursor = r.u16()?;
        let request = Self {
            cursor,
            binding: if cursor == 0 {
                None
            } else {
                Some(Binding::get(r)?)
            },
        };
        request.validate()?;
        Ok(request)
    }
}
codec!(Request);

macro_rules! tags {
    ($name:ident { $($variant:ident = $value:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u8)]
        pub enum $name { $($variant = $value),+ }

        impl $name {
            fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
                match r.u8()? {
                    $($value => Ok(Self::$variant),)+
                    _ => Err(BAD_MESSAGE),
                }
            }
        }
    };
}

tags!(State {
    Unknown = 0, NeverVerified = 1, PartiallyVerified = 2,
    Verified = 3, Damaged = 4, RepairedAndVerified = 5,
});
tags!(Replicas { Unknown = 0, Healthy = 1, Degraded = 2, Unavailable = 3 });
tags!(Repair { None = 0, Pending = 1, Verified = 2, Failed = 3 });
tags!(Issue { Damaged = 1, Degraded = 2, Repaired = 3 });

/// When this generation last completed verification. Missing history and
/// a completion under an untrusted clock are distinct.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verified {
    /// No complete verification of this generation is on record, either
    /// because none happened or because its evidence was lost.
    Absent,
    /// Completed at this validated UTC time in nanoseconds.
    At(u64),
    /// Completed while the wall clock was unknown or had regressed.
    ClockInvalid,
}

impl Verified {
    fn put(self, w: &mut Writer<'_>) -> Result<(), Status> {
        match self {
            Self::Absent => w.u8(0),
            Self::At(ns) => {
                w.u8(1)?;
                w.u64(ns)
            }
            Self::ClockInvalid => w.u8(2),
        }
    }

    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        Ok(match r.u8()? {
            0 => Self::Absent,
            1 => Self::At(r.u64()?),
            2 => Self::ClockInvalid,
            _ => return Err(BAD_MESSAGE),
        })
    }
}

/// Logical byte ranges are clipped at EOF. Candidate IDs refer only to
/// snapshots the service currently allows the caller to browse.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Detail {
    Range {
        offset: u64,
        length: u64,
        issue: Issue,
    },
    Candidate {
        snapshot: Id,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Page {
    pub binding: Binding,
    pub cursor: u16,
    pub more: bool,
    pub state: State,
    pub replicas: Replicas,
    pub expected_copies: u8,
    pub verified_bytes: u64,
    /// Last complete verification of this generation and its time validity.
    pub verified: Verified,
    pub repair: Repair,
    /// Evidence was lost. Rechecking is required before reporting clean.
    pub incomplete: bool,
    pub details: Vec<Detail>,
}

impl Page {
    /// Check that the reply belongs to this request, including the final
    /// page. Discard accumulated results on mismatch and start over.
    pub fn next(&self, request: &Request) -> Result<Option<Request>, Status> {
        request.validate()?;
        let end = self.validate()?;
        if self.cursor != request.cursor || request.binding.is_some_and(|b| b != self.binding) {
            return Err(BAD_MESSAGE);
        }
        Ok(self.more.then_some(Request {
            cursor: end,
            binding: Some(self.binding),
        }))
    }

    fn validate(&self) -> Result<u16, Status> {
        self.binding.validate()?;
        let size = self.binding.length;
        let bytes = self.verified_bytes;
        let absent = self.verified == Verified::Absent;
        let coverage = match self.state {
            State::Unknown | State::NeverVerified => bytes == 0 && absent,
            State::PartiallyVerified => bytes > 0 && bytes < size,
            // Full coverage always completed a verification at some time.
            State::Verified => bytes == size && self.repair != Repair::Verified && !absent,
            State::RepairedAndVerified => {
                bytes == size && self.repair == Repair::Verified && !absent
            }
            State::Damaged => bytes < size,
        };
        if !coverage
            || matches!(self.verified, Verified::At(0 | u64::MAX))
            || self.incomplete && !matches!(self.state, State::Unknown | State::Damaged)
            || self.replicas == Replicas::Healthy && self.state == State::Damaged
            || self.replicas == Replicas::Unavailable
                && matches!(self.state, State::Verified | State::RepairedAndVerified)
            || !matches!(self.expected_copies, 1 | 2)
            || self.details.len() > PAGE_SIZE
            || self.details.is_empty() && (self.more || self.cursor != 0)
        {
            return Err(BAD_MESSAGE);
        }
        let end = self
            .cursor
            .checked_add(self.details.len() as u16)
            .ok_or(BAD_MESSAGE)?;
        if self.more && end == u16::MAX {
            return Err(BAD_MESSAGE);
        }
        // Unreadable bytes cannot also count as verified. Pages are checked
        // one at a time, so this bounds the damage on each page.
        let mut damaged = 0u64;
        for detail in &self.details {
            match *detail {
                Detail::Range {
                    offset,
                    length,
                    issue,
                } => {
                    if issue == Issue::Damaged {
                        damaged = damaged.checked_add(length).ok_or(BAD_MESSAGE)?;
                    }
                    if length == 0
                        || offset.checked_add(length).is_none_or(|n| n > size)
                        || issue == Issue::Damaged
                            && (self.state != State::Damaged || damaged > size - bytes)
                        || issue == Issue::Degraded && self.replicas != Replicas::Degraded
                        || issue == Issue::Repaired && self.repair == Repair::None
                    {
                        return Err(BAD_MESSAGE);
                    }
                }
                Detail::Candidate { snapshot } if snapshot == [0; 16] => return Err(BAD_MESSAGE),
                Detail::Candidate { .. } => {}
            }
        }
        Ok(end)
    }
}

impl<'a> Body<'a> for Page {
    const ORDINAL: u32 = INTEGRITY;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.validate()?;
        w.u8(VERSION)?;
        w.u16(self.cursor)?;
        self.binding.put(w)?;
        w.bool(self.more)?;
        w.u8(self.state as u8)?;
        w.u8(self.replicas as u8)?;
        w.u8(self.expected_copies)?;
        w.u64(self.verified_bytes)?;
        w.u8(self.repair as u8)?;
        w.bool(self.incomplete)?;
        self.verified.put(w)?;
        w.u8(self.details.len() as u8)?;
        for detail in &self.details {
            match *detail {
                Detail::Range {
                    offset,
                    length,
                    issue,
                } => {
                    w.u8(1)?;
                    w.u8(issue as u8)?;
                    w.u64(offset)?;
                    w.u64(length)?;
                }
                Detail::Candidate { snapshot } => {
                    w.u8(2)?;
                    w.bytes(&snapshot)?;
                }
            }
        }
        Ok(())
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK || r.u8()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let mut page = Self {
            cursor: r.u16()?,
            binding: Binding::get(r)?,
            more: r.bool()?,
            state: State::get(r)?,
            replicas: Replicas::get(r)?,
            expected_copies: r.u8()?,
            verified_bytes: r.u64()?,
            repair: Repair::get(r)?,
            incomplete: r.bool()?,
            verified: Verified::get(r)?,
            details: Vec::new(),
        };
        let count = usize::from(r.u8()?);
        if count > PAGE_SIZE {
            return Err(BAD_MESSAGE);
        }
        for _ in 0..count {
            page.details.push(match r.u8()? {
                1 => Detail::Range {
                    issue: Issue::get(r)?,
                    offset: r.u64()?,
                    length: r.u64()?,
                },
                2 => Detail::Candidate { snapshot: id(r)? },
                _ => return Err(BAD_MESSAGE),
            });
        }
        page.validate()?;
        Ok(page)
    }
}
codec!(Page);

#[cfg(test)]
mod tests;
