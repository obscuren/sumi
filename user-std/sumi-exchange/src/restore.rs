//! One broker-supplied record for the window role being restored.
//! This channel never carries arguments, document paths or capabilities.
use sumi_proto::window::placement::{Placement, SIZE};
pub const LEN: usize = 4 + 8 + SIZE;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct State {
    pub role: u64,
    pub placement: Placement,
}
impl State {
    pub fn encode(self) -> Option<[u8; LEN]> {
        if self.role == 0 {
            return None;
        }
        let mut b = [0; LEN];
        b[..4].copy_from_slice(b"SR01");
        b[4..12].copy_from_slice(&self.role.to_le_bytes());
        b[12..].copy_from_slice(&self.placement.encode().ok()?);
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != LEN || &b[..4] != b"SR01" {
            return None;
        }
        let role = u64::from_le_bytes(b[4..12].try_into().ok()?);
        if role == 0 {
            return None;
        }
        Some(Self {
            role,
            placement: Placement::decode(&b[12..]).ok()?,
        })
    }
}
#[cfg(test)]
#[test]
fn state_is_versioned_and_never_extensible_with_command_bytes() {
    let mode = sumi_proto::window::NORMAL;
    let s = State {
        role: 1,
        placement: Placement {
            x: 0,
            y: 0,
            width: 728,
            height: 472,
            desktop: 1,
            mode,
            prior: mode,
            output: 1,
            minimized: false,
        },
    };
    let mut b = s.encode().unwrap().to_vec();
    assert_eq!(State::decode(&b), Some(s));
    b.extend(b"echo");
    assert_eq!(State::decode(&b), None);
    b.truncate(LEN);
    b[3] = b'2';
    assert_eq!(State::decode(&b), None);
    assert!(State { role: 0, ..s }.encode().is_none());
}
