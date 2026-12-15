//! Local shell launch. The shell reports the PID returned by spawn,
//! transfers one new channel and a wait-only process handle. Exactly
//! that PID can exchange the channel for one ordinary window endpoint.
use crate::{BAD_MESSAGE, Header, Status};
pub const OFFER: u32 = 0x1325;
pub const OPEN: u32 = 0x1326;
/// Private issuer operation. Unlike BIND this may share an ordinary
/// application job. It can never attach to an existing PID or component.
pub const BIND_DIRECT: u32 = 0x1327;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offer(pub u64);
impl Offer {
    pub fn encode(self) -> [u8; 24] {
        let mut b = [0; 24];
        Header::new(OFFER).encode(&mut b).unwrap();
        b[16..].copy_from_slice(&self.0.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8], handles: usize) -> Result<Self, Status> {
        if handles != 2 || b.len() != 24 || Header::decode(b)? != Header::new(OFFER) {
            return Err(BAD_MESSAGE);
        }
        let pid = u64::from_le_bytes(b[16..].try_into().unwrap());
        if pid == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(Self(pid))
    }
}
pub fn open() -> [u8; 16] {
    let mut b = [0; 16];
    Header::new(OPEN).encode(&mut b).unwrap();
    b
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offer_has_one_child_and_both_owned_ends() {
        let mut b = Offer(47).encode();
        assert_eq!(Offer::decode(&b, 2), Ok(Offer(47)));
        for n in 0..b.len() {
            assert_eq!(Offer::decode(&b[..n], 2), Err(BAD_MESSAGE));
        }
        for n in [0, 1, 3] {
            assert_eq!(Offer::decode(&b, n), Err(BAD_MESSAGE));
        }
        assert_eq!(Offer::decode(&Offer(0).encode(), 2), Err(BAD_MESSAGE));
        b[8] = 1;
        assert_eq!(Offer::decode(&b, 2), Err(BAD_MESSAGE));
        assert_ne!(open(), b[..16]);
    }
}
