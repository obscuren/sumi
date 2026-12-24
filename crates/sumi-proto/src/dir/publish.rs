//! Atomic publication of small documents. Compare both identity and bytes
//! against what the trusted picker saw. Never implement this as a caller-side
//! stat followed by an unconditional rename.
use super::*;
pub const PUBLISH: u32 = 12;
/// Larger requests use sequential Part messages on a dedicated connection: a Publish on its
/// directory's, a file::Replace on its file's.
pub const LIMIT: usize = 96 * 1024;
pub const MAX_REQUEST: usize = 2 * LIMIT + 512;
pub const STAGE: u32 = 13;
pub const CHUNK: usize = 48 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part<'a> {
    pub token: u64,
    pub offset: u32,
    pub total: u32,
    pub data: &'a [u8],
}
impl Part<'_> {
    fn check(&self) -> Result<(), Status> {
        let total = self.total as usize;
        let offset = self.offset as usize;
        if self.token == 0
            || total > MAX_REQUEST
            || total <= sumi_abi::MSG_MAX_BYTES
            || offset >= total
            || !offset.is_multiple_of(CHUNK)
            || self.data.len() != CHUNK.min(total - offset)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
}
impl<'a> Body<'a> for Part<'a> {
    const ORDINAL: u32 = STAGE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u64(self.token)?;
        w.u32(self.offset)?;
        w.u32(self.total)?;
        w.blob(self.data, CHUNK)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != crate::OK {
            return Err(BAD_MESSAGE);
        }
        let p = Self {
            token: r.u64()?,
            offset: r.u32()?,
            total: r.u32()?,
            data: r.blob(CHUNK)?,
        };
        p.check()?;
        Ok(p)
    }
}
codec!(Part<'a>);
/// Hold at most one stream for a connection. A broken stream is discarded.
/// The file service owns the connection and limits aggregate storage.
#[derive(Default)]
pub struct Assembly {
    token: u64,
    total: u32,
    bytes: Vec<u8>,
}
impl Assembly {
    pub fn push(&mut self, part: Part<'_>) -> Result<Option<Vec<u8>>, Status> {
        let mut pending = core::mem::take(self);
        part.check()?;
        if part.offset == 0 {
            if pending.token != 0 {
                return Err(BAD_MESSAGE);
            }
            pending
                .bytes
                .try_reserve_exact(part.total as usize)
                .map_err(|_| crate::NO_SPACE)?;
            pending.total = part.total;
            pending.token = part.token;
        }
        if part.token != pending.token
            || part.total != pending.total
            || part.offset as usize != pending.bytes.len()
        {
            return Err(BAD_MESSAGE);
        }
        pending.bytes.extend_from_slice(part.data);
        if pending.bytes.len() == pending.total as usize {
            return Ok(Some(pending.bytes));
        }
        *self = pending;
        Ok(None)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prior<'a> {
    pub service: u64,
    pub file: u64,
    pub mtime_ns: u64,
    pub bytes: &'a [u8],
}
// Publish and file::Replace send a version in the same form.
impl<'a> Prior<'a> {
    fn check(&self) -> Result<(), Status> {
        if self.file == 0 || self.service == 0 || self.bytes.len() > LIMIT {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
    pub(crate) fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u64(self.service)?;
        w.u64(self.file)?;
        w.u64(self.mtime_ns)?;
        w.blob(self.bytes, LIMIT)
    }
    pub(crate) fn read(r: &mut Reader<'a>) -> Result<Self, Status> {
        let p = Self {
            service: r.u64()?,
            file: r.u64()?,
            mtime_ns: r.u64()?,
            bytes: r.blob(LIMIT)?,
        };
        p.check()?;
        Ok(p)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Publish<'a> {
    pub name: &'a str,
    /// None requires absence. Replacing an existing object requires explicit
    /// confirmation by the picker and an exact version from this directory.
    pub prior: Option<Prior<'a>>,
    pub bytes: &'a [u8],
}
impl Publish<'_> {
    pub fn check(&self) -> Result<(), Status> {
        if self.name.contains('/')
            || self.name.is_empty()
            || self.name.len() > NAME_MAX
            || self.bytes.len() > LIMIT
            || self.prior.is_some_and(|p| p.check().is_err())
        {
            return Err(BAD_MESSAGE);
        }
        path::check_nonempty(self.name, false).map_err(|_| BAD_MESSAGE)?;
        Ok(())
    }
}
impl<'a> Body<'a> for Publish<'a> {
    const ORDINAL: u32 = PUBLISH;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.str8(self.name, NAME_MAX)?;
        w.bool(self.prior.is_some())?;
        if let Some(p) = self.prior {
            p.write(w)?;
        }
        w.blob(self.bytes, LIMIT)
    }
    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let name = r.str8(NAME_MAX)?;
        let prior = if r.bool()? {
            Some(Prior::read(r)?)
        } else {
            None
        };
        let q = Self {
            name,
            prior,
            bytes: r.blob(LIMIT)?,
        };
        q.check()?;
        Ok(q)
    }
}
codec!(Publish<'a>);
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage_cannot_skip_repeat_or_mix() {
        let mut a = Assembly::default();
        let data = alloc::vec![9;CHUNK];
        let first = Part {
            token: 1,
            offset: 0,
            total: (CHUNK * 2) as u32,
            data: &data,
        };
        let last = Part {
            offset: CHUNK as u32,
            ..first
        };
        assert!(a.push(last).is_err());
        for bad in [
            first,
            Part { token: 2, ..last },
            Part { total: 1, ..last },
            Part { data: &[], ..last },
        ] {
            assert_eq!(a.push(first), Ok(None));
            assert!(a.push(bad).is_err());
            assert!(a.push(last).is_err());
        }
        let mut buf = alloc::vec![0;sumi_abi::MSG_MAX_BYTES];
        let n = first.encode(&mut buf).unwrap();
        assert!(Part::decode(&buf[..n - 1]).is_err());
        assert_eq!(a.push(Part::decode(&buf[..n]).unwrap()), Ok(None));
        assert_eq!(a.push(last).unwrap().unwrap(), data.repeat(2));
        assert!(a.push(last).is_err())
    }
    #[test]
    fn publish_is_bounded_and_names_exactly_one_child() {
        let mut buf = alloc::vec![0;MAX_REQUEST];
        let data = alloc::vec![8;LIMIT];
        let q = Publish {
            name: "draft.txt",
            prior: Some(Prior {
                service: 3,
                file: 4,
                mtime_ns: 0,
                bytes: &data,
            }),
            bytes: &data,
        };
        let n = q.encode(&mut buf).unwrap();
        assert_eq!(Publish::decode(&buf[..n]), Ok(q));
        for len in [0, 16, 30, n - 1, n + 1] {
            assert!(Publish::decode(&buf[..len]).is_err());
        }
        for name in ["", "..", "/abs", "a/b", "a\0b"] {
            assert!(Publish { name, ..q }.encode(&mut buf).is_err());
        }
        assert!(
            Publish {
                bytes: &alloc::vec![0;LIMIT+1],
                ..q
            }
            .encode(&mut buf)
            .is_err()
        );
    }
}
