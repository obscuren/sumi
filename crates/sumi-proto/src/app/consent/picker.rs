//! The bounded protected picker used to exercise selection before the
//! toolkit is available. The issuer keeps the file handles. No path in
//! this display message is ever opened by the display service.
use super::Token;
use crate::{
    BAD_MESSAGE, Header, Status,
    header::{Reader, Writer},
};
pub const PICK: u32 = 0x150a;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose<'a> {
    Open { second: &'a str },
    Create,
    Replace,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pick<'a> {
    pub token: Token,
    pub app: &'a str,
    pub first: &'a str,
    pub purpose: Purpose<'a>,
}
fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 56
        && s.trim() == s
        && s.is_ascii()
        && !s.bytes().any(|b| b.is_ascii_control())
        && !s.contains(['/', '\\'])
        && !matches!(s, "." | "..")
}
fn start<'a>(b: &'a [u8]) -> Result<(Reader<'a>, Token), Status> {
    let mut r = Reader::new(b);
    let h = r.header()?;
    if h != (Header {
        txid: h.txid,
        ..Header::new(PICK)
    }) {
        return Err(BAD_MESSAGE);
    }
    let token = Token::read(&mut r)?;
    Ok((r, token))
}
impl<'a> Pick<'a> {
    fn check(self) -> Result<Self, Status> {
        if !label(self.first)
            || !label(self.app)
            || matches!(self.purpose,Purpose::Open{second} if !label(second)||second==self.first)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(self)
    }
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        self.check()?;
        let mut w = Writer::new(b);
        w.header(&Header::new(PICK))?;
        self.token.write(&mut w)?;
        w.str8(self.app, 56)?;
        w.str8(self.first, 56)?;
        match self.purpose {
            Purpose::Open { second } => {
                w.u8(1)?;
                w.str8(second, 56)?
            }
            Purpose::Create => w.u8(2)?,
            Purpose::Replace => w.u8(3)?,
        }
        Ok(w.len())
    }
    pub fn decode(b: &'a [u8]) -> Result<Self, Status> {
        let (mut r, token) = start(b)?;
        let app = r.str8(56)?;
        let first = r.str8(56)?;
        let purpose = match r.u8()? {
            1 => Purpose::Open {
                second: r.str8(56)?,
            },
            2 => Purpose::Create,
            3 => Purpose::Replace,
            _ => return Err(BAD_MESSAGE),
        };
        r.end()?;
        Self {
            token,
            app,
            first,
            purpose,
        }
        .check()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Selection {
    Cancel,
    First,
    Second,
}
impl Selection {
    pub fn encode(self, token: Token, b: &mut [u8]) -> Result<usize, Status> {
        let mut w = Writer::new(b);
        w.header(&Header::new(PICK))?;
        token.write(&mut w)?;
        w.u8(self as u8)?;
        Ok(w.len())
    }
    pub fn decode(b: &[u8], expected: Token) -> Result<Self, Status> {
        let (mut r, t) = start(b)?;
        if t != expected {
            return Err(BAD_MESSAGE);
        }
        let value = match r.u8()? {
            0 => Self::Cancel,
            1 => Self::First,
            2 => Self::Second,
            _ => return Err(BAD_MESSAGE),
        };
        r.end()?;
        Ok(value)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn picker_never_truncates_or_confuses_the_two_choices() {
        let token = Token {
            session: 1,
            number: 8,
        };
        let mut b = [0; 512];
        let q = Pick {
            token,
            app: "org.sumi.notes",
            first: "one.txt",
            purpose: Purpose::Open { second: "two.txt" },
        };
        for purpose in [q.purpose, Purpose::Create, Purpose::Replace] {
            let p = Pick { purpose, ..q };
            let n = p.encode(&mut b).unwrap();
            assert_eq!(Pick::decode(&b[..n]), Ok(p));
            assert!(Pick::decode(&b[..n + 1]).is_err());
        }
        for first in [
            "two.txt",
            "../x",
            "a\0b",
            "file\nmore",
            "name  ",
            &"n".repeat(57),
        ] {
            assert!(Pick { first, ..q }.encode(&mut b).is_err());
        }
        let n = Selection::Second.encode(token, &mut b).unwrap();
        assert_eq!(Selection::decode(&b[..n], token), Ok(Selection::Second));
        assert!(
            Selection::decode(
                &b[..n],
                Token {
                    session: 2,
                    ..token
                }
            )
            .is_err()
        );
        assert!(super::super::Answer::decode(&b[..n]).is_err());
    }
}
