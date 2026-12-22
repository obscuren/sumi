//! Pool alerts on the wire (6I-11b; owner ruling 2026-12-19 (a), in the style of ZFS's zed,
//! and "Admins only" of the same day; invariant K-I4), host-compiled: what `conn.rs` does with
//! an `ALERT` request, what the loop does on each tick and on every exit 5. The source is
//! `sumi-kurafs-serve`'s [`Alerts`], owned by the service's `Health`; the parked waits are a
//! [`Waiters`] keyed by connection, each with the header its deferred reply answers (as
//! `dir::watch`'s `WAIT`).
//!
//! - **Who may wait.** `ALERT` is taken on the same connections, with the same checks, as
//!   `NOTICE`: no handles, a transaction id, a stamped sender; a connection on `/home` itself
//!   (`Node::Homes`) with normal access, whose identity is the sender's own stamp. The uid whose
//!   notice count a wake carries is the stamp's, never anything in the message.
//! - **Audience.** The stamp's identity also decides the audience (`admins.rs`): a session
//!   `privd`'s `kura.maintenance` rule matches is an administrator's and gets every class;
//!   any other gets Degraded, ReadOnly and Stopped only, from its own feed and sequence. The
//!   audience is decided at each request and kept with a parked wait.
//! - **Parking.** A wait the source cannot answer yet is parked (`Waiters::wait` answers
//!   first), at most one per connection and [`PARKED_PER_UID`] per uid; one more is `BUSY`.
//!   Each parked wait is counted in the connection's measured cost
//!   (`open::tests::connection_cost_is_measured`), and a closed connection's wait is dropped
//!   (`Kurafsd::closed`).
//! - **Each tick** ([`tick`]): the shown public state (`Fs::state`, with the read-only warning)
//!   and the validated wall time (zero when unknown) feed `Alerts::observe_state`; then, if
//!   `Alerts::changes` moved since the last tick, every parked wait the source can now answer
//!   is answered. The tick runs at the top of every loop pass, so also after the last pass's
//!   health turn, whose owner notice bumps move `changes` but raise no alert.
//! - **Every exit 5 while serving** ([`fail`]): `Alerts::fail` records Stopped (and drops
//!   damage noted since the last tick), and every parked wait is answered with it before the
//!   exit. A wait that already saw a standing Stopped gets no repeat (K-I4): its connection
//!   dies with the process.

use sumi_abi::{Error, Stamp};
use sumi_kurafs_serve::health::{Alerts, Health, Instances, Waited, Waiters, Woken};
use sumi_kurafs_serve::{Fs, Node};
use sumi_proto::header::Header;
use sumi_proto::kura::{PoolState, Wait, Wake};
use sumi_proto::{BAD_MESSAGE, BUSY, Status, dir, from_error};
use sumi_ramfs::Who;

use crate::admins::Admins;
use crate::open::{At, Conn};

/// The parked waits one uid may hold at once (a session needs one or two); one more is `BUSY`,
/// so no user can make the loop's answer pass long, or crowd out another user's waits.
pub const PARKED_PER_UID: usize = 8;

/// The parked waits, each with the request header its deferred reply answers.
pub type Parked = Waiters<Header>;

/// No wait parked yet, with the service's caps.
pub fn parked() -> Parked {
    Waiters::new(PARKED_PER_UID)
}

/// One `ALERT` request on connection `conn` (`c`), sent as `stamp` with `handles` handles:
/// `Some(wake)` to reply now, `None` when it is parked, or the status to reply with.
#[allow(clippy::too_many_arguments)]
pub fn request(
    alerts: &Alerts,
    parked: &mut Parked,
    admins: &Admins,
    conn: u64,
    c: &Conn,
    header: &Header,
    msg: &[u8],
    stamp: &Stamp,
    handles: usize,
) -> Result<Option<Wake>, Status> {
    if handles != 0 || header.txid == 0 || stamp.pid == 0 {
        return Err(BAD_MESSAGE);
    }
    let who = Who::from_stamp(stamp);
    if c.at != At::Tree(Node::Homes) || c.access != dir::Access::Normal || who != c.who {
        return Err(from_error(Error::AccessDenied));
    }
    let wait = Wait::decode(msg)?;
    let audience = admins.audience(&who);
    match parked.wait(alerts, audience, conn, who.uid, wait, *header) {
        Waited::Now(wake, _) => Ok(Some(wake)),
        Waited::Parked => Ok(None),
        Waited::Busy(_) => Err(BUSY),
    }
}

/// Run before arming the timer on every pass, including during an approval
/// hold. This samples only recorded evidence and the owner's notice count.
/// Discovery and durable events have separate, hold-aware turns.
pub fn dispatch<D: sumi_kurafs::Disk>(
    fs: &mut Fs<D>,
    health: &mut Health,
    parked: &mut Parked,
    seen: &mut u64,
    mono: u64,
    utc: u64,
) -> Vec<Woken<Header>> {
    health.observe(fs.pool(), utc);
    fs.set_read_only_warning(health.read_only().is_some());
    tick(health.alerts_mut(), parked, seen, fs.state(), mono, utc)
}

/// The loop's tick: the shown public `state` fed to the source at monotonic `mono` and
/// validated `utc` (zero when unknown); then, if its `changes` moved since `seen`, every
/// parked wait it can answer, removed.
fn tick(
    alerts: &mut Alerts,
    parked: &mut Parked,
    seen: &mut u64,
    state: PoolState,
    mono: u64,
    utc: u64,
) -> Vec<Woken<Header>> {
    // As the public `Health` row: only a healthy or degraded pool takes writes.
    alerts.observe_state(state, state.refuses_writes(), mono, utc);
    // By `changes`, never by what `observe_state` returned: an owner's notice count goes up
    // inside the health turn (`Health::turn` records the notice) with no alert, and a wait on
    // it would otherwise stay parked until some unrelated alert.
    if core::mem::replace(seen, alerts.changes()) == alerts.changes() {
        return Vec::new();
    }
    parked.ready(alerts)
}

/// The service is about to exit with 5: Stopped recorded (once per start, whatever the rate
/// limit says), then every parked wait it answers, removed.
pub fn fail(alerts: &mut Alerts, parked: &mut Parked, mono: u64, utc: u64) -> Vec<Woken<Header>> {
    alerts.fail(mono, utc);
    parked.ready(alerts)
}

/// This run's alert instances, one per audience, nonzero and distinct (`Instances::new`):
/// from 16 `random` bytes, or, if the kernel gave none, from the monotonic clock at start, so
/// a restart still differs from the run before it.
pub fn instances(random: Option<[u8; 16]>, mono: u64) -> Instances {
    let (everyone, admins) = match random {
        Some(b) => {
            let (lo, hi) = b.split_at(8);
            let word = |x: &[u8]| u64::from_le_bytes(x.try_into().unwrap_or_default());
            (word(lo), word(hi))
        }
        None => {
            let n = mono ^ 0x9e37_79b9_7f4a_7c15;
            (n, n.rotate_left(32))
        }
    };
    Instances::new(everyone, admins)
}

#[cfg(test)]
mod tests;
