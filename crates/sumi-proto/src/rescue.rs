//! The rescue hand-off (KuraFS stage 6, 6J-6; recovery spec "Entry and trust" and "Menu and
//! confirmation"): `init` tells the recovery console's login piece, `rescued`, why the start went
//! to rescue and what rescue may do to the disk, so the console can show
//! `boot: rescue for <cause>, access <access>` and start the menu with them.
//!
//! The channel is a bootstrap handle of `rescued`'s, named `rescue`
//! (`sumi_config::RESCUE_HANDOFF`), which `init` makes at each start of the node
//! `sumi_config::RESCUE_LOGIN`. `init` keeps the other end, writes one [`RescueBoot`] on it once
//! the rescue storage service has reported (at once for a start after that) and closes it. A
//! channel closed with no message says that `init` has nothing to tell. Nothing else holds
//! either end, so the message is `init`'s by construction (no stamp is needed).
//!
//! [`RescueBoot`] is an event (`txid` 0, status [`OK`], no flags) of two bytes after the header:
//! the cause, 1 to [`CAUSE_MAX`] (`sumi_rescue::Cause::byte`, fixed per cause), and the
//! access, 1 to [`ACCESS_MAX`] (`sumi_rescue::Access::byte`, fixed per mode
//! from 1). Every other byte, a nonzero `txid`, a status or anything more is
//! [`BAD_MESSAGE`], so the console never shows a cause it does not know as one it does.
//!
//! **The rescue identity** (KuraFS 6J-6b; owner ruling of 2026-12-19: the console runs as its
//! own unprivileged account, not as root): [`RESCUE_UID`] and [`RESCUE_GID`], with no
//! supplementary groups, are what every message of `rescued` and of each program it starts is
//! stamped with. `init` spawns `rescued` as it (`sumi_config::NodeIdentity::Rescue`), and the
//! programs inherit it, since `rescued` holds no identity authority. The numbers are fixed and
//! need no account service: `accountd` publishes no login service in rescue, and no account may have them.
//! The accounts files refuse a record that uses either (`sumi_accounts::files`), and the uid is
//! a system uid (below 1000), which `accountd` never hands to a new user. The gid lies below
//! the first group xtask numbers (100) and is not `admin`'s (10). So the file services' owner,
//! group and mode checks give the console what they give anyone: files open to everyone.

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, OK, Stamp, Status};

mod password;
pub use password::*;

/// The uid of the recovery console (see the module docs): a system uid no account has.
pub const RESCUE_UID: u32 = 90;
/// The gid of the recovery console's own group: no account's group, no listed group.
pub const RESCUE_GID: u32 = 90;
/// The name the console's programs see in `USER` and `LOGNAME`. No accounts file lists it.
pub const RESCUE_USER: &str = "rescue";

/// [`RescueBoot`] (past the power protocol's 0x1900–0x1901 and the lifecycle's 0x1910: like
/// them, a message from `init` to a service it started).
pub const BOOT: u32 = 0x1920;

/// The highest cause byte: `sumi_rescue::Cause::ALL` has 18 causes (`NoDefaultSystem`, KuraFS
/// 6L-2b, is 18).
pub const CAUSE_MAX: u8 = 18;
/// The highest access byte: `sumi_rescue::Access::ALL` has 7 modes.
pub const ACCESS_MAX: u8 = 7;

/// The body's length: the cause and the access.
pub const BOOT_LEN: usize = 2;

/// Why the start went to rescue, and what rescue may do (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RescueBoot {
    /// `sumi_rescue::Cause::byte`.
    pub cause: u8,
    /// `sumi_rescue::Access::byte`.
    pub access: u8,
}

impl RescueBoot {
    fn check(self) -> Result<Self, Status> {
        if (1..=CAUSE_MAX).contains(&self.cause) && (1..=ACCESS_MAX).contains(&self.access) {
            Ok(self)
        } else {
            Err(BAD_MESSAGE)
        }
    }
}

impl<'a> Body<'a> for RescueBoot {
    const ORDINAL: u32 = BOOT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u8(self.cause)?;
        w.u8(self.access)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        // An event: no transaction, no status.
        if h.status != OK || h.txid != 0 {
            return Err(BAD_MESSAGE);
        }
        RescueBoot {
            cause: r.u8()?,
            access: r.u8()?,
        }
        .check()
    }
}

codec!(RescueBoot);

/// One confirmed request on the private return channel. Only the current
/// `rescued` instance receives the sending endpoint, never a menu or shell.
/// Sending on this channel retires the entire recovery session. No disk
/// operation, reboot selection or login capability is representable here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Control {
    Rescan = 1,
    Restart = 2,
    ShutDown = 3,
}

/// Separate from the original one-way boot report. Version 1 is an
/// 18-byte event (16-byte header, version, action) with no handles or
/// reply. Cancellation before confirmation sends nothing. A malformed
/// event or closed channel cannot request an action. Once sent, a
/// confirmed action cannot be recalled. Older peers have no control
/// channel.
pub const CONTROL: u32 = 0x1921;

impl Control {
    /// Validate the kernel stamp against the supervised process. An
    /// inherited uid alone would also identify the recovery shell.
    pub fn receive(bytes: &[u8], handles: u32, stamp: Stamp, pid: u64) -> Result<Self, Status> {
        if handles != 0
            || pid == 0
            || stamp.pid != pid
            || stamp.uid != RESCUE_UID
            || stamp.gid != RESCUE_GID
            || stamp.ngroups != 0
        {
            return Err(BAD_MESSAGE);
        }
        Self::decode(bytes)
    }
}

impl<'a> Body<'a> for Control {
    const ORDINAL: u32 = CONTROL;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(1)?;
        w.u8(*self as u8)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK || h.txid != 0 || h.flags != 0 || r.u8()? != 1 {
            return Err(BAD_MESSAGE);
        }
        match r.u8()? {
            1 => Ok(Self::Rescan),
            2 => Ok(Self::Restart),
            3 => Ok(Self::ShutDown),
            _ => Err(BAD_MESSAGE),
        }
    }
}

codec!(Control);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HEADER_LEN;
    use crate::header::set_txid;
    use std::vec::Vec;

    #[test]
    fn the_legacy_boot_report_cannot_request_a_rescan() {
        // The payload can match a version 1 rescan byte for byte.
        let mut b = [0; HEADER_LEN + BOOT_LEN];
        RescueBoot {
            cause: 1,
            access: 1,
        }
        .encode(&mut b)
        .unwrap();
        assert_eq!(Control::decode(&b), Err(BAD_MESSAGE));
    }

    #[test]
    fn control_requires_the_exact_event_and_current_console() {
        let console = Stamp {
            pid: 44,
            uid: RESCUE_UID,
            gid: RESCUE_GID,
            ..Stamp::default()
        };
        for action in [Control::Rescan, Control::Restart, Control::ShutDown] {
            let mut b = [0; HEADER_LEN + 3];
            let n = action.encode(&mut b).unwrap();
            assert_eq!(n, HEADER_LEN + 2);
            assert_eq!(Control::receive(&b[..n], 0, console, 44), Ok(action));
            for bad in [
                Stamp { pid: 45, ..console },
                Stamp { uid: 0, ..console },
                Stamp { gid: 0, ..console },
                Stamp {
                    ngroups: 1,
                    ..console
                },
            ] {
                assert_eq!(Control::receive(&b[..n], 0, bad, 44), Err(BAD_MESSAGE));
            }
            assert_eq!(Control::receive(&b[..n], 1, console, 44), Err(BAD_MESSAGE));
            assert_eq!(RescueBoot::decode(&b[..n]), Err(BAD_MESSAGE));
            assert_eq!(Control::decode(&b), Err(BAD_MESSAGE));
            for i in 0..n {
                assert_eq!(Control::decode(&b[..i]), Err(BAD_MESSAGE));
                let mut bad = b;
                bad[i] ^= 0x80;
                assert_eq!(Control::decode(&bad[..n]), Err(BAD_MESSAGE));
            }
        }
    }

    fn header(txid: u32, status: Status, flags: u32, ordinal: u32) -> Vec<u8> {
        let mut b = [0; HEADER_LEN];
        Header {
            txid,
            ordinal,
            status,
            flags,
        }
        .encode(&mut b)
        .unwrap();
        b.to_vec()
    }

    /// The ordinal is the one after the lifecycle's `STOP`, free: no other literal `u32`
    /// constant of the crate has its value.
    #[test]
    fn the_ordinal_is_free() {
        assert_eq!(BOOT, 0x1920);
        for taken in [
            crate::power::SCHEDULE,
            crate::power::CANCEL,
            crate::lifecycle::STOP,
            crate::storage::OPEN_STORAGE,
            crate::kura::rescue::STATUS,
        ] {
            assert_ne!(BOOT, taken);
        }
        // No other hex `u32` constant of the crate (every literal ordinal is one) is it.
        fn walk(dir: &std::path::Path, found: &mut std::vec::Vec<std::string::String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !path.ends_with("src/rescue.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for line in text.lines() {
                        let Some((_, value)) = line.trim().split_once(": u32 = 0x") else {
                            continue;
                        };
                        let hex: std::string::String = value
                            .chars()
                            .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                            .filter(|c| *c != '_')
                            .collect();
                        if matches!(u32::from_str_radix(&hex, 16), Ok(BOOT | CONTROL)) {
                            found.push(std::format!("{}: {line}", path.display()));
                        }
                    }
                }
            }
        }
        let mut found = std::vec::Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    /// Every pair of known bytes round-trips as two bytes after a header of `txid` 0.
    #[test]
    fn every_known_pair_round_trips() {
        for cause in 1..=CAUSE_MAX {
            for access in 1..=ACCESS_MAX {
                let m = RescueBoot { cause, access };
                let mut b = [0; 64];
                let n = m.encode(&mut b).unwrap();
                assert_eq!(n, HEADER_LEN + BOOT_LEN);
                assert_eq!(&b[HEADER_LEN..n], &[cause, access]);
                assert_eq!(Header::decode(&b[..n]), Ok(Header::new(BOOT)));
                assert_eq!(RescueBoot::decode(&b[..n]), Ok(m));
                for len in 0..n {
                    assert_eq!(RescueBoot::decode(&b[..len]), Err(BAD_MESSAGE), "{len}");
                    assert!(m.encode(&mut b[..len].to_vec()).is_err());
                }
                let mut longer = b[..n].to_vec();
                longer.push(0);
                assert_eq!(RescueBoot::decode(&longer), Err(BAD_MESSAGE));
            }
        }
    }

    /// Only causes 1–18 and modes 1–7 decode, and only those encode.
    #[test]
    fn every_other_byte_is_refused() {
        for cause in 0..=u8::MAX {
            for access in 0..=u8::MAX {
                let mut msg = header(0, OK, 0, BOOT);
                msg.extend([cause, access]);
                let known = (1..=CAUSE_MAX).contains(&cause) && (1..=ACCESS_MAX).contains(&access);
                let m = RescueBoot { cause, access };
                assert_eq!(RescueBoot::decode(&msg).is_ok(), known, "{cause} {access}");
                assert_eq!(m.encode(&mut [0; 64]).is_ok(), known, "{cause} {access}");
            }
        }
    }

    /// A request (nonzero `txid`), a refusal, flags or another ordinal is not the hand-off.
    #[test]
    fn only_a_plain_event_is_the_hand_off() {
        for (txid, status, flags, ordinal) in [
            (1, OK, 0, BOOT),
            (u32::MAX, OK, 0, BOOT),
            (0, -1, 0, BOOT),
            (0, crate::NOT_FOUND, 0, BOOT),
            (0, OK, 1, BOOT),
            (0, OK, 0, BOOT + 1),
            (0, OK, 0, crate::lifecycle::STOP),
        ] {
            let mut msg = header(txid, status, flags, ordinal);
            msg.extend([1, 1]);
            assert_eq!(
                RescueBoot::decode(&msg),
                Err(BAD_MESSAGE),
                "{txid} {status}"
            );
        }
        let mut b = [0; 32];
        let n = RescueBoot {
            cause: 3,
            access: 5,
        }
        .encode(&mut b)
        .unwrap();
        set_txid(&mut b, 4).unwrap();
        assert_eq!(RescueBoot::decode(&b[..n]), Err(BAD_MESSAGE));
        assert_eq!(
            RescueBoot::decode(&header(0, OK, 0, BOOT)),
            Err(BAD_MESSAGE)
        );
    }
}
