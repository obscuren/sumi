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
    Resume,
    Link,
    Linked,
    Shutdown,
    RequestLock,
    RequestLogout,
    /// From `logind`, serial 0, instead of `Ready` (KuraFS 6M-3b-2): the installation needs
    /// its first administrator, which is made on a text console; the greeter asks for no
    /// login until a `Ready` follows.
    Setup,
    /// As `Ready`, with a notice that this boot started a one-shot trial.
    /// No identifier, authority or ticket accompanies this signal.
    TrialReady,
}
const ALL: [Kind; 21] = [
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
    Kind::Resume,
    Kind::Link,
    Kind::Linked,
    Kind::Shutdown,
    Kind::RequestLock,
    Kind::RequestLogout,
    Kind::Setup,
    Kind::TrialReady,
];

/// Borrow caller-owned, zeroising storage. Deliberately omit Debug.
pub struct Message<'a> {
    pub kind: Kind,
    pub serial: u64,
    /// Only logind and dispd see this fresh screen ticket.
    pub ticket: [u8; 16],
    pub name: &'a str,
    pub secret: &'a [u8],
}
impl<'a> Message<'a> {
    pub fn signal(kind: Kind, serial: u64) -> Self {
        Self {
            kind,
            serial,
            ticket: [0; 16],
            name: "",
            secret: &[],
        }
    }
    fn validate(&self) -> Result<(), Status> {
        use Kind::*;
        if (self.serial == 0) != matches!(self.kind, Attach | Ready | Setup | TrialReady)
            || (self.kind == Link && !matches!(self.name.as_bytes(), [b'0'..=b'5']))
            || (self.ticket != [0; 16])
                != (self.kind == Accepted || self.kind == Link && self.name != "0")
            || self.name.is_empty() == matches!(self.kind, Verify | Accepted | Resume | Link)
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
        w.u16(2)?;
        w.u16(
            ALL.iter()
                .position(|k| *k == self.kind)
                .ok_or(BAD_MESSAGE)? as u16
                + 1,
        )?;
        w.u64(self.serial)?;
        if matches!(self.kind, Kind::Accepted | Kind::Link) {
            w.bytes(&self.ticket)?
        }
        w.str8(self.name, NAME_LEN_MAX)?;
        w.blob(self.secret, PASSWORD_MAX)?;
        Ok(w.len())
    }
    pub fn decode(b: &'a [u8], handles: usize) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        if r.header()? != Header::new(LOGIN) || r.u16()? != 2 {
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
            ticket: if matches!(kind, Kind::Accepted | Kind::Link) {
                r.take(16)?.try_into().map_err(|_| BAD_MESSAGE)?
            } else {
                [0; 16]
            },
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
    use crate::HEADER_LEN;
    #[test]
    fn a_trial_notice_grants_no_ticket_and_uses_a_new_signal() {
        let mut buf = [0; CAP];
        let mut signal = Message::signal(Kind::TrialReady, 0);
        let n = signal.encode(&mut buf).unwrap();
        assert_eq!(&buf[HEADER_LEN + 2..HEADER_LEN + 4], &[21, 0]);
        assert_eq!(
            Message::decode(&buf[..n], 0).unwrap().kind,
            Kind::TrialReady
        );
        signal.ticket = [7; 16];
        assert_eq!(signal.encode(&mut buf), Err(BAD_MESSAGE));
        assert_eq!(
            Message::signal(Kind::TrialReady, 1).encode(&mut buf),
            Err(BAD_MESSAGE)
        );
    }

    #[test]
    fn exact_shape_and_one_transfer_only() {
        for kind in ALL {
            let count = usize::from(kind == Kind::Attach);
            let mut m = Message::signal(
                kind,
                if matches!(
                    kind,
                    Kind::Attach | Kind::Ready | Kind::Setup | Kind::TrialReady
                ) {
                    0
                } else {
                    7
                },
            );
            if matches!(kind, Kind::Accepted | Kind::Link) {
                m.ticket = [42; 16]
            }
            if matches!(kind, Kind::Verify | Kind::Accepted | Kind::Resume) {
                m.name = "user"
            }
            if kind == Kind::Link {
                m.name = "5";
            }
            let full = [42; PASSWORD_MAX];
            if kind == Kind::Verify {
                m.secret = &full
            }
            let mut buf = [0; CAP];
            let n = m.encode(&mut buf).unwrap();
            let reply = Message::decode(&buf[..n], count).unwrap();
            assert_eq!(reply.kind, kind);
            assert_eq!(reply.ticket, m.ticket);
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
    /// KuraFS 6M-3b-2: `Setup` keeps byte 20, so every older kind keeps its byte,
    /// and it is a bare signal at serial 0 like `Ready`.
    #[test]
    fn setup_preserves_its_signal_number() {
        let mut buf = [0; CAP];
        let n = Message::signal(Kind::Setup, 0).encode(&mut buf).unwrap();
        assert_eq!(&buf[HEADER_LEN + 2..HEADER_LEN + 4], &20u16.to_le_bytes());
        assert_eq!(ALL.iter().position(|k| *k == Kind::RequestLogout), Some(18));
        assert_eq!(Message::decode(&buf[..n], 0).unwrap().kind, Kind::Setup);
        let mut m = Message::signal(Kind::Setup, 0);
        m.name = "user";
        assert!(m.encode(&mut buf).is_err());
    }
    #[test]
    fn link_requires_current_ticket_except_for_revocation() {
        let mut m = Message::signal(Kind::Link, 2);
        for bad in ["", "6", "11", "1"] {
            m.name = bad;
            assert!(m.encode(&mut [0; CAP]).is_err());
        }
        m.name = "0";
        assert!(m.encode(&mut [0; CAP]).is_ok());
        m.ticket = [3; 16];
        assert!(m.encode(&mut [0; CAP]).is_err());
    }
    #[test]
    fn votes_cannot_carry_secret_bytes() {
        let mut msg = Message::signal(Kind::Accepted, 1);
        msg.name = "a";
        assert!(msg.encode(&mut [0; CAP]).is_err());
        msg.ticket = [1; 16];
        msg.secret = b"x";
        assert!(msg.encode(&mut [0; CAP]).is_err());
    }
}
