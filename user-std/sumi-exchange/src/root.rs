//! Request an additional independent root from a foreground gesture.
//! The existing activation channel authenticates the instance.
use super::{Error, Result};
pub const PREFIX: &[u8] = b"SRW1";
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request {
    /// Legacy clients close the reply endpoint as soon as they read it.
    Create {
        epoch: u64,
        serial: u64,
    },
    /// Both peers keep the reply channel until this root is released.
    CreateTracked {
        epoch: u64,
        serial: u64,
    },
    Release {
        generation: u64,
        launch: u64,
    },
}
impl Request {
    pub fn encode(self) -> Result<[u8; 21]> {
        let (op, a, b) = match self {
            Self::Create { epoch, serial } => (1, epoch, serial),
            Self::CreateTracked { epoch, serial } => (3, epoch, serial),
            Self::Release { generation, launch } => (2, generation, launch),
        };
        if a == 0 || b == 0 {
            return Err(Error::Invalid);
        }
        let mut bytes = [0; 21];
        bytes[..4].copy_from_slice(PREFIX);
        bytes[4] = op;
        bytes[5..13].copy_from_slice(&a.to_le_bytes());
        bytes[13..].copy_from_slice(&b.to_le_bytes());
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8], handles: usize) -> Result<Self> {
        if bytes.len() != 21 || !bytes.starts_with(PREFIX) {
            return Err(Error::Invalid);
        }
        let a = u64::from_le_bytes(bytes[5..13].try_into().unwrap());
        let b = u64::from_le_bytes(bytes[13..].try_into().unwrap());
        if a == 0 || b == 0 {
            return Err(Error::Invalid);
        }
        match (bytes[4], handles) {
            (1, 1) => Ok(Self::Create {
                epoch: a,
                serial: b,
            }),
            (3, 1) => Ok(Self::CreateTracked {
                epoch: a,
                serial: b,
            }),
            (2, 0) => Ok(Self::Release {
                generation: a,
                launch: b,
            }),
            _ => Err(Error::Invalid),
        }
    }
}
/// Drop an abandoned reservation only when its peer is known to have
/// closed. A legacy reservation has no probe and requires explicit release.
pub fn reap<L, H>(roots: &mut Vec<(L, Option<H>)>, mut closed: impl FnMut(&H) -> Option<bool>) {
    roots.retain(|(_, handle)| handle.as_ref().and_then(&mut closed) != Some(true));
}

#[test]
fn lost_reply_and_failed_release_free_slots_without_retiring_live_or_legacy_roots() {
    // A missing reply and an unsent release both close the client's end.
    let mut roots = vec![(1, Some(11)), (2, Some(12))];
    reap(&mut roots, |h| if *h == 11 { Some(true) } else { None });
    assert_eq!(roots, [(2, Some(12))]);
    roots.push((3, None));
    reap(&mut roots, |_| Some(false));
    assert_eq!(roots.len(), 2);
    reap(&mut roots, |_| Some(true));
    assert_eq!(roots, [(3, None)]);
}

#[test]
fn only_create_accepts_a_reply_endpoint() {
    use Request::*;
    for (q, h) in [
        (
            Create {
                epoch: 3,
                serial: 4,
            },
            1,
        ),
        (
            CreateTracked {
                epoch: 3,
                serial: 4,
            },
            1,
        ),
        (
            Release {
                generation: 3,
                launch: 4,
            },
            0,
        ),
    ] {
        let mut b = q.encode().unwrap();
        assert_eq!(Request::decode(&b, h), Ok(q));
        assert!(Request::decode(&b, 1 - h).is_err());
        assert!(Request::decode(&b[..20], h).is_err());
        b[13..].fill(0);
        assert!(Request::decode(&b, h).is_err());
    }
}
