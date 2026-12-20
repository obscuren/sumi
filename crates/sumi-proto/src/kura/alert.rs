//! Immediate pool alerts (owner ruling 2026-12-19 (a), in the style of
//! ZFS's zed). A client parks a [`Wait`] on its own stamped personal
//! /home connection, as for `NOTICE`; the service answers it with a
//! [`Wake`] once there is something new, as `dir::watch` does with a
//! deferred reply, so no alert can fill another connection's channel.
//!
//! An [`Alert`] names nothing and counts nothing about anyone's files: a
//! class, the public pool state (as in `Row::Health`), the read-only
//! warning, a time and, for the state classes only, how many public
//! state transitions of its class the rate limit dropped (zero for
//! Damage). File notices still reach only their owner, through `NOTICE`; a
//! wake only says that the caller's own notice count went up.
//!
//! The service starts each run with a random nonzero `instance`, and
//! numbers its alerts from 1. A client sends the last instance and
//! sequence it saw; instance zero only registers (no replay).
use super::{BAD_MESSAGE, Body, Header, OK, PoolState, Reader, Status, Writer, codec};
use crate::HEADER_LEN;

pub mod follow;

/// On a stamped personal /home connection only, like `NOTICE`.
pub const ALERT: u32 = 0x1128;

/// [`Wait::flags`]: answer at once, even with nothing new.
pub const NOWAIT: u8 = 1;

/// The shown pool state entered Degraded.
pub const DEGRADED: u8 = 1;
/// The pool failed or maintenance stopped it.
pub const STOPPED: u8 = 2;
/// The shown pool state entered read-only.
pub const READ_ONLY: u8 = 3;
/// Damage without a good copy: a file, metadata or a saved version, an
/// unresolved scrub, or repeated damage on the device. Classes 0 and 5
/// to 255 are reserved; decoders accept them and clients ignore them.
pub const DAMAGE: u8 = 4;

const ALERT_LEN: usize = 8 + 4 + 8 + 4;
const WAKE_LEN: usize = 3 * 8 + 2 + ALERT_LEN;
/// The longest message: a [`Wake`] that carries an alert.
pub const MAX: usize = HEADER_LEN + WAKE_LEN;

/// A client's request: answer once there is an alert after `after` of
/// `instance`, or the caller's notice count is above `notices`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Wait {
    /// Zero to register: the answer says where the service stands.
    pub instance: u64,
    /// The last alert sequence seen in `instance`.
    pub after: u64,
    /// The caller's notice count last seen in `instance`.
    pub notices: u64,
    pub flags: u8,
}
impl Wait {
    fn valid(&self) -> bool {
        self.flags & !NOWAIT == 0 && (self.instance != 0 || self.after == 0 && self.notices == 0)
    }
}
impl<'a> Body<'a> for Wait {
    const ORDINAL: u32 = ALERT;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.instance)?;
        w.u64(self.after)?;
        w.u64(self.notices)?;
        w.u8(self.flags)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let q = Self {
            instance: r.u64()?,
            after: r.u64()?,
            notices: r.u64()?,
            flags: r.u8()?,
        };
        if h.status != OK || !q.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(q)
    }
}
codec!(Wait);

/// One pool alert. The service sends `pool` 0 (one pool per service for
/// now); decoders accept any value, so more pools need no wire change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Alert {
    /// From 1 in each service instance.
    pub seq: u64,
    pub pool: u8,
    pub class: u8,
    /// The public pool state when the alert was raised.
    pub state: PoolState,
    /// New writes are refused. Required for read-only, stopped and
    /// unavailable pools, as in `Row::Health`.
    pub read_only: bool,
    /// Validated UTC nanoseconds, zero when unknown.
    pub utc: u64,
    /// State-class transitions the rate limit dropped before this one.
    /// Always zero for [`DAMAGE`]: a count of damage would tell users
    /// about other users' files.
    pub suppressed: u32,
}
// The lines for a public state, shared by its alert ([`Alert::text`]) and
// the login catch-up ([`follow::state_text`]).
/// Degraded's line.
const DEGRADED_TEXT: &str = "Storage degraded";
/// Stopped's line.
const STOPPED_TEXT: &str = "Storage stopped";
/// Read-only's line.
const READ_ONLY_TEXT: &str = "Storage read-only";

impl Alert {
    /// One line for a panel or console; None for a reserved class.
    pub fn text(&self) -> Option<&'static str> {
        match self.class {
            DEGRADED => Some(DEGRADED_TEXT),
            STOPPED => Some(STOPPED_TEXT),
            READ_ONLY => Some(READ_ONLY_TEXT),
            DAMAGE => Some("Storage damage found"),
            _ => None,
        }
    }
    fn valid(&self) -> bool {
        // A Damage count would be a count of files (K-I4): fail closed.
        self.seq != 0
            && (self.read_only || !self.state.refuses_writes())
            && (self.class != DAMAGE || self.suppressed == 0)
    }
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.seq)?;
        w.u8(self.pool)?;
        w.u8(self.class)?;
        w.u8(self.state as u8)?;
        w.bool(self.read_only)?;
        w.u64(self.utc)?;
        w.u32(self.suppressed)
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        let a = Self {
            seq: r.u64()?,
            pool: r.u8()?,
            class: r.u8()?,
            state: PoolState::get(r)?,
            read_only: r.bool()?,
            utc: r.u64()?,
            suppressed: r.u32()?,
        };
        if !a.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(a)
    }
}

/// The service's answer to a [`Wait`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Wake {
    /// The service's instance, never zero.
    pub instance: u64,
    /// The newest alert sequence in `instance`, zero before the first.
    pub latest: u64,
    /// The caller's own notice count. Fetch notices through `NOTICE`.
    pub notices: u64,
    /// Alerts after the caller's `after` were overwritten before this one.
    pub lost: bool,
    /// The oldest alert the caller has not seen, if any.
    pub alert: Option<Alert>,
}
impl Wake {
    fn valid(&self) -> bool {
        self.instance != 0
            && match self.alert {
                Some(a) => a.seq <= self.latest,
                None => !self.lost,
            }
    }
}
impl<'a> Body<'a> for Wake {
    const ORDINAL: u32 = ALERT;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.u64(self.instance)?;
        w.u64(self.latest)?;
        w.u64(self.notices)?;
        w.bool(self.lost)?;
        w.bool(self.alert.is_some())?;
        match &self.alert {
            Some(a) => a.write(w),
            None => Ok(()),
        }
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let mut k = Self {
            instance: r.u64()?,
            latest: r.u64()?,
            notices: r.u64()?,
            lost: r.bool()?,
            alert: None,
        };
        if r.bool()? {
            k.alert = Some(Alert::read(r)?);
        }
        if !k.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(k)
    }
}
codec!(Wake);
