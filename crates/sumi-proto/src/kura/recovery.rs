//! Scoped recovery on one authenticated live directory connection.
use super::*;
pub const BROWSE: u32 = 0x1125;
pub const WIRE: usize = 24576;
pub const CHUNK: usize = 16384;
pub const HISTORY: u8 = 1;
pub const SELECT: u8 = 2;
pub const READ: u8 = 3;
pub const LIST: u8 = 4;
pub const RELEASE: u8 = 5;
pub const STAT: u8 = 6;
pub fn relative(s: &str) -> Result<(), Status> {
    if path::check_nonempty(s, false)
        .map_err(|_| BAD_MESSAGE)?
        .any(|k| k == ".versions")
    {
        return Err(BAD_MESSAGE);
    }
    Ok(())
}
#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct Browse {
    pub action: u8,
    pub path: String,
    pub id: [u8; 16],
    pub child: String,
    pub current: bool,
    pub cursor: u64,
}
impl Browse {
    pub fn history(s: &str) -> Self {
        Self {
            action: HISTORY,
            path: s.into(),
            ..Self::default()
        }
    }
    pub fn validate(&self) -> Result<(), Status> {
        relative(&self.path)?;
        if !self.child.is_empty() {
            relative(&self.child)?;
        }
        if self.path.len() + self.child.len() + usize::from(!self.child.is_empty())
            > crate::PATH_MAX
            || (self.id == [0; 16]) != (self.action == HISTORY)
            || !(HISTORY..=STAT).contains(&self.action)
            || (matches!(self.action, HISTORY | SELECT | RELEASE)
                && (!self.child.is_empty() || self.current))
            || (matches!(self.action, SELECT | RELEASE | STAT) && self.cursor != 0)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
}
impl<'a> Body<'a> for Browse {
    const ORDINAL: u32 = BROWSE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.validate()?;
        w.u8(1)?;
        w.u8(self.action)?;
        w.str16(&self.path, crate::PATH_MAX)?;
        w.bytes(&self.id)?;
        w.str16(&self.child, crate::PATH_MAX)?;
        w.bool(self.current)?;
        w.u64(self.cursor)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK || r.u8()? != 1 {
            return Err(BAD_MESSAGE);
        }
        let q = Self {
            action: r.u8()?,
            path: r.str16(crate::PATH_MAX)?.into(),
            id: id(r)?,
            child: r.str16(crate::PATH_MAX)?.into(),
            current: r.bool()?,
            cursor: r.u64()?,
        };
        q.validate()?;
        Ok(q)
    }
}
codec!(Browse);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub struct Item {
    pub directory: bool,
    pub identity: [u8; 16],
    pub size: u64,
    pub mtime: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}
impl Item {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.bool(self.directory)?;
        w.bytes(&self.identity)?;
        w.u64(self.size)?;
        w.u64(self.mtime)?;
        w.u32(self.mode)?;
        w.u32(self.uid)?;
        w.u32(self.gid)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        Ok(Self {
            directory: r.bool()?,
            identity: id(r)?,
            size: r.u64()?,
            mtime: r.u64()?,
            mode: r.u32()?,
            uid: r.u32()?,
            gid: r.u32()?,
        })
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct Member {
    pub id: [u8; 16],
    pub number: u64,
    pub cut: u64,
    pub kind: u8,
    pub time: Option<u64>,
    pub label: String,
    pub gap: bool,
    pub item: Item,
}
#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct Found {
    pub revision: u64,
    pub next: u64,
    pub live: Option<Item>,
    pub saved: Option<Member>,
    pub entries: Vec<(String, Item)>,
    pub data: Vec<u8>,
}
impl<'a> Body<'a> for Found {
    const ORDINAL: u32 = BROWSE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(1)?;
        w.u64(self.revision)?;
        w.u64(self.next)?;
        w.bool(self.live.is_some())?;
        if let Some(item) = &self.live {
            item.put(w)?;
        }
        w.bool(self.saved.is_some())?;
        if let Some(s) = &self.saved {
            if s.id == [0; 16] || !(1..=3).contains(&s.kind) {
                return Err(BAD_MESSAGE);
            }
            w.bytes(&s.id)?;
            w.u64(s.number)?;
            w.u64(s.cut)?;
            w.u8(s.kind)?;
            w.bool(s.time.is_some())?;
            if let Some(t) = s.time {
                w.u64(t)?;
            }
            w.str8(&s.label, 128)?;
            w.bool(s.gap)?;
            s.item.put(w)?;
        }
        if self.entries.len() > 192 {
            return Err(BAD_MESSAGE);
        }
        w.u8(self.entries.len() as u8)?;
        for (name, item) in &self.entries {
            path::check_name(name).map_err(|_| BAD_MESSAGE)?;
            w.str8(name, NAME_MAX)?;
            item.put(w)?;
        }
        w.blob(&self.data, CHUNK)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK || r.u8()? != 1 {
            return Err(BAD_MESSAGE);
        }
        let revision = r.u64()?;
        let next = r.u64()?;
        let live = if r.bool()? { Some(Item::get(r)?) } else { None };
        let saved = if r.bool()? {
            let id = id(r)?;
            let number = r.u64()?;
            let cut = r.u64()?;
            let kind = r.u8()?;
            if id == [0; 16] || !(1..=3).contains(&kind) {
                return Err(BAD_MESSAGE);
            }
            let time = if r.bool()? { Some(r.u64()?) } else { None };
            Some(Member {
                id,
                number,
                cut,
                kind,
                time,
                label: r.str8(128)?.into(),
                gap: r.bool()?,
                item: Item::get(r)?,
            })
        } else {
            None
        };
        let n = r.u8()?;
        if n > 192 {
            return Err(BAD_MESSAGE);
        }
        let mut entries = Vec::new();
        for _ in 0..n {
            let name = r.str8(NAME_MAX)?;
            path::check_name(name).map_err(|_| BAD_MESSAGE)?;
            entries.push((name.into(), Item::get(r)?));
        }
        Ok(Self {
            revision,
            next,
            live,
            saved,
            entries,
            data: r.blob(CHUNK)?.to_vec(),
        })
    }
}
codec!(Found);
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_frames_are_scoped_versioned_and_bounded() {
        let mut buf = alloc::vec![0;WIRE];
        assert_ne!(BROWSE, crate::dir::watch::WATCH);
        let mut q = Browse::history("old/leaf");
        let n = q.encode(&mut buf).unwrap();
        for i in 0..n {
            assert!(Browse::decode(&buf[..i]).is_err())
        }
        assert_eq!(Browse::decode(&buf[..n]).unwrap(), q);
        assert!(Browse::decode(&buf[..=n]).is_err());
        buf[crate::header::HEADER_LEN] += 1;
        assert!(Browse::decode(&buf[..n]).is_err());
        q.id = [9; 16];
        assert!(q.encode(&mut buf).is_err());
        q.action = SELECT;
        q.child = "../x".into();
        assert!(q.encode(&mut buf).is_err());
        let mut row = Found {
            saved: Some(Member {
                id: [9; 16],
                kind: 1,
                time: Some(0),
                ..Member::default()
            }),
            ..Found::default()
        };
        let n = row.encode(&mut buf).unwrap();
        assert_eq!(Found::decode(&buf[..n]).unwrap(), row);
        for i in 0..n {
            assert!(Found::decode(&buf[..i]).is_err())
        }
        row.data = alloc::vec![0;CHUNK+1];
        assert!(row.encode(&mut buf).is_err());
    }
}
