#![cfg_attr(not(feature = "std"), no_std)]
//! One shared surface transport for Rust and the C runtime.
extern crate alloc;
#[cfg(target_os = "sumi")]
mod transport;
#[cfg(target_os = "sumi")]
pub use transport::{Event, Frame, Window};

#[cfg(any(test, target_os = "sumi"))]
fn decode_welcome(
    reply: &[u8],
    alpha: bool,
    ordered: bool,
) -> Result<sumi_proto::window::Welcome, sumi_proto::Status> {
    use sumi_proto::window::*;
    let welcome = Welcome::decode(reply)?;
    if ordered
        && welcome.features & (FEATURE_INPUT | FEATURE_ORDERED) != (FEATURE_INPUT | FEATURE_ORDERED)
        || alpha && welcome.features & FEATURE_ALPHA == 0
    {
        return Err(sumi_proto::UNSUPPORTED);
    }
    Ok(welcome)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseState {
    Free,
    Submitted(u64),
}
impl LeaseState {
    pub fn release(&mut self, commit: u64) -> Result<(), sumi_proto::Status> {
        if *self != Self::Submitted(commit) {
            return Err(sumi_proto::BAD_MESSAGE);
        }
        *self = Self::Free;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v1_fallback_checks_required_features() {
        use sumi_proto::{UNSUPPORTED, header::set_txid, window::*};

        // Pin the original 1.0 client as well as a newer offer to a 1.0 peer.
        for minor in [0, 1] {
            let hello = Hello {
                major: 1,
                minor,
                features: FEATURE_INPUT | FEATURE_FULLSCREEN | (1 << 63),
            };
            let welcome = hello.negotiate(7).unwrap();
            let mut reply = [0; 128];
            let n = welcome.encode(&mut reply).unwrap();
            let reply = &mut reply[..n];
            set_txid(reply, 1).unwrap();
            let basic = decode_welcome(reply, false, false).unwrap();
            assert_eq!((basic.major, basic.minor), (1, 0));
            // Fullscreen needs policy. Input alone cannot provide ordered edits.
            assert_eq!(basic.features, FEATURE_INPUT);
            assert_eq!(decode_welcome(reply, false, true), Err(UNSUPPORTED));
            assert_eq!(decode_welcome(reply, true, false), Err(UNSUPPORTED));
        }
    }

    #[test]
    fn only_the_matching_release_frees_a_buffer() {
        let mut b = LeaseState::Submitted(2);
        assert!(b.release(1).is_err());
        assert_eq!(b, LeaseState::Submitted(2));
        b.release(2).unwrap();
        assert!(b.release(2).is_err());
    }
}
