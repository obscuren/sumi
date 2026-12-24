//! Private per-login issuer messages. A serial is local to this channel.
//! The kernel stamp and the inherited issuer endpoint are both required.
use super::{Intent, VERSION};
use crate::{
    BAD_MESSAGE, Header, Status,
    header::{Reader, Writer},
};
pub const OPEN: u32 = 0x1504;
pub const ANSWER: u32 = 0x1505;
pub const SIZE: usize = 304;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open<'a> {
    pub serial: u64,
    pub target: u64,
    pub directory: &'a str,
    pub intent: Intent,
}
impl<'a> Open<'a> {
    fn check(self) -> Result<Self, Status> {
        let s = self.directory;
        if self.serial == 0
            || s.len() > 255
            || s.starts_with('.')
            || !s.ends_with(".app")
            || s.contains(['/', '\\'])
            || s.chars().any(char::is_control)
            || !matches!(
                self.intent,
                Intent::Launch | Intent::Login | Intent::Reopen | Intent::Quit
            )
        {
            return Err(BAD_MESSAGE);
        }
        Ok(self)
    }
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        self.check()?;
        let mut w = Writer::new(b);
        w.header(&Header::new(OPEN))?;
        w.u16(VERSION)?;
        w.u16(self.intent as u16)?;
        w.u64(self.serial)?;
        w.u64(self.target)?;
        w.str8(self.directory, 255)?;
        Ok(w.len())
    }
    /// `handles` came with it, which must be none. A file is opened with a message of its own.
    pub fn decode(b: &'a [u8], handles: usize) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        if handles != 0 || r.header()? != Header::new(OPEN) || r.u16()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let req = Self {
            intent: Intent::parse(r.u16()?)?,
            serial: r.u64()?,
            target: r.u64()?,
            directory: r.str8(255)?,
        }
        .check()?;
        r.end()?;
        Ok(req)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ResultCode {
    Handled = 1,
    Unsupported,
    Cancelled,
    Failed,
    Expired,
    Lost,
    Uncertain,
    Denied,
    Busy,
    Ambiguous,
    Stale,
    Reset,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub serial: u64,
    pub instance: u64,
    pub result: ResultCode,
}
impl Answer {
    fn check(self) -> Result<Self, Status> {
        if self.serial == 0
            || self.instance == 0 && self.result == ResultCode::Handled
            || self.instance != 0 && self.result == ResultCode::Reset
        {
            return Err(BAD_MESSAGE);
        }
        Ok(self)
    }
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        self.check()?;
        let mut w = Writer::new(b);
        w.header(&Header::new(ANSWER))?;
        w.u16(VERSION)?;
        w.u16(self.result as u16)?;
        w.u64(self.serial)?;
        w.u64(self.instance)?;
        Ok(w.len())
    }
    pub fn decode(b: &[u8]) -> Result<Self, Status> {
        use ResultCode::*;
        let mut r = Reader::new(b);
        if r.header()? != Header::new(ANSWER) || r.u16()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let result = [
            Handled,
            Unsupported,
            Cancelled,
            Failed,
            Expired,
            Lost,
            Uncertain,
            Denied,
            Busy,
            Ambiguous,
            Stale,
            Reset,
        ]
        .get(r.u16()?.wrapping_sub(1) as usize)
        .copied()
        .ok_or(BAD_MESSAGE)?;
        let a = Self {
            result,
            serial: r.u64()?,
            instance: r.u64()?,
        };
        r.end()?;
        a.check()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn issuer_checks_objects_names_and_versions() {
        let mut buf = [0; SIZE];
        let req = Open {
            serial: 123,
            target: 1,
            directory: "Notes.app",
            intent: Intent::Login,
        };
        let n = req.encode(&mut buf).unwrap();
        assert_eq!(Open::decode(&buf[..n], 0), Ok(req));
        for handles in [1, 2] {
            assert_eq!(Open::decode(&buf[..n], handles), Err(BAD_MESSAGE));
        }
        for i in 0..n {
            assert_eq!(Open::decode(&buf[..i], 0), Err(BAD_MESSAGE))
        }
        buf[16] = 0;
        assert_eq!(Open::decode(&buf[..n], 0), Err(BAD_MESSAGE));
        // Files, a new window and an action are asked for in other messages.
        for intent in [Intent::Documents, Intent::New, Intent::Action] {
            let other = Open { intent, ..req };
            assert_eq!(other.encode(&mut buf), Err(BAD_MESSAGE));
        }
        for name in ["Notes", "../Notes.app", "a/b.app", ".app", "a\n.app"] {
            assert_eq!(
                Open {
                    directory: name,
                    ..req
                }
                .encode(&mut buf),
                Err(BAD_MESSAGE)
            );
        }
    }
    #[test]
    fn uncertainty_is_a_distinct_terminal_reply() {
        let a = Answer {
            serial: 2,
            instance: 3,
            result: ResultCode::Uncertain,
        };
        let mut b = [0; SIZE];
        let n = a.encode(&mut b).unwrap();
        assert_eq!(Answer::decode(&b[..n]), Ok(a));
        assert_eq!(Answer::decode(&b[..n + 1]), Err(BAD_MESSAGE));
        b[18] = 0;
        assert_eq!(Answer::decode(&b[..n]), Err(BAD_MESSAGE));
    }
}
