//! Trusted permission review. Only the broker owns the display node.
//! Capabilities are encoded as operations, never app-provided UI labels.
pub mod picker;
use super::VERSION;
use crate::{
    BAD_MESSAGE, Header, Status,
    header::{Reader, Writer},
};
pub const PATH: &str = "/admin/display/consent";
pub const REVIEW: u32 = 0x1506;
pub const OVERLAY: u16 = 1;
pub const GEOMETRY: u16 = 2;
pub const BACKGROUND: u16 = 4;
pub const ALL: u16 = OVERLAY | GEOMETRY | BACKGROUND;
pub const MAX: usize = 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub session: u64,
    pub number: u64,
}
impl Token {
    fn valid(self) -> bool {
        self.session != 0 && self.number != 0
    }
    fn write(self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.u16(VERSION)?;
        w.u64(self.session)?;
        w.u64(self.number)
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        if r.u16()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let token = Self {
            session: r.u64()?,
            number: r.u64()?,
        };
        if !token.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(token)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Review<'a> {
    pub token: Token,
    pub rights: u16,
    pub system: bool,
    pub code: [u8; 32],
    pub name: &'a str,
    pub id: &'a str,
    pub explanation: &'a str,
}
fn safe(s: &str) -> bool {
    !s.trim().is_empty()&&!s.chars().any(|c|c.is_control()||matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
}
impl<'a> Review<'a> {
    fn check(self) -> Result<Self, Status> {
        if self.rights == 0
            || self.rights & !ALL != 0
            || !safe(self.name)
            || !safe(self.id)
            || !safe(self.explanation)
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return Err(BAD_MESSAGE);
        }
        Ok(self)
    }
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        self.check()?;
        let mut w = Writer::new(b);
        w.header(&Header::new(REVIEW))?;
        self.token.write(&mut w)?;
        w.u16(self.rights)?;
        w.u8(u8::from(self.system))?;
        w.bytes(&self.code)?;
        w.str8(self.name, 128)?;
        w.str8(self.id, 255)?;
        w.str16(self.explanation, 512)?;
        Ok(w.len())
    }
    pub fn decode(b: &'a [u8]) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        let h = r.header()?;
        if h != (Header {
            txid: h.txid,
            ..Header::new(REVIEW)
        }) {
            return Err(BAD_MESSAGE);
        }
        let token = Token::read(&mut r)?;
        let rights = r.u16()?;
        let system = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(BAD_MESSAGE),
        };
        let code = r.take(32)?.try_into().map_err(|_| BAD_MESSAGE)?;
        let q = Self {
            token,
            rights,
            system,
            code,
            name: r.str8(128)?,
            id: r.str8(255)?,
            explanation: r.str16(512)?,
        };
        r.end()?;
        q.check()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Choice {
    Cancel,
    Once,
    Remember,
    Deny,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub token: Token,
    pub choice: Choice,
}
impl Answer {
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        let mut w = Writer::new(b);
        w.header(&Header::new(REVIEW))?;
        self.token.write(&mut w)?;
        w.u8(self.choice as u8)?;
        Ok(w.len())
    }
    pub fn decode(b: &[u8]) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        let h = r.header()?;
        if h != (Header {
            txid: h.txid,
            ..Header::new(REVIEW)
        }) {
            return Err(BAD_MESSAGE);
        }
        let token = Token::read(&mut r)?;
        let choice = [Choice::Cancel, Choice::Once, Choice::Remember, Choice::Deny]
            .get(r.u8()? as usize)
            .copied()
            .ok_or(BAD_MESSAGE)?;
        r.end()?;
        Ok(Self { token, choice })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permission_review_has_exact_identity_and_no_custom_operations() {
        let mut buf = [0; MAX];
        let token = Token {
            session: 1,
            number: 4,
        };
        let q = Review {
            token,
            rights: OVERLAY | GEOMETRY,
            system: false,
            code: [1; 32],
            name: "Snow",
            id: "org.sumi.snow",
            explanation: "Follow the active window",
        };
        let n = q.encode(&mut buf).unwrap();
        assert_eq!(Review::decode(&buf[..n]), Ok(q));
        for i in 0..n {
            assert_eq!(Review::decode(&buf[..i]), Err(BAD_MESSAGE))
        }
        for bad in [
            Review { rights: 0, ..q },
            Review { rights: 128, ..q },
            Review {
                name: "x\u{202e}",
                ..q
            },
            Review {
                explanation: "a\nb",
                ..q
            },
        ] {
            assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE))
        }
        let a = Answer {
            token,
            choice: Choice::Remember,
        };
        let n = a.encode(&mut buf).unwrap();
        assert_eq!(Answer::decode(&buf[..n]), Ok(a));
        buf[n - 1] = 4;
        assert_eq!(Answer::decode(&buf[..n]), Err(BAD_MESSAGE));
    }
}
