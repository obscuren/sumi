//! Atomic publication of small documents. Compare both identity and bytes
//! against what the trusted picker saw. Never implement this as a caller-side
//! stat followed by an unconditional rename.
use super::*;
pub const PUBLISH: u32 = 12;
/// Two byte strings plus the destination and header fit in one message.
pub const LIMIT: usize = 30 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prior<'a> {
    pub service: u64,
    pub file: u64,
    pub mtime_ns: u64,
    pub bytes: &'a [u8],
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
            || self
                .prior
                .is_some_and(|p| p.file == 0 || p.service == 0 || p.bytes.len() > LIMIT)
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
            w.u64(p.service)?;
            w.u64(p.file)?;
            w.u64(p.mtime_ns)?;
            w.blob(p.bytes, LIMIT)?;
        }
        w.blob(self.bytes, LIMIT)
    }
    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let name = r.str8(NAME_MAX)?;
        let prior = if r.bool()? {
            Some(Prior {
                service: r.u64()?,
                file: r.u64()?,
                mtime_ns: r.u64()?,
                bytes: r.blob(LIMIT)?,
            })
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
    fn publish_is_bounded_and_names_exactly_one_child() {
        let mut buf = alloc::vec![0;sumi_abi::MSG_MAX_BYTES];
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
