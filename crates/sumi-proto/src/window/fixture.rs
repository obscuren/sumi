//! Private controller messages in the 9.2 desktop boot only.

pub use super::admission::{BIND, Binding, EXIT, LOCKED, TAKE, TAKE_SHEET, locked};
pub const CONNECT: u32 = 0x1300;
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
pub const GALLERY: u32 = 0x1313;
pub const WEDGED_BARE: u32 = 0x131b;
/// A program with the sheet. The controller takes the place with `TAKE_SHEET`.
pub const SHEET: u32 = 0x131c;
/// The same, but it draws no picture after its first and reads nothing. And one
/// that comes after it.
pub const SHEET_HANGS: u32 = 0x131d;
pub const SHEET_AGAIN: u32 = 0x131e;
/// The controller locks and unlocks the screen when the sheet says this.
pub const LOCK_ME: &str = "sheet waits for the lock";
pub const CONTROL: &str = "/test/window-control";
pub const BASIC: &str = "/test/window";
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
