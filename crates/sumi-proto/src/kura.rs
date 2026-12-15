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
pub mod recovery;
pub const MANAGE: u32 = 0x1120;
pub const PREPARE: u32 = 0x1121;
pub const VERSIONS: u32 = 0x1122;

/// On a stamped personal /home connection only. A zero ID fetches
/// the oldest outstanding notice. A nonzero ID acknowledges just that row.
pub const NOTICE: u32 = 0x1123;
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
            _ => None,
        }
    }
}
impl<'a> Body<'a> for Notice {
    const ORDINAL: u32 = NOTICE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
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
        if n.detail.chars().any(|c| c.is_control())
            || (n.kind == 0 && (n.number != 0 || n.utc != 0 || !n.detail.is_empty()))
            || (n.kind != 0 && (n.id == 0 || n.summary().is_none()))
        {
            return Err(BAD_MESSAGE);
        }
        Ok(n)
    }
}
codec!(Notice);

pub const MAX: usize = 1024;
pub type Id = [u8; 16];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Op {
    Usage,
    Volumes,
    Points,
    Info,
    Save,
    Drop,
    Quota,
    Create,
    Limit,
    Reserve,
    Remove,
    Clean,
    Trim,
    Purge,
}
impl Op {
    pub fn action(self) -> &'static str {
        match self {
            Self::Usage | Self::Volumes => "kura.usage",
            Self::Save | Self::Drop | Self::Points | Self::Info => "kura.snap",
            Self::Quota => "kura.quota",
            Self::Clean | Self::Trim => "kura.clean",
            Self::Purge => "kura.purge",
            _ => "kura.volume",
        }
    }
    pub fn changes(self) -> bool {
        !matches!(
            self,
            Self::Usage | Self::Volumes | Self::Points | Self::Info
        )
    }
    fn verb(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Volumes => "volumes",
            Self::Points => "list",
            Self::Info => "info",
            Self::Save => "save",
            Self::Drop => "drop",
            Self::Quota => "quota",
            Self::Create => "create",
            Self::Limit => "limit",
            Self::Reserve => "reserve",
            Self::Remove => "remove",
            Self::Clean => "clean",
            Self::Trim => "trim",
            Self::Purge => "purge",
        }
    }
}
const OPS: [Op; 14] = [
    Op::Usage,
    Op::Volumes,
    Op::Points,
    Op::Info,
    Op::Save,
    Op::Drop,
    Op::Quota,
    Op::Create,
    Op::Limit,
    Op::Reserve,
    Op::Remove,
    Op::Clean,
    Op::Trim,
    Op::Purge,
];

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
            || (matches!(self.op, Usage | Volumes | Points | Save | Create | Remove)
                && self.value != 0)
            || (matches!(self.op, Create | Limit | Reserve | Remove | Quota) && vol.is_empty())
            || (self.op == Volumes && !vol.is_empty())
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
        let op = OPS
            .into_iter()
            .find(|o| o.verb() == *verb && o.action() == action)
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
        let q = Self {
            op: *OPS.get(usize::from(r.u8()?)).ok_or(BAD_MESSAGE)?,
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
        if self.app == 0 || self.pid == 0 {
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
        if p.app == 0 || p.pid == 0 {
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Row {
    End,
    Volume {
        name: String,
        uuid: Id,
        logical: u64,
        live: u64,
        history: u64,
        automatic: u64,
        charged: u64,
        limit: u64,
        warning: u64,
        reserve: u64,
        jobs: u64,
        total: u64,
        free: u64,
        pending: u64,
        system: u64,
    },
    Point {
        name: String,
        guid: Id,
        number: u64,
        kind: u8,
        cut: u64,
        holds: u32,
        unique: u64,
        removed: bool,
        trace: String,
    },
    Applied {
        id: Id,
        commit: u64,
    },
    Version {
        name: String,
        guid: Id,
        number: u64,
        identity: Id,
        size: u64,
        mtime: u64,
        ctime: u64,
    },
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Page {
    pub revision: u64,
    pub next: u64,
    pub row: Row,
}
fn id(r: &mut Reader<'_>) -> Result<Id, Status> {
    r.take(16)?.try_into().map_err(|_| BAD_MESSAGE)
}
impl<'a> Body<'a> for Page {
    const ORDINAL: u32 = MANAGE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.revision)?;
        w.u64(self.next)?;
        match &self.row {
            Row::End => w.u8(0),
            Row::Volume {
                name,
                uuid,
                logical,
                live,
                history,
                automatic,
                charged,
                limit,
                warning,
                reserve,
                jobs,
                total,
                free,
                pending,
                system,
            } => {
                w.u8(1)?;
                w.str8(name, 64)?;
                w.bytes(uuid)?;
                for n in [
                    logical, live, history, automatic, charged, limit, warning, reserve, jobs,
                    total, free, pending, system,
                ] {
                    w.u64(*n)?;
                }
                Ok(())
            }
            Row::Point {
                name,
                guid,
                number,
                kind,
                cut,
                holds,
                unique,
                removed,
                trace,
            } => {
                w.u8(2)?;
                w.str8(name, 128)?;
                w.bytes(guid)?;
                w.u64(*number)?;
                w.u8(*kind)?;
                w.u64(*cut)?;
                w.u32(*holds)?;
                w.u64(*unique)?;
                w.bool(*removed)?;
                w.str8(trace, 160)
            }
            Row::Applied { id, commit } => {
                w.u8(3)?;
                w.bytes(id)?;
                w.u64(*commit)
            }
            Row::Version {
                name,
                guid,
                number,
                identity,
                size,
                mtime,
                ctime,
            } => {
                w.u8(4)?;
                w.str8(name, 128)?;
                w.bytes(guid)?;
                w.u64(*number)?;
                w.bytes(identity)?;
                w.u64(*size)?;
                w.u64(*mtime)?;
                w.u64(*ctime)
            }
        }
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let revision = r.u64()?;
        let next = r.u64()?;
        let row = match r.u8()? {
            0 => Row::End,
            1 => Row::Volume {
                name: r.str8(64)?.into(),
                uuid: id(r)?,
                logical: r.u64()?,
                live: r.u64()?,
                history: r.u64()?,
                automatic: r.u64()?,
                charged: r.u64()?,
                limit: r.u64()?,
                warning: r.u64()?,
                reserve: r.u64()?,
                jobs: r.u64()?,
                total: r.u64()?,
                free: r.u64()?,
                pending: r.u64()?,
                system: r.u64()?,
            },
            2 => Row::Point {
                name: r.str8(128)?.into(),
                guid: id(r)?,
                number: r.u64()?,
                kind: r.u8()?,
                cut: r.u64()?,
                holds: r.u32()?,
                unique: r.u64()?,
                removed: r.bool()?,
                trace: r.str8(160)?.into(),
            },
            3 => Row::Applied {
                id: id(r)?,
                commit: r.u64()?,
            },
            4 => Row::Version {
                name: r.str8(128)?.into(),
                guid: id(r)?,
                number: r.u64()?,
                identity: id(r)?,
                size: r.u64()?,
                mtime: r.u64()?,
                ctime: r.u64()?,
            },
            _ => return Err(BAD_MESSAGE),
        };
        Ok(Self {
            revision,
            next,
            row,
        })
    }
}
codec!(Page);
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionPage(pub Page);
impl<'a> Body<'a> for VersionPage {
    const ORDINAL: u32 = VERSIONS;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.0.write(w)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Self(Page::read(h, r)?))
    }
}
codec!(VersionPage);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn management_binding_and_truncation() {
        let mut q = Request::new(Op::Quota);
        q.volume = "home/test".into();
        q.value = 8192;
        q.warning = 4096;
        q.revision = 15;
        q.nonce = 101;
        assert_eq!(
            Request::from_target("kura.quota", &q.target()),
            Ok(q.clone())
        );
        assert!(Request::from_target("kura.snap", &q.target()).is_err());
        let mut b = [0; MAX];
        let n = q.encode(&mut b).unwrap();
        for end in 0..n {
            assert!(Request::decode(&b[..end]).is_err());
        }
        assert!(Request::decode(&b[..=n]).is_err());
        assert_eq!(Request::decode(&b[..n]), Ok(q.clone()));
        q.volume = "home/../etc".into();
        assert!(q.encode(&mut b).is_err());
        let r = Versions {
            name: "../x".into(),
            cursor: 0,
        };
        assert!(r.encode(&mut b).is_err());
    }
}
