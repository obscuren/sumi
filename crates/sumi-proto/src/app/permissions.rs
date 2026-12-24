//! Private per-session permission inspection and reset. The caller cannot
//! manufacture approvals. A place in the list is no authority, mutation uses both keys.
use super::{VERSION, consent::ALL};
use crate::{
    BAD_MESSAGE, Header, Status,
    header::{Reader, Writer},
};
pub const INSPECT: u32 = 0x1507;
pub const RECORD: u32 = 0x1508;
pub const SIZE: usize = 384;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub installation: [u8; 32],
    pub code: [u8; 32],
}
impl Identity {
    fn write(self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.installation == [0; 32] {
            return Err(BAD_MESSAGE);
        }
        w.bytes(&self.installation)?;
        w.bytes(&self.code)
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        let mut installation = [0; 32];
        let mut code = [0; 32];
        installation.copy_from_slice(r.take(32)?);
        code.copy_from_slice(r.take(32)?);
        if installation == [0; 32] {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { installation, code })
    }
}
/// Where an app is installed. The list has this order: the apps of `/applications` first,
/// and in each folder by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place<'a> {
    /// In `~/applications`, not in `/applications`.
    pub home: bool,
    /// The name of its bundle, such as `Edit.app`.
    pub directory: &'a str,
}
impl<'a> Place<'a> {
    fn check(self) -> Result<Self, Status> {
        if !self.directory.ends_with(".app")
            || self.directory.starts_with('.')
            || self.directory.contains(['/', '\\'])
            || self.directory.chars().any(char::is_control)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(self)
    }
    fn write(self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.bool(self.home)?;
        w.str8(self.directory, 255)
    }
    fn read(r: &mut Reader<'a>) -> Result<Self, Status> {
        let place = Self {
            home: r.bool()?,
            directory: r.str8(255)?,
        };
        place.check()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation<'a> {
    /// Asks for the first app after this place, which is that of the last app seen, and none
    /// at first. The answer is a `Record`, or `Stale` if there is none. Only apps that the
    /// desktop knows are found: a bundle that was just copied, or is broken, may be missing. One
    /// that stays where it is from the first request to the last is found, whatever else is
    /// added or removed.
    List(Option<Place<'a>>),
    /// Forgets the decisions about these rights and ends the live ones. It names the
    /// installation and never a place, so it cannot reach an app that came there later.
    Reset(Identity, u16),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Query<'a> {
    pub serial: u64,
    pub op: Operation<'a>,
}
fn write(w: &mut Writer<'_>, kind: u32, serial: u64) -> Result<(), Status> {
    if serial == 0 {
        return Err(BAD_MESSAGE);
    }
    w.header(&Header::new(kind))?;
    w.u16(VERSION)?;
    w.u64(serial)
}
fn read(r: &mut Reader<'_>, kind: u32) -> Result<u64, Status> {
    if r.header()? != Header::new(kind) || r.u16()? != VERSION {
        return Err(BAD_MESSAGE);
    }
    let s = r.u64()?;
    if s == 0 {
        return Err(BAD_MESSAGE);
    }
    Ok(s)
}
impl<'a> Query<'a> {
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        let mut w = Writer::new(b);
        write(&mut w, INSPECT, self.serial)?;
        match self.op {
            Operation::List(last) => {
                w.u16(0)?;
                w.bool(last.is_some())?;
                if let Some(last) = last {
                    last.write(&mut w)?;
                }
            }
            Operation::Reset(who, mask) if mask != 0 && mask & !ALL == 0 => {
                w.u16(mask)?;
                who.write(&mut w)?;
            }
            _ => return Err(BAD_MESSAGE),
        }
        Ok(w.len())
    }
    pub fn decode(b: &'a [u8]) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        let serial = read(&mut r, INSPECT)?;
        let op = match r.u16()? {
            0 if r.bool()? => Operation::List(Some(Place::read(&mut r)?)),
            0 => Operation::List(None),
            mask if mask & !ALL == 0 => Operation::Reset(Identity::read(&mut r)?, mask),
            _ => return Err(BAD_MESSAGE),
        };
        r.end()?;
        Ok(Self { serial, op })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record<'a> {
    pub serial: u64,
    pub identity: Identity,
    pub system: bool,
    pub directory: &'a str,
    pub allowed: u16,
    pub denied: u16,
    pub live: u16,
}
impl<'a> Record<'a> {
    pub fn place(&self) -> Place<'a> {
        Place {
            home: !self.system,
            directory: self.directory,
        }
    }
    fn check(self) -> Result<Self, Status> {
        if (self.allowed | self.denied | self.live) & !ALL != 0 || self.allowed & self.denied != 0 {
            return Err(BAD_MESSAGE);
        }
        self.place().check()?;
        Ok(self)
    }
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        self.check()?;
        let mut w = Writer::new(b);
        write(&mut w, RECORD, self.serial)?;
        self.identity.write(&mut w)?;
        w.u8(self.system as u8)?;
        w.str8(self.directory, 255)?;
        w.u16(self.allowed)?;
        w.u16(self.denied)?;
        w.u16(self.live)?;
        Ok(w.len())
    }
    pub fn decode(b: &'a [u8]) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        let serial = read(&mut r, RECORD)?;
        let out = Self {
            serial,
            identity: Identity::read(&mut r)?,
            system: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(BAD_MESSAGE),
            },
            directory: r.str8(255)?,
            allowed: r.u16()?,
            denied: r.u16()?,
            live: r.u16()?,
        };
        r.end()?;
        out.check()
    }
}

/// The application transfers one fresh reply channel. The broker binds
/// the request to its sender and consumes the gesture at the window server.
pub const REQUEST: u32 = 0x1509;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub rights: u16,
    pub epoch: u64,
    pub serial: u64,
}
impl Request {
    pub const SIZE: usize = 36;
    pub fn valid(self) -> bool {
        self.rights != 0 && self.rights & !ALL == 0 && self.epoch != 0 && self.serial != 0
    }
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        let mut w = Writer::new(b);
        w.header(&Header::new(REQUEST))?;
        w.u16(VERSION)?;
        w.u16(self.rights)?;
        w.u64(self.epoch)?;
        w.u64(self.serial)?;
        Ok(w.len())
    }
    pub fn decode(b: &[u8], handles: usize) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        if handles != 1 || r.header()? != Header::new(REQUEST) || r.u16()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let q = Self {
            rights: r.u16()?,
            epoch: r.u64()?,
            serial: r.u64()?,
        };
        r.end()?;
        if !q.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: Identity = Identity {
        installation: [3; 32],
        code: [4; 32],
    };
    #[test]
    fn private_mutation_requires_both_keys_and_known_scope() {
        let mut b = [0; SIZE];
        let long = alloc::format!("{}.app", "x".repeat(251));
        let after = |home, directory| Operation::List(Some(Place { home, directory }));
        for op in [
            Operation::List(None),
            after(false, "Snow.app"),
            after(true, &long),
            Operation::Reset(ID, ALL),
        ] {
            let q = Query { serial: 2, op };
            let n = q.encode(&mut b).unwrap();
            assert_eq!(Query::decode(&b[..n]), Ok(q));
            for i in 0..n {
                assert!(Query::decode(&b[..i]).is_err());
            }
            assert!(Query::decode(&b[..n + 1]).is_err());
        }
        for mask in [0, ALL + 1] {
            assert!(
                Query {
                    serial: 1,
                    op: Operation::Reset(ID, mask)
                }
                .encode(&mut b)
                .is_err()
            );
        }
        for directory in ["", ".app", "Snow", "../Snow.app", "a/b.app", "a\n.app"] {
            let op = after(false, directory);
            assert!(Query { serial: 1, op }.encode(&mut b).is_err());
        }
    }
    #[test]
    fn canonical_record_includes_live_and_saved_rights() {
        let mut b = [0; SIZE];
        let r = Record {
            serial: 1,
            identity: ID,
            system: true,
            directory: "Snow.app",
            allowed: 1,
            denied: 2,
            live: 5,
        };
        let n = r.encode(&mut b).unwrap();
        assert_eq!(Record::decode(&b[..n]), Ok(r));
        assert!(Record { allowed: 3, ..r }.encode(&mut b).is_err());
        assert!(
            Record {
                directory: "../Snow.app",
                ..r
            }
            .encode(&mut b)
            .is_err()
        );
    }
}
