//! Private broker admission. One connection reserves one surface family.
//! The launch binding is valid only for the lifetime of that connection.
use crate::{BAD_MESSAGE, Header, Status};
/// Issuer-only component reservations. The issuer authenticates the
/// applicant and selects the profile. Four ends (session pair followed by
/// surface pair) must accompany this operation. Their creator pays for
/// queued data. No user manifest permission implies any of these profiles.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Component {
    Panel = 0x1320,
    Tray = 0x1321,
    Launcher = 0x1322,
    Switcher = 0x1323,
}
impl Component {
    pub const ALL: [Self; 4] = [Self::Panel, Self::Tray, Self::Launcher, Self::Switcher];

    pub fn from_op(op: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|c| *c as u32 == op)
    }
}
/// Request on the component's private startup channel. The request
/// carries no choice of privilege or identity.
pub const JOIN: u32 = 0x1324;

pub const PATH: &str = "/admin/window/admission";
pub const TAKE: u32 = 0x1301;
pub const BIND: u32 = 0x1302;
pub const EXIT: u32 = 0x1303;
/// Like `TAKE`, for the one place of the sheet: on a broker's own connection,
/// with an empty binding, and `BIND` follows. The right to the sheet comes
/// from this place alone. No `SCOPE` and no request of a program gives it.
pub const TAKE_SHEET: u32 = 0x1329;
/// The screen is locked, or not any more. On the sheet's own connection, after
/// `BIND`. `windowd` cannot tell a lock from a prompt: the seat says the same of
/// both. A locked screen has no open sheet.
pub const LOCKED: u32 = 0x132a;
pub fn locked(b: Binding, locked: bool) -> [u8; 53] {
    let mut out = [0; 53];
    out[..52].copy_from_slice(&b.encode(Header::new(LOCKED)));
    out[52] = locked.into();
    out
}
pub fn parse_locked(b: &[u8]) -> Result<(Binding, bool), Status> {
    let (binding, locked) = match b {
        [binding @ .., n @ 0..=1] if binding.len() == 52 => (binding, *n == 1),
        _ => return Err(BAD_MESSAGE),
    };
    let h = Header::decode(binding)?;
    if h.ordinal != LOCKED || h.flags != 0 || h.status != 0 || h.txid == 0 {
        return Err(BAD_MESSAGE);
    }
    let binding = Binding::decode(binding)?;
    if binding.pid == 0 {
        return Err(BAD_MESSAGE);
    }
    Ok((binding, locked))
}
/// Sent after BIND, before a client can say Hello. The lease owner
/// supplies the exact approved operations. Later packets can only narrow.
pub const SCOPE: u32 = 0x1313;
pub fn scope(b: Binding, rights: u16) -> Result<[u8; 54], Status> {
    if rights & !crate::app::consent::ALL != 0 {
        return Err(BAD_MESSAGE);
    }
    let mut out = [0; 54];
    out[..52].copy_from_slice(&b.encode(Header::new(SCOPE)));
    out[52..].copy_from_slice(&rights.to_le_bytes());
    Ok(out)
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub generation: u64,
    pub launch: u64,
    pub pid: u64,
    pub app: u64,
    pub uid: u32,
}
impl Binding {
    pub fn encode(self, header: Header) -> [u8; 52] {
        let mut b = [0; 52];
        header.encode(&mut b).unwrap();
        for (i, n) in [self.generation, self.launch, self.pid, self.app]
            .into_iter()
            .enumerate()
        {
            b[16 + i * 8..24 + i * 8].copy_from_slice(&n.to_le_bytes());
        }
        b[48..].copy_from_slice(&self.uid.to_le_bytes());
        b
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, Status> {
        if bytes.len() != 52 {
            return Err(BAD_MESSAGE);
        }
        let n = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        Ok(Self {
            generation: n(16),
            launch: n(24),
            pid: n(32),
            app: n(40),
            uid: u32::from_le_bytes(bytes[48..].try_into().unwrap()),
        })
    }
    pub fn matches(self, s: &crate::Stamp) -> bool {
        self.pid != 0 && self.pid == s.pid && self.app == s.app && self.uid == s.uid
    }
}

/// Only the stamped lease owner can consume a gesture and then confirm
/// the corresponding optional operation. Ordinary SCOPE can never widen.
pub const PROVE: u32 = 0x1314;
pub const CONFIRM: u32 = 0x1315;
/// Verify a live bound surface. A physical operation consumes the original
/// gesture in exactly the same slot as activation and optional access.
pub const EXCHANGE: u32 = 0x1316;
/// Private issuer request. Only the bound panel's owner can publish this
/// session's validated, bounded appearance file once per panel launch.
pub const APPEARANCE: u32 = 0x1319;
pub fn appearance_request(b: &[u8]) -> Result<(Binding, &str), Status> {
    if !(52..=1076).contains(&b.len()) {
        return Err(BAD_MESSAGE);
    }
    let h = Header::decode(b)?;
    if h.ordinal != APPEARANCE || h.flags != 0 || h.status != 0 || h.txid == 0 {
        return Err(BAD_MESSAGE);
    }
    let binding = Binding::decode(&b[..52])?;
    if binding.pid == 0 || binding.app == 0 || binding.launch == 0 || binding.generation == 0 {
        return Err(BAD_MESSAGE);
    }
    let text = core::str::from_utf8(&b[52..]).map_err(|_| BAD_MESSAGE)?;
    if text.contains('\0') {
        return Err(BAD_MESSAGE);
    }
    Ok((binding, text))
}
#[repr(u16)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    Active,
    Copy,
    Cut,
    Paste,
    Primary,
    Open,
    SaveAs,
    Drag,
    Hover,
    Drop,
    Deliver,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Evidence {
    pub purpose: Purpose,
    pub epoch: u64,
    pub serial: u64,
}
impl Evidence {
    pub fn encode(self, b: Binding) -> [u8; 70] {
        let mut out = [0; 70];
        out[..52].copy_from_slice(&b.encode(Header::new(EXCHANGE)));
        out[52..54].copy_from_slice(&(self.purpose as u16).to_le_bytes());
        out[54..62].copy_from_slice(&self.epoch.to_le_bytes());
        out[62..].copy_from_slice(&self.serial.to_le_bytes());
        out
    }
    pub fn decode(b: &[u8]) -> Result<Self, Status> {
        use Purpose::*;
        if b.len() != 70 || Header::decode(b)?.ordinal != EXCHANGE {
            return Err(BAD_MESSAGE);
        }
        let purpose = *[
            Active, Copy, Cut, Paste, Primary, Open, SaveAs, Drag, Hover, Drop, Deliver,
        ]
        .get(u16::from_le_bytes([b[52], b[53]]) as usize)
        .ok_or(BAD_MESSAGE)?;
        let epoch = u64::from_le_bytes(b[54..62].try_into().unwrap());
        let serial = u64::from_le_bytes(b[62..].try_into().unwrap());
        if (purpose == Active && (epoch != 0 || serial != 0))
            || (purpose != Active && (serial == 0 || epoch == 0))
        {
            return Err(BAD_MESSAGE);
        }
        Ok(Self {
            purpose,
            epoch,
            serial,
        })
    }
}
pub const PROOF_SIZE: usize = 70;
use crate::app::permissions::Request;
pub fn proof(op: u32, b: Binding, request: Request) -> Result<[u8; PROOF_SIZE], Status> {
    if !matches!(op, PROVE | CONFIRM) || !request.valid() {
        return Err(BAD_MESSAGE);
    }
    let mut out = [0; PROOF_SIZE];
    out[..52].copy_from_slice(&b.encode(Header::new(op)));
    out[52..54].copy_from_slice(&request.rights.to_le_bytes());
    out[54..62].copy_from_slice(&request.epoch.to_le_bytes());
    out[62..70].copy_from_slice(&request.serial.to_le_bytes());
    Ok(out)
}
pub fn parse_proof(bytes: &[u8]) -> Result<(Binding, Request), Status> {
    if bytes.len() != PROOF_SIZE || !matches!(Header::decode(bytes)?.ordinal, PROVE | CONFIRM) {
        return Err(BAD_MESSAGE);
    }
    let q = Request {
        rights: u16::from_le_bytes(bytes[52..54].try_into().unwrap()),
        epoch: u64::from_le_bytes(bytes[54..62].try_into().unwrap()),
        serial: u64::from_le_bytes(bytes[62..].try_into().unwrap()),
    };
    if !q.valid() {
        return Err(BAD_MESSAGE);
    }
    Ok((Binding::decode(&bytes[..52])?, q))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn appearance_is_bound_and_bounded() {
        let binding = Binding {
            uid: 7,
            app: 2,
            pid: 3,
            generation: 4,
            launch: 5,
        };
        let mut h = Header::new(APPEARANCE);
        let mut b = [b'a'; 1077];
        b[..52].copy_from_slice(&binding.encode(h));
        assert!(appearance_request(&b[..52]).is_err());
        h.txid = 1;
        b[..52].copy_from_slice(&binding.encode(h));
        assert_eq!(appearance_request(&b[..52]), Ok((binding, "")));
        assert!(appearance_request(&b[..1076]).is_ok());
        assert!(appearance_request(&b).is_err());
        for v in [0, 255] {
            b[52] = v;
            assert!(appearance_request(&b[..53]).is_err());
        }
        assert!(appearance_request(&b[..51]).is_err());
    }
    /// The place is all that this asks for. Whose program gets it is said by `BIND`.
    #[test]
    fn take_sheet_carries_no_identity() {
        let mut h = Header::new(TAKE_SHEET);
        h.txid = 1;
        let b = Binding::default().encode(h);
        assert_eq!(b.len(), 52);
        assert!(b[16..].iter().all(|b| *b == 0));
        assert_eq!(Binding::decode(&b), Ok(Binding::default()));
        assert!(!Binding::default().matches(&crate::Stamp::default()));
        // Not a component, and no other message of a broker.
        assert_eq!(Component::from_op(TAKE_SHEET), None);
        use crate::window::{direct, listing, placement};
        for op in [
            JOIN,
            TAKE,
            BIND,
            EXIT,
            SCOPE,
            PROVE,
            CONFIRM,
            EXCHANGE,
            APPEARANCE,
            listing::LIST,
            direct::OFFER,
            direct::OPEN,
            direct::BIND_DIRECT,
            placement::READ,
            placement::RESTORE,
            placement::REOPEN,
        ] {
            assert_ne!(TAKE_SHEET, op);
        }
        assert_eq!(TAKE_SHEET, 0x1329);
    }
    #[test]
    fn the_lock_is_told_in_one_byte() {
        let of = Binding {
            uid: 7,
            app: 2,
            pid: 3,
            generation: 4,
            launch: 5,
        };
        for on in [false, true] {
            let mut b = locked(of, on);
            // A request, so its sender gives it a number.
            assert!(parse_locked(&b).is_err());
            crate::header::set_txid(&mut b, 9).unwrap();
            assert_eq!(parse_locked(&b), Ok((of, on)));
            for n in 0..b.len() {
                assert!(parse_locked(&b[..n]).is_err());
            }
            let long = [&b[..], &[0]].concat();
            assert!(parse_locked(&long).is_err());
            for n in [2, 255] {
                b[52] = n;
                assert!(parse_locked(&b).is_err());
            }
        }
        // No other message of a broker, and not from a program without a name.
        let mut h = Header::new(TAKE_SHEET);
        h.txid = 9;
        let mut other = [0; 53];
        other[..52].copy_from_slice(&of.encode(h));
        assert!(parse_locked(&other).is_err());
        let mut b = locked(Binding::default(), true);
        crate::header::set_txid(&mut b, 9).unwrap();
        assert!(parse_locked(&b).is_err());
        assert_eq!(LOCKED, 0x132a);
        assert_eq!(Component::from_op(LOCKED), None);
    }
    #[test]
    fn optional_access_requires_a_gesture_and_one_reply_channel() {
        let mut b = [0; Request::SIZE];
        let q = Request {
            rights: 3,
            epoch: 1,
            serial: 32,
        };
        let n = q.encode(&mut b).unwrap();
        assert_eq!(n, b.len());
        assert_eq!(Request::decode(&b, 1), Ok(q));
        for n in [0, 2] {
            assert!(Request::decode(&b, n).is_err());
        }
        for k in 0..b.len() {
            assert!(Request::decode(&b[..k], 1).is_err());
        }
        let id = Binding {
            launch: 6,
            pid: 93,
            ..Default::default()
        };
        for op in [PROVE, CONFIRM] {
            let mut m = proof(op, id, q).unwrap();
            assert_eq!(parse_proof(&m), Ok((id, q)));
            for k in 0..m.len() {
                assert!(parse_proof(&m[..k]).is_err());
            }
            m[53] = 1;
            assert!(parse_proof(&m).is_err());
        }
        assert!(proof(SCOPE, id, q).is_err());
        for bad in [
            Request { rights: 0, ..q },
            Request { epoch: 0, ..q },
            Request { serial: 0, ..q },
            Request {
                rights: 0xffff,
                ..q
            },
        ] {
            assert!(bad.encode(&mut b).is_err());
            assert!(proof(PROVE, id, bad).is_err());
        }
    }
}
