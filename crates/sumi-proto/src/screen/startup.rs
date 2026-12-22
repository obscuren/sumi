//! The startup key (KuraFS stage 6, 6J-3; recovery spec "Entry and trust"): `init` asks
//! `dispd` whether Shift was held when the machine started, [`StartupKey`] (no body, no
//! handles), and `dispd` answers [`StartupShift`] under the same ordinal.
//! The same init-only channel accepts [`ShowRecoveryLog`] on terminal
//! recovery failure. That independent request never changes the latch.
//!
//! Only `init` can ask: the request is served only on a connection opened through `dispd`'s
//! node `startup-key`, which `dispd` publishes at `/admin/display/startup-key` and which no
//! view but `init`'s keeps (`sumi_config::STARTUP_KEY_NODE`, checked by `Config::check`). On
//! any other `dispd` connection the request is answered access denied.
//!
//! `dispd` latches the answer once per boot (`dispd::shift`): the window is 1.5 s from the
//! keyboard's attach, and with no keyboard within 3 s of `dispd`'s start the answer is
//! [`StartupShift::NoKeyboard`] (owner ruling 2026-12-19, Q4). A request that comes before the
//! latch has decided is answered when it decides, never with a guess.
//!
//! The request is a bare header: status [`OK`], no flags, nothing after it. The answer is one
//! byte after the header: 1 [`Held`](StartupShift::Held), 2 [`NotHeld`](StartupShift::NotHeld),
//! 3 [`NoKeyboard`](StartupShift::NoKeyboard). Every other byte is [`BAD_MESSAGE`], so a client
//! never reads an answer it does not know as one it does; so is an answer whose header status
//! is not [`OK`] (a refusal is a bare status) or that carries anything after the byte.

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, OK, Status};

/// [`StartupKey`] and its answer, [`StartupShift`] (the screen protocol's range; past the
/// notices' 0x860–0x861).
pub const STARTUP_KEY: u32 = 0x870;

/// Foreground the boot log when recovery has no console left (7B).
/// Only init may request this. The ordinal selects version 1. Both
/// request and reply are exactly one 16-byte header with no handles.
/// Only a matching OK confirms the switch. On refusal, timeout or
/// cancellation, init logs the manual shortcut. Closing the channel
/// cannot undo a switch that the display service has already made.
pub const SHOW_RECOVERY_LOG: u32 = 0x872;

/// A display handoff only. Never initiate power or storage operations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShowRecoveryLog;

impl<'a> Body<'a> for ShowRecoveryLog {
    const ORDINAL: u32 = SHOW_RECOVERY_LOG;

    fn write(&self, _: &mut Writer<'_>) -> Result<(), Status> {
        Ok(())
    }

    fn read(h: &Header, _: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK || h.txid == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(Self)
    }
}

codec!(ShowRecoveryLog);

/// The answer's body length: one byte.
pub const STARTUP_SHIFT_LEN: usize = 1;

/// Asks whether Shift was held at startup (see the module docs). No handles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartupKey;

impl<'a> Body<'a> for StartupKey {
    const ORDINAL: u32 = STARTUP_KEY;

    fn write(&self, _: &mut Writer<'_>) -> Result<(), Status> {
        Ok(())
    }

    fn read(h: &Header, _: &mut Reader<'a>) -> Result<Self, Status> {
        // A request carries no status: one that does is not this request.
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        Ok(StartupKey)
    }
}

codec!(StartupKey);

/// What `dispd` latched (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupShift {
    /// Either Shift was down, with no matching up, when the window closed.
    Held = 1,
    /// A keyboard attached in time and no Shift was down when the window closed.
    NotHeld = 2,
    /// No keyboard attached within 3 s of `dispd`'s start.
    NoKeyboard = 3,
}

impl StartupShift {
    fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::Held,
            2 => Self::NotHeld,
            3 => Self::NoKeyboard,
            _ => return None,
        })
    }

    /// A few words for a log line.
    pub fn word(self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::NotHeld => "not held",
            Self::NoKeyboard => "no keyboard",
        }
    }
}

impl<'a> Body<'a> for StartupShift {
    const ORDINAL: u32 = STARTUP_KEY;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(*self as u8)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        Self::from_byte(r.u8()?).ok_or(BAD_MESSAGE)
    }
}

codec!(StartupShift);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HEADER_LEN;
    use crate::header::set_txid;
    use std::vec::Vec;

    const ALL: [StartupShift; 3] = [
        StartupShift::Held,
        StartupShift::NotHeld,
        StartupShift::NoKeyboard,
    ];

    fn header(status: Status, flags: u32, ordinal: u32) -> [u8; HEADER_LEN] {
        let mut b = [0; HEADER_LEN];
        Header {
            txid: 7,
            ordinal,
            status,
            flags,
        }
        .encode(&mut b)
        .unwrap();
        b
    }

    #[test]
    fn the_ordinal_is_free_in_the_screen_range() {
        assert_eq!(STARTUP_KEY, 0x870);
        assert_eq!(SHOW_RECOVERY_LOG, 0x872);
        for taken in [
            super::super::ATTACH,
            super::super::TAKE_BACK,
            super::super::SET_MARK,
            super::super::SET_USER,
            super::super::PRESENT,
            super::super::SET_PALETTE,
            super::super::PROMPT,
            super::super::login::LOGIN,
            super::super::NOTICE,
            super::super::BROADCAST,
        ] {
            assert_ne!(STARTUP_KEY, taken);
            assert_ne!(SHOW_RECOVERY_LOG, taken);
        }
        assert!((0x800..0x900).contains(&STARTUP_KEY));
    }

    #[test]
    fn showing_the_recovery_log_needs_an_exact_request() {
        let mut b = [0; HEADER_LEN + 1];
        let n = ShowRecoveryLog.encode(&mut b).unwrap();
        assert_eq!(n, HEADER_LEN);
        assert_eq!(ShowRecoveryLog::decode(&b[..n]), Err(BAD_MESSAGE));
        crate::header::set_txid(&mut b, 7).unwrap();
        assert_eq!(ShowRecoveryLog::decode(&b[..n]), Ok(ShowRecoveryLog));
        assert_eq!(ShowRecoveryLog::decode(&b), Err(BAD_MESSAGE));
        for bad in [
            header(OK, 0, STARTUP_KEY),
            header(-1, 0, SHOW_RECOVERY_LOG),
            header(OK, 1, SHOW_RECOVERY_LOG),
        ] {
            assert_eq!(ShowRecoveryLog::decode(&bad), Err(BAD_MESSAGE));
        }
    }

    #[test]
    fn the_legacy_shift_exchange_cannot_confirm_a_display_switch() {
        let request = header(OK, 0, SHOW_RECOVERY_LOG);
        assert_eq!(StartupKey::decode(&request), Err(BAD_MESSAGE));
        let unknown = header(crate::UNSUPPORTED, 0, SHOW_RECOVERY_LOG);
        assert_eq!(ShowRecoveryLog::decode(&unknown), Err(BAD_MESSAGE));

        let mut legacy = [0; HEADER_LEN + 1];
        StartupShift::Held.encode(&mut legacy).unwrap();
        set_txid(&mut legacy, 7).unwrap();
        assert_eq!(ShowRecoveryLog::decode(&legacy), Err(BAD_MESSAGE));
    }

    #[test]
    fn the_request_is_a_bare_header_and_nothing_else() {
        let mut b = [0; 64];
        let n = StartupKey.encode(&mut b).unwrap();
        assert_eq!(n, HEADER_LEN);
        assert_eq!(Header::decode(&b[..n]), Ok(Header::new(STARTUP_KEY)));
        assert_eq!(StartupKey::decode(&b[..n]), Ok(StartupKey));
        // With its transaction id, as a client sends it.
        set_txid(&mut b, 9).unwrap();
        assert_eq!(StartupKey::decode(&b[..n]), Ok(StartupKey));
        for len in 0..n {
            assert_eq!(StartupKey::decode(&b[..len]), Err(BAD_MESSAGE), "{len}");
        }
        for extra in 0..=255u8 {
            let mut longer = b[..n].to_vec();
            longer.push(extra);
            assert_eq!(StartupKey::decode(&longer), Err(BAD_MESSAGE));
        }
        assert_eq!(
            StartupKey::decode(&header(-1, 0, STARTUP_KEY)),
            Err(BAD_MESSAGE)
        );
        assert_eq!(
            StartupKey::decode(&header(OK, 1, STARTUP_KEY)),
            Err(BAD_MESSAGE)
        );
        assert_eq!(
            StartupKey::decode(&header(OK, 0, STARTUP_KEY + 1)),
            Err(BAD_MESSAGE)
        );
        assert_eq!(
            StartupKey::decode(&header(OK, 0, STARTUP_KEY)),
            Ok(StartupKey)
        );
        // An encoding needs room for its header.
        assert!(StartupKey.encode(&mut b[..HEADER_LEN - 1]).is_err());
    }

    #[test]
    fn each_answer_round_trips_as_one_byte() {
        for (answer, byte) in ALL.into_iter().zip([1u8, 2, 3]) {
            let mut b = [0; 64];
            let n = answer.encode(&mut b).unwrap();
            assert_eq!(n, HEADER_LEN + STARTUP_SHIFT_LEN);
            assert_eq!(b[HEADER_LEN], byte);
            assert_eq!(Header::decode(&b[..n]), Ok(Header::new(STARTUP_KEY)));
            assert_eq!(StartupShift::decode(&b[..n]), Ok(answer));
            for len in 0..n {
                assert_eq!(StartupShift::decode(&b[..len]), Err(BAD_MESSAGE), "{len}");
                assert!(answer.encode(&mut b[..len].to_vec()).is_err());
            }
            let mut longer = b[..n].to_vec();
            longer.push(0);
            assert_eq!(StartupShift::decode(&longer), Err(BAD_MESSAGE));
        }
        assert_eq!(StartupShift::Held.word(), "held");
        assert_eq!(StartupShift::NotHeld.word(), "not held");
        assert_eq!(StartupShift::NoKeyboard.word(), "no keyboard");
    }

    #[test]
    fn only_the_three_answer_bytes_decode() {
        for byte in 0..=255u8 {
            let mut msg: Vec<u8> = header(OK, 0, STARTUP_KEY).to_vec();
            msg.push(byte);
            let decoded = StartupShift::decode(&msg);
            match byte {
                1..=3 => assert_eq!(decoded.map(|a| a as u8), Ok(byte)),
                _ => assert_eq!(decoded, Err(BAD_MESSAGE), "byte {byte}"),
            }
        }
    }

    #[test]
    fn a_refusal_flags_or_another_ordinal_is_not_an_answer() {
        for (status, flags, ordinal) in [
            (-1, 0, STARTUP_KEY),
            (crate::NOT_FOUND, 0, STARTUP_KEY),
            (OK, 1, STARTUP_KEY),
            (OK, 0, STARTUP_KEY - 1),
            (OK, 0, crate::storage::OPEN_STORAGE),
        ] {
            let mut msg = header(status, flags, ordinal).to_vec();
            msg.push(1);
            assert_eq!(StartupShift::decode(&msg), Err(BAD_MESSAGE));
        }
        // A bare refusal is no answer either.
        assert_eq!(
            StartupShift::decode(&header(-1, 0, STARTUP_KEY)),
            Err(BAD_MESSAGE)
        );
        // The request is not an answer, and an answer is not a request.
        let mut b = [0; 32];
        let n = StartupKey.encode(&mut b).unwrap();
        assert_eq!(StartupShift::decode(&b[..n]), Err(BAD_MESSAGE));
        let n = StartupShift::Held.encode(&mut b).unwrap();
        assert_eq!(StartupKey::decode(&b[..n]), Err(BAD_MESSAGE));
    }
}
