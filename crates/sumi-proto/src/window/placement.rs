//! Private admission operations. The broker binds placement to a verified
//! app and role. A window client cannot supply an installation identity.
use crate::{
    BAD_MESSAGE, Status,
    window::{FULLSCREEN, MAX_HEIGHT, MAX_WIDTH, NORMAL, SNAP_RIGHT},
};
pub const READ: u32 = 0x1317;
pub const RESTORE: u32 = 0x1318;
/// Raise the bound application after it acknowledges a reopen. No
/// client-supplied surface or workspace identifier is accepted.
pub const REOPEN: u32 = 0x131a;
pub const SIZE: usize = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub output: u64,
    pub desktop: u8,
    pub mode: u8,
    pub prior: u8,
    pub minimized: bool,
}
impl Placement {
    pub fn valid(self) -> bool {
        (1..=16).contains(&self.desktop)
            && self.output != 0
            && (NORMAL..=FULLSCREEN).contains(&self.mode)
            && (NORMAL..=SNAP_RIGHT).contains(&self.prior)
            && (1..=MAX_WIDTH).contains(&self.width)
            && (1..=MAX_HEIGHT).contains(&self.height)
            && self.x.checked_add_unsigned(self.width).is_some()
            && self.y.checked_add_unsigned(self.height).is_some()
    }
    pub fn encode(self) -> Result<[u8; SIZE], Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        let mut b = [0; SIZE];
        b[..4].copy_from_slice(&self.x.to_le_bytes());
        b[4..8].copy_from_slice(&self.y.to_le_bytes());
        b[8..12].copy_from_slice(&self.width.to_le_bytes());
        b[12..16].copy_from_slice(&self.height.to_le_bytes());
        b[16..24].copy_from_slice(&self.output.to_le_bytes());
        b[24..].copy_from_slice(&[self.desktop, self.mode, self.prior, self.minimized as u8]);
        Ok(b)
    }
    pub fn decode(b: &[u8]) -> Result<Self, Status> {
        if b.len() != SIZE || b[27] > 1 {
            return Err(BAD_MESSAGE);
        }
        let n = |i: usize| b[i..i + 4].try_into().unwrap();
        let p = Self {
            x: i32::from_le_bytes(n(0)),
            y: i32::from_le_bytes(n(4)),
            width: u32::from_le_bytes(n(8)),
            height: u32::from_le_bytes(n(12)),
            output: u64::from_le_bytes(b[16..24].try_into().unwrap()),
            desktop: b[24],
            mode: b[25],
            prior: b[26],
            minimized: b[27] != 0,
        };
        p.valid().then_some(p).ok_or(BAD_MESSAGE)
    }
}
#[cfg(test)]
#[test]
fn exact_record_and_checked_coordinates() {
    let p = Placement {
        x: -20,
        y: 90,
        width: 728,
        height: 472,
        output: 4,
        desktop: 2,
        mode: SNAP_RIGHT,
        prior: NORMAL,
        minimized: true,
    };
    let b = p.encode().unwrap();
    assert_eq!(Placement::decode(&b), Ok(p));
    for n in 0..SIZE {
        assert!(Placement::decode(&b[..n]).is_err())
    }
    for i in 24..28 {
        let mut bad = b;
        bad[i] = 255;
        assert!(Placement::decode(&bad).is_err())
    }
    assert!(Placement { x: i32::MAX, ..p }.encode().is_err());
}
