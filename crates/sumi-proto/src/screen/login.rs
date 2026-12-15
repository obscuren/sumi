//! Authentication traffic never uses a window channel. The login service
//! supplies one private endpoint via the protected marks node. The display
//! service numbers each interaction on this connection exactly once.
use crate::{
    BAD_MESSAGE, Header, Status,
    accounts::{NAME_LEN_MAX, PASSWORD_MAX},
    header::{Reader, Writer},
};

pub const LOGIN: u32 = 0x850;
pub const CAP: usize = 384;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Attach,
    Ready,
    Verify,
    Cancel,
    Refused,
    Accepted,
    Lock,
    Logout,
    Ended,
    Locked,
    Waiting,
    Abort,
    Force,
}
const ALL: [Kind; 13] = [
    Kind::Attach,
    Kind::Ready,
    Kind::Verify,
    Kind::Cancel,
    Kind::Refused,
    Kind::Accepted,
    Kind::Lock,
    Kind::Logout,
    Kind::Ended,
    Kind::Locked,
    Kind::Waiting,
    Kind::Abort,
    Kind::Force,
];

/// Borrow caller-owned, zeroising storage. Deliberately omit Debug.
pub struct Message<'a> {
    pub kind: Kind,
    pub serial: u64,
    pub name: &'a str,
    pub secret: &'a [u8],
}
impl<'a> Message<'a> {
    pub fn signal(kind: Kind, serial: u64) -> Self {
        Self {
            kind,
            serial,
            name: "",
            secret: &[],
        }
    }
    fn validate(&self) -> Result<(), Status> {
        use Kind::*;
        if (self.serial == 0) != matches!(self.kind, Attach | Ready)
            || self.name.is_empty() == matches!(self.kind, Verify | Accepted)
            || self.name.chars().any(char::is_control)
            || (!self.secret.is_empty() && self.kind != Verify)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
    pub fn encode(&self, b: &mut [u8]) -> Result<usize, Status> {
        self.validate()?;
        let mut w = Writer::new(b);
        w.header(&Header::new(LOGIN))?;
        w.u16(1)?;
        w.u16(
            ALL.iter()
                .position(|k| *k == self.kind)
                .ok_or(BAD_MESSAGE)? as u16
                + 1,
        )?;
        w.u64(self.serial)?;
        w.str8(self.name, NAME_LEN_MAX)?;
        w.blob(self.secret, PASSWORD_MAX)?;
        Ok(w.len())
    }
    pub fn decode(b: &'a [u8], handles: usize) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        if r.header()? != Header::new(LOGIN) || r.u16()? != 1 {
            return Err(BAD_MESSAGE);
        }
        let kind = *ALL
            .get(r.u16()?.wrapping_sub(1) as usize)
            .ok_or(BAD_MESSAGE)?;
        if handles != usize::from(kind == Kind::Attach) {
            return Err(BAD_MESSAGE);
        }
        let m = Self {
            kind,
            serial: r.u64()?,
            name: r.str8(NAME_LEN_MAX)?,
            secret: r.blob(PASSWORD_MAX)?,
        };
        r.end()?;
        m.validate()?;
        Ok(m)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_shape_and_one_transfer_only() {
        for kind in ALL {
            let count = usize::from(kind == Kind::Attach);
            let mut m = Message::signal(
                kind,
                if matches!(kind, Kind::Attach | Kind::Ready) {
                    0
                } else {
                    7
                },
            );
            if matches!(kind, Kind::Verify | Kind::Accepted) {
                m.name = "user"
            }
            let full = [42; PASSWORD_MAX];
            if kind == Kind::Verify {
                m.secret = &full
            }
            let mut buf = [0; CAP];
            let n = m.encode(&mut buf).unwrap();
            let reply = Message::decode(&buf[..n], count).unwrap();
            assert_eq!(reply.kind, kind);
            assert_eq!(reply.serial, m.serial);
            assert_eq!(reply.name, m.name);
            assert_eq!(reply.secret.len(), m.secret.len());
            assert!(Message::decode(&buf[..n], 1 - count).is_err());
            for i in 0..n {
                assert!(Message::decode(&buf[..i], count).is_err())
            }
            assert!(Message::decode(&buf[..n + 1], count).is_err());
            m.serial = if m.serial == 0 { 1 } else { 0 };
            assert!(m.encode(&mut buf).is_err());
        }
    }
    #[test]
    fn votes_cannot_carry_secret_bytes() {
        let mut msg = Message::signal(Kind::Accepted, 1);
        msg.name = "a";
        msg.secret = b"x";
        assert!(msg.encode(&mut [0; CAP]).is_err());
    }
}
