//! Same-process, two-connection copy. The client chooses a nonzero token
//! to pair requests. The server binds it to the kernel sender and both
//! still-open connections. No object IDs are accepted over the wire.
use super::*;
use crate::{OK, from_error};

/// Public availability awaits Stage 5 F's quota admission checks.
pub const ENABLED: bool = false;
/// Register a readable regular file on its connection.
pub const CLONE_SOURCE: u32 = 0x19;
/// Publish a fresh name on a writable directory connection.
pub const CLONE: u32 = 14;
/// An invisible batch committed. Repeat the identical directory request.
pub const MORE: Status = from_error(sumi_abi::Error::ShouldWait);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub token: u64,
}

impl Body<'_> for Source {
    const ORDINAL: u32 = CLONE_SOURCE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.token == 0 {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.token)
    }
    fn read(h: &Header, r: &mut Reader<'_>) -> Result<Self, Status> {
        let token = r.u64()?;
        if h.status != OK || token == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { token })
    }
}
codec!(Source);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloneTo<'a> {
    pub token: u64,
    pub mode: u16,
    pub name: &'a str,
}
impl CloneTo<'_> {
    fn check(&self) -> Result<(), Status> {
        if self.token == 0
            || self.mode & !CREATE_MODE_BITS != 0
            || path::check_name(self.name).is_err()
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
}
impl<'a> Body<'a> for CloneTo<'a> {
    const ORDINAL: u32 = CLONE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u64(self.token)?;
        w.u16(self.mode)?;
        w.str16(self.name, NAME_MAX)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let m = Self {
            token: r.u64()?,
            mode: r.u16()?,
            name: r.str16(NAME_MAX)?,
        };
        m.check()?;
        Ok(m)
    }
}
codec!(CloneTo<'a>);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clone_checks_both_messages() {
        let mut b = [0; 512];
        let s = Source { token: 1 };
        let n = s.encode(&mut b).unwrap();
        assert_eq!(Source::decode(&b[..n]), Ok(s));
        assert_eq!(Source::decode(&b[..n + 1]), Err(BAD_MESSAGE));
        b[HEADER_LEN] = 0;
        assert_eq!(Source::decode(&b[..n]), Err(BAD_MESSAGE));
        let m = CloneTo {
            token: 9,
            mode: 0o640,
            name: "fresh",
        };
        let n = m.encode(&mut b).unwrap();
        assert_eq!(CloneTo::decode(&b[..n]), Ok(m));
        for i in 0..n {
            assert_eq!(CloneTo::decode(&b[..i]), Err(BAD_MESSAGE));
        }
        for i in [4, 8, 12, HEADER_LEN + 9, n - 1] {
            let mut bad = b;
            bad[i] = 0xff;
            assert_eq!(CloneTo::decode(&bad[..n]), Err(BAD_MESSAGE));
        }
        for name in ["", ".", "..", "a/b", "/absolute", "a\0"] {
            assert_eq!(CloneTo { name, ..m }.encode(&mut b), Err(BAD_MESSAGE));
        }
        assert_eq!(
            CloneTo { mode: 0o1000, ..m }.encode(&mut b),
            Err(BAD_MESSAGE)
        );
    }
}
