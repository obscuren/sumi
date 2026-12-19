//! Kura management and directory history. All requests are handle-free.
//! PREPARE is private to privd. The client may only consume its exact
//! prepared request on the approved channel.
use crate::{
    BAD_MESSAGE, NAME_MAX, OK, Status,
    header::{Body, Header, Reader, Writer, codec},
    path,
};
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
/// A wire tag enum and its decoder. Unknown values are malformed.
macro_rules! tags {
    ($(#[$meta:meta])* $name:ident {
        $($(#[$vmeta:meta])* $variant:ident = $value:literal),+ $(,)?
    }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u8)]
        pub enum $name { $($(#[$vmeta])* $variant = $value),+ }

        impl $name {
            pub(super) fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
                match r.u8()? {
                    $($value => Ok(Self::$variant),)+
                    _ => Err(BAD_MESSAGE),
                }
            }
        }
    };
}
pub mod alert;
pub mod integrity;
pub mod notice;
mod op;
mod page;
pub mod recovery;
pub mod rescue;
pub mod system;
pub use alert::{ALERT, Alert, Wait, Wake};
pub use notice::{NOTICE, Notice};
use op::OPS;
pub use op::{Control, Op};
pub use page::{Page, PoolState, REPORT_MAX, Row, VersionPage};
pub use system::{SYSTEMS_MAX, SystemCheck, SystemRow, SystemTrial, row_carries, system_name};
pub const MANAGE: u32 = 0x1120;
pub const PREPARE: u32 = 0x1121;
pub const VERSIONS: u32 = 0x1122;

pub const MAX: usize = 1024;
/// Version of every Stage 6 management request and row.
const MAINTENANCE_VERSION: u8 = 1;
pub type Id = [u8; 16];

/// Exclusive UTC midnight. Reject dates which cannot fit the disk clock.
pub fn cutoff(date: u64) -> Result<u64, Status> {
    if date == 0 {
        return Ok(u64::MAX);
    }
    let y = date / 10000;
    let m = date / 100 % 100;
    let d = date % 100;
    if !(1970..=2554).contains(&y) || !(1..=12).contains(&m) || d == 0 {
        return Err(BAD_MESSAGE);
    }
    let month = |y: u64, m: u64| match m {
        2 if y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400)) => 29u64,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if d > month(y, m) {
        return Err(BAD_MESSAGE);
    }
    let days = (1970..y).map(|year| 337 + month(year, 2)).sum::<u64>()
        + (1..m).map(|mo| month(y, mo)).sum::<u64>()
        + d
        - 1;
    days.checked_mul(86_400_000_000_000).ok_or(BAD_MESSAGE)
}
pub fn parse_date(text: &str) -> Result<u64, Status> {
    let b = text.as_bytes();
    if b.len() != 10
        || b.iter().enumerate().any(|(i, &c)| {
            if i == 4 || i == 7 {
                c != b'-'
            } else {
                !c.is_ascii_digit()
            }
        })
    {
        return Err(BAD_MESSAGE);
    }
    let date = text.replace('-', "").parse().map_err(|_| BAD_MESSAGE)?;
    if date == 0 {
        return Err(BAD_MESSAGE);
    }
    cutoff(date)?;
    Ok(date)
}
pub fn clean_path(path: &str) -> bool {
    path.len() <= 160
        && path.strip_prefix('/').is_some_and(|s| {
            s.split('/').all(|c| {
                !matches!(c, "" | "." | ".." | ".versions")
                    && c.trim() == c
                    && c.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b" ._-+".contains(&b))
            })
        })
}
#[derive(Clone, Debug)]
pub struct Preview(pub String);
impl<'a> Body<'a> for Preview {
    const ORDINAL: u32 = PREPARE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str16(&self.0, 672)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let s = r.str16(672)?;
        if h.status != OK || s.is_empty() || s.chars().any(|c| c.is_control()) {
            return Err(BAD_MESSAGE);
        }
        Ok(Self(s.into()))
    }
}
codec!(Preview);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub op: Op,
    pub volume: String,
    pub label: String,
    pub value: u64,
    pub warning: u64,
    pub revision: u64,
    pub nonce: u64,
    pub cursor: u64,
}
fn component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
impl Request {
    pub fn new(op: Op) -> Self {
        Self {
            op,
            volume: String::new(),
            label: String::new(),
            value: 0,
            warning: 0,
            revision: 0,
            nonce: 0,
            cursor: 0,
        }
    }
    pub fn id(&self) -> Id {
        let mut id = [0; 16];
        id[..8].copy_from_slice(&self.revision.to_le_bytes());
        id[8..].copy_from_slice(&self.nonce.to_le_bytes());
        id
    }
    pub fn validate(&self) -> Result<(), Status> {
        use Op::*;
        let vol = &self.volume;
        if (matches!(self.op, Clean | Purge) && (!clean_path(vol) || self.value != 0))
            || (self.op == Trim && (cutoff(self.value).is_err() || !vol.starts_with("home/")))
            || (!matches!(self.op, Clean | Purge)
                && !vol.is_empty()
                && (vol.len() > 64 || !vol.split('/').all(component)))
            || (!self.label.is_empty() && (self.op != Save || !component(&self.label)))
            || (self.warning != 0
                && (self.op != Quota || self.value != 0 && self.warning > self.value))
            || (matches!(self.op, Drop | Info) && self.value == 0)
            || (matches!(
                self.op,
                Usage
                    | Volumes
                    | Points
                    | Save
                    | Create
                    | Remove
                    | PoolStatus
                    | Protection
                    | Health
                    | Systems
                    | SystemTry
                    | SystemKeep
                    | SystemDiscard
            ) && self.value != 0)
            || (matches!(
                self.op,
                Create | Limit | Reserve | Remove | Quota | Copies | Protect | Protection
            ) && vol.is_empty())
            || (matches!(
                self.op,
                Volumes
                    | PoolStatus
                    | Check
                    | Scrub
                    | Health
                    | Systems
                    | SystemKeep
                    | SystemDiscard
            ) && !vol.is_empty())
            || (self.op == SystemTry && !system_name(vol))
            || (self.op == Health && self.revision != 0)
            || (matches!(self.op, Scrub | Protect) && Control::try_from(self.value).is_err())
            || (self.op == Copies && !matches!(self.value, 1 | 2))
            || (self.op.changes() != (self.nonce != 0))
            || (self.cursor != 0 && !matches!(self.op, Volumes | Points))
            || ((self.cursor != 0 || self.op.changes()) && self.revision == 0)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
    pub fn description(&self) -> String {
        let name = if self.volume.is_empty() {
            "own"
        } else {
            &self.volume
        };
        match self.op {
            Op::Clean | Op::Trim => String::from("approved cleanup"),
            Op::Save => format!("save {name} {}", self.label),
            Op::Drop | Op::Info => format!("{} {name} #{}", self.op.verb(), self.value),
            Op::Quota => format!("quota {name} {} bytes warning {}", self.value, self.warning),
            Op::Limit | Op::Reserve => format!("{} {name} {} bytes", self.op.verb(), self.value),
            Op::PoolStatus => String::from("read pool status"),
            Op::Check if self.value == 0 => String::from("check pool without repairs"),
            Op::Check => String::from("read pool check progress"),
            Op::Copies => format!("set copies={} for new data in {name}", self.value),
            Op::Protection => format!("preview protection for {name}"),
            Op::Health => String::from("read public pool state"),
            Op::Systems => String::from("list systems"),
            Op::SystemTry => format!("try system {name} once at the next start"),
            Op::SystemKeep => String::from("keep the started trial as the default system"),
            Op::SystemDiscard => String::from("discard the trial system"),
            Op::Scrub | Op::Protect => {
                let Ok(control) = Control::try_from(self.value) else {
                    return String::from("invalid control");
                };
                let action = control.verb();
                if self.op == Op::Scrub {
                    format!("{action} pool scrub")
                } else {
                    format!("{action} protection conversion for {name}")
                }
            }
            _ => format!("{} {name}", self.op.verb()),
        }
    }
    /// Exact ASCII representation for privd. Empty tokens use an empty field.
    pub fn target(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{}",
            self.op.verb(),
            self.volume,
            self.label,
            self.value,
            self.warning,
            self.revision,
            self.nonce,
            self.cursor
        )
    }
    pub fn from_target(action: &str, s: &str) -> Result<Self, Status> {
        if s.len() > crate::privilege::TARGET_MAX {
            return Err(BAD_MESSAGE);
        }
        let parts: Vec<_> = s.split(':').take(9).collect();
        let [verb, volume, label, value, warning, revision, nonce, cursor] = parts.as_slice()
        else {
            return Err(BAD_MESSAGE);
        };
        // A public request is never a privd target.
        let op = OPS
            .into_iter()
            .find(|o| o.verb() == *verb && o.action() == action && !o.public())
            .ok_or(BAD_MESSAGE)?;
        let number = |x: &str| x.parse::<u64>().map_err(|_| BAD_MESSAGE);
        let q = Self {
            op,
            volume: volume.to_string(),
            label: label.to_string(),
            value: number(value)?,
            warning: number(warning)?,
            revision: number(revision)?,
            nonce: number(nonce)?,
            cursor: number(cursor)?,
        };
        q.validate()?;
        if q.target() != s {
            return Err(BAD_MESSAGE);
        }
        Ok(q)
    }
}
impl<'a> Body<'a> for Request {
    const ORDINAL: u32 = MANAGE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.validate()?;
        w.u8(self.op as u8)?;
        if self.op.versioned() {
            w.u8(MAINTENANCE_VERSION)?;
        }
        w.str8(&self.volume, 160)?;
        w.str8(&self.label, 64)?;
        for n in [
            self.value,
            self.warning,
            self.revision,
            self.nonce,
            self.cursor,
        ] {
            w.u64(n)?;
        }
        Ok(())
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let op = *OPS.get(usize::from(r.u8()?)).ok_or(BAD_MESSAGE)?;
        if op.versioned() && r.u8()? != MAINTENANCE_VERSION {
            return Err(BAD_MESSAGE);
        }
        let q = Self {
            op,
            volume: r.str8(160)?.into(),
            label: r.str8(64)?.into(),
            value: r.u64()?,
            warning: r.u64()?,
            revision: r.u64()?,
            nonce: r.u64()?,
            cursor: r.u64()?,
        };
        q.validate()?;
        Ok(q)
    }
}
codec!(Request);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Prepare {
    pub uid: u32,
    pub app: u64,
    pub pid: u64,
    pub request: Request,
}
impl<'a> Body<'a> for Prepare {
    const ORDINAL: u32 = PREPARE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.app == 0 || self.pid == 0 || self.request.op.public() {
            return Err(BAD_MESSAGE);
        }
        w.u32(self.uid)?;
        w.u64(self.app)?;
        w.u64(self.pid)?;
        self.request.write(w)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let p = Self {
            uid: r.u32()?,
            app: r.u64()?,
            pid: r.u64()?,
            request: Request::read(h, r)?,
        };
        if p.app == 0 || p.pid == 0 || p.request.op.public() {
            return Err(BAD_MESSAGE);
        }
        Ok(p)
    }
}
codec!(Prepare);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Versions {
    pub name: String,
    pub cursor: u64,
}
impl<'a> Body<'a> for Versions {
    const ORDINAL: u32 = VERSIONS;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        path::check_name(&self.name).map_err(|_| BAD_MESSAGE)?;
        w.str8(&self.name, NAME_MAX)?;
        w.u64(self.cursor)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let name = r.str8(NAME_MAX)?;
        path::check_name(name).map_err(|_| BAD_MESSAGE)?;
        Ok(Self {
            name: name.into(),
            cursor: r.u64()?,
        })
    }
}
codec!(Versions);

fn id(r: &mut Reader<'_>) -> Result<Id, Status> {
    r.take(16)?.try_into().map_err(|_| BAD_MESSAGE)
}

#[cfg(test)]
mod tests;
