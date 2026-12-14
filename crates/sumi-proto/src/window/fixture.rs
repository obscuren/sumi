//! Private controller messages in the 9.2 desktop boot only.

use crate::{BAD_MESSAGE, Header, Status};
pub const CONNECT: u32 = 0x1300;
pub const TAKE: u32 = 0x1301;
pub const BIND: u32 = 0x1302;
pub const EXIT: u32 = 0x1303;
pub const LAUNCH: u32 = 0x1304;
pub const TRANSFER: u32 = 0x1305;
pub const HOLD: u32 = 0x1306;
pub const EARLY: u32 = 0x1307;
pub const DELEGATE: u32 = 0x1308;
pub const SLOW: u32 = 0x1309;
pub const KILL_READ: u32 = 0x130a;
pub const KILL_SUBMITTED: u32 = 0x130b;
pub const PRESSURE: u32 = 0x130c;
pub const WEDGED: u32 = 0x130d;
pub const ALPHA: u32 = 0x130e;
pub const START_FULLSCREEN: u32 = 0x130f;
pub const REMEMBERED: u32 = 0x1310;
pub const PET: u32 = 0x1311;
pub const TILER: u32 = 0x1312;
pub const CONTROL: &str = "/test/window-control";
pub const BASIC: &str = "/test/window";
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
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_copy_is_a_distinct_terminal_reason() {
        use crate::window::{COPY_FAILED, Discarded};
        let m = Discarded {
            commit: 2,
            reason: COPY_FAILED,
        };
        let mut b = [0; 32];
        let n = m.encode(&mut b).unwrap();
        assert_eq!(Discarded::decode(&b[..n]), Ok(m));
    }
    #[test]
    fn launch_identity_has_no_pid_truncation() {
        let b = Binding {
            generation: 4,
            launch: 6,
            pid: 1 << 40 | 9,
            app: 2,
            uid: 7,
        };
        let msg = b.encode(crate::Header::new(BIND));
        assert_eq!(Binding::decode(&msg), Ok(b));
        let mut stamp = crate::Stamp {
            pid: 9,
            app: 2,
            uid: 7,
            ..Default::default()
        };
        assert!(!b.matches(&stamp));
        stamp.pid = b.pid;
        assert!(b.matches(&stamp));
        stamp.app += 1;
        assert!(!b.matches(&stamp));
    }
}
