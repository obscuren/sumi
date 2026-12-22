//! Export sessions (KuraFS stage 6, step 6K-5; recovery spec "Entry and trust": "Acquire
//! exclusive, narrowly scoped write authority only for the confirmed operation. Close stale
//! views and revalidate device identity, media generation, selected roots and maintenance
//! guards before writing. A changed target invalidates consent."; invariant K-E3).
//!
//! A session revalidates with two things: the disk's identity digest ([`super::admit`]
//! module docs; since 6K-1b it binds the driver's medium generation), read again before the
//! session opens and before every write phase, and the export disk's driver ending every
//! client connection on a medium change it sees (6K-1, invariant D17), so a replug inside a
//! session answers `Gone`. A swap the driver never sees between [`super::inspect`] and
//! [`super::Candidate::admit`] (two connections), with the identity sectors unchanged, is not
//! seen (the [`super::admit`] module docs say why).
//!
//! A [`Session`] is what [`super::Candidate::admit`] gives for a disk the operator consented
//! to. It holds the export disk's device (opened with write rights) and binds the
//! [`Identity`] the operator confirmed. Its lifetime:
//!
//! - **Admitted.** It holds the device and nothing has been read through it but admission's
//!   own inspection. [`Session::open`] must come before the consent expires
//!   ([`super::CONSENT_TTL_NS`]); after that the session is [`SessionState::Expired`] and the
//!   device is dropped.
//! - **Open.** [`Session::open`] reads the identity again, then hands out the one destination
//!   the session will ever give: a [`FatDestination`] over a [`Guarded`] device, opened for
//!   writing ([`super::Access::Write`]) or read-only for checking
//!   ([`FatDestination::open_to_check`], [`super::Access::Check`]); opening the volume probes
//!   it again and refuses a Kura pool or, for writing, a dirty volume. It goes to
//!   [`super::prepare`] or [`super::check`], then to [`super::execute_watched`].
//!   ([`Session::open_device`] gives the [`Guarded`] device alone.) A Kura export disk
//!   ([`super::Format::Kura`], 6K-4b, K-E4) is opened with [`Session::open_kura`] instead: a
//!   [`super::KuraDestination`] over the same [`Guarded`] device, its pool found and checked
//!   again (a pool that is no longer an export disk, found elsewhere or of another UUID is
//!   [`Stale::Changed`]); each call refuses the other format ([`SessionError::Format`]).
//! - **Done.** The destination was closed or dropped (the engine closes it at the end of a
//!   run): the device is released. Another export needs a new admission.
//! - **Stale.** The device stopped being the confirmed disk, at the open (its identity read
//!   differently or not at all, or opening its volume refused it) or later. Nothing more is
//!   read or written through it, even if it answers again; the engine sees the disk as gone
//!   ([`super::Stop::DestinationLost`]), and the disk must be admitted again.
//!
//! # Revalidation before every write phase
//!
//! [`Guarded`] is the device below the FAT volume. A *write phase* is the run of writes
//! between two flushes: the unit `sumi-fat` orders its writes in (every barrier it keeps is a
//! flush) and the engine's batches end in. Before the first write after the session opened,
//! and before the first write after every flush, [`Guarded`] reads the identity sectors again
//! (at most three sectors, [`super::admit`] module docs) and compares their digest with the
//! bound identity; only then does the write go on. A different digest makes the session
//! [`Stale::Changed`] and the write, and everything after it, is refused with
//! [`DeviceError::Gone`]; a read that fails during the check makes it
//! [`Stale::Unconfirmed`]; a device that answers `Gone` at any time (a replug: the driver ends
//! the connection) makes it [`Stale::Lost`]. A check-only session refuses every write and
//! flush at this layer too.
//!
//! A final verification can read before the next write phase. Recheck
//! identity on that first read after a flush as well. A swap must stop
//! the job as a stale session, even if the new disk holds identical files.
//! A read check never grants the next write.
//!
//! Within one phase the session relies on its exclusive write connection: `sumi-blk` admits
//! one writer alone (6J-5), and a detach is to end that connection. A medium swapped in the
//! middle of a phase without the driver noticing would take that phase's writes; the next
//! phase is refused.
//!
//! # One export disk
//!
//! [`Sessions`] keeps at most one session holding the export disk (Q8: one export disk),
//! bound to its owner: a second admission is [`super::AdmitRefusal::Busy`] while one is
//! admitted, open, or stale with its [`Guarded`] device still held by a run (the device is
//! the driver's one writer until it drops); only the owner reaches it, and it ends when the
//! owner asks, when the owner's connection closes, or when it expires. The busy check comes
//! before the write device is opened.
//!
//! # What 6K-1 must wire (no `blk1` exists before it)
//!
//! (Wired: 6K-1a the driver, the configuration and the boot, 6K-1b `kurafsd`'s side, its
//! `export.rs`; the list is kept as the contract it was built to. The replug item is met for
//! changes the driver signals only: a swap it does not see is still not seen, so the gap is
//! narrowed, not closed.)
//!
//! - `devd` binds the second virtio-blk device at [`super::EXPORT_NODE`]. K10's raw-disk rule
//!   (`sumi_config`'s `check_raw_disk`) must keep `/dev/blk1`, any path below it and any path
//!   holding it out of every view but the rescue `kurafsd`'s exact keep, as it does for
//!   `/dev/blk0` (K-R4's console "with no raw device" relies on it); `rescue.conf`'s `ns` and
//!   K-R3's `sumi_config::rescue_stage` must allow it for the rescue `kurafsd` alone. The
//!   normal `kurafsd` never keeps it.
//! - A `sumi_fat::Device` over `BlkDisk` for `/dev/blk1` (`DiskError` mapped one to one onto
//!   [`DeviceError`], a closed or timed-out channel `Gone`). [`super::inspect`] gets one opened
//!   without `WRITE`, which is closed after; [`super::Candidate::admit`] (or
//!   [`Sessions::admit`]) gets an opener that opens a new one with `WRITE`, which it calls
//!   only after the consent and the busy check passed. The blk0 device stays read-only behind
//!   `ReadOnlyDisk` (K-R2) and is never handed to admission.
//! - [`super::Context`] from the mounted pool: `/dev/blk0` and the pool's UUID.
//! - A detach or media change of `blk1` must end the driver's client connections (`Gone`), so
//!   a replug is seen at once and not only at the next phase; `sumi-blk`'s `GetInfo` is asked
//!   once at open, so a capacity change alone is not seen.
//! - A media generation or attach counter that the driver reports for `blk1`, bound into
//!   [`Identity`] and compared wherever the digest is, so a same-disk replug between
//!   inspection and admission is seen too, as far as the driver sees it (6K-1b: a medium
//!   change virtio-blk signals; a same-size backing swap stays unseen).
//! - The owner key of the connection that admitted, [`Sessions::connection_closed`] on its
//!   close and [`Sessions::expire`] from the clock.
//! - 6K-6 then adds the wire requests (inspect, consent, run) and the console's confirmation.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use sumi_fat::{Device, DeviceError};
use sumi_tz::Rule;

use super::admit::{Access, AdmitRefusal, Candidate, Consent, Context, Format, Identity};
use super::fat::{FatDestination, OpenRefusal};
use super::kura::{ExportOwner, KuraDestination};

/// Where a session stands (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// Admitted; its destination not opened yet.
    Admitted,
    /// Its destination is out.
    Open,
    /// Its destination (or [`Guarded`] device) was closed or dropped; the device is released.
    Done,
    /// Not opened before the consent expired; the device is released.
    Expired,
    /// The disk is no longer the confirmed one: nothing more is read or written.
    Stale(Stale),
}

impl SessionState {
    /// Admitted or open.
    pub fn live(&self) -> bool {
        matches!(self, SessionState::Admitted | SessionState::Open)
    }
}

/// Why a session went stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stale {
    /// The identity sectors read differently, or opening the volume refused it (a Kura pool,
    /// a volume that became dirty under a writing session, FAT copies that now disagree):
    /// another disk, or this one changed by someone else.
    Changed,
    /// The device answered `Gone` (removed or replugged).
    Lost,
    /// The identity could not be read again (a device error during the check).
    Unconfirmed,
}

/// Why [`Session::open`] gave no destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    /// The destination was given already (one per session) or the session ended.
    NotAdmitted,
    /// The consent expired before the destination was opened: ask again.
    Expired,
    /// The disk is not the confirmed one any more.
    Stale(Stale),
    /// The disk is of the other format: [`Session::open`] gives a FAT32 destination and
    /// [`Session::open_kura`] a Kura one ([`Identity::format`]). Nothing was read; the session
    /// is as it was.
    Format,
}

const ADMITTED: u8 = 0;
const OPEN: u8 = 1;
const DONE: u8 = 2;
const EXPIRED: u8 = 3;
const CHANGED: u8 = 4;
const LOST: u8 = 5;
const UNCONFIRMED: u8 = 6;

/// The state a session and its guarded device share.
#[derive(Debug, Default)]
struct Shared {
    state: AtomicU8,
    checks: AtomicU32,
    /// A [`Guarded`] device exists: the session's writer is still open.
    held: AtomicBool,
}

impl Shared {
    fn get(&self) -> SessionState {
        match self.state.load(Ordering::Acquire) {
            ADMITTED => SessionState::Admitted,
            OPEN => SessionState::Open,
            DONE => SessionState::Done,
            EXPIRED => SessionState::Expired,
            CHANGED => SessionState::Stale(Stale::Changed),
            LOST => SessionState::Stale(Stale::Lost),
            _ => SessionState::Stale(Stale::Unconfirmed),
        }
    }

    /// Moves `from` to `to`; false when the state was not `from`.
    fn change(&self, from: u8, to: u8) -> bool {
        self.state
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Latches a stale state unless one is latched already.
    fn stale(&self, why: Stale) {
        let to = match why {
            Stale::Changed => CHANGED,
            Stale::Lost => LOST,
            Stale::Unconfirmed => UNCONFIRMED,
        };
        let mut now = self.state.load(Ordering::Acquire);
        while now < CHANGED {
            match self
                .state
                .compare_exchange_weak(now, to, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return,
                Err(seen) => now = seen,
            }
        }
    }

    fn is_stale(&self) -> bool {
        self.state.load(Ordering::Acquire) >= CHANGED
    }
}

/// What a device error at the identity check makes the session.
fn stale_for(e: DeviceError) -> Stale {
    if e == DeviceError::Gone {
        Stale::Lost
    } else {
        Stale::Unconfirmed
    }
}

/// An admitted export disk (module docs).
#[derive(Debug)]
pub struct Session<Dv: Device> {
    identity: Identity,
    access: Access,
    owner: u64,
    expires_ns: u64,
    dev: Option<Dv>,
    shared: Arc<Shared>,
    /// Its owner ended it while its destination was out ([`Sessions::end`]).
    ended: bool,
}

impl<Dv: Device> Session<Dv> {
    pub(crate) fn new(
        identity: Identity,
        access: Access,
        dev: Dv,
        owner: u64,
        expires_ns: u64,
    ) -> Self {
        Session {
            identity,
            access,
            owner,
            expires_ns,
            dev: Some(dev),
            shared: Arc::default(),
            ended: false,
        }
    }

    /// The disk the operator confirmed.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// What the consent allows.
    pub fn access(&self) -> Access {
        self.access
    }

    /// Whom the session belongs to.
    pub fn owner(&self) -> u64 {
        self.owner
    }

    /// Where the session stands now; a run holding its [`Guarded`] device changes it (a
    /// stale disk, or the destination dropped).
    pub fn state(&self) -> SessionState {
        self.shared.get()
    }

    /// Whether it still holds the export disk: admitted, open, or its [`Guarded`] device not
    /// yet dropped (a stale session's run may still hold it).
    pub fn holds_disk(&self) -> bool {
        self.state().live() || self.shared.held.load(Ordering::Acquire)
    }

    /// How many write phases the guard checked, excluding read checks.
    pub fn checks(&self) -> u32 {
        self.shared.checks.load(Ordering::Relaxed)
    }

    /// Releases the device of a session not yet opened once its consent expired; true when
    /// it did.
    pub fn expire(&mut self, now_ns: u64) -> bool {
        if now_ns >= self.expires_ns && self.shared.change(ADMITTED, EXPIRED) {
            self.dev = None;
            return true;
        }
        false
    }

    /// Reads the identity again and gives the session's [`Guarded`] device (module docs), for
    /// a destination of the caller's; [`Session::open`] is this and the FAT volume. Reads
    /// only. One device per session.
    pub fn open_device(&mut self, now_ns: u64) -> Result<Guarded<Dv>, SessionError> {
        if self.expire(now_ns) {
            return Err(SessionError::Expired);
        }
        let Some(mut dev) = self.dev.take() else {
            return Err(match self.state() {
                SessionState::Expired => SessionError::Expired,
                SessionState::Stale(s) => SessionError::Stale(s),
                _ => SessionError::NotAdmitted,
            });
        };
        let id = &self.identity;
        let why = match id.current(&mut dev) {
            Ok(d) if d == id.digest => None,
            Ok(_) => Some(Stale::Changed),
            Err(e) => Some(stale_for(e)),
        };
        if let Some(why) = why {
            self.shared.stale(why);
            return Err(SessionError::Stale(why));
        }
        if !self.shared.change(ADMITTED, OPEN) {
            return Err(SessionError::NotAdmitted);
        }
        self.shared.held.store(true, Ordering::Release);
        Ok(Guarded {
            dev,
            identity: self.identity.clone(),
            write: self.access == Access::Write,
            fresh: Some(Access::Check),
            shared: self.shared.clone(),
        })
    }

    /// Gives the session's one destination (module docs): [`Session::open_device`], then the
    /// FAT volume on it, which probes it again; `zone` turns source times into the local
    /// times FAT stores. Reads only. A volume that no longer opens as admitted (a Kura pool,
    /// another layout, FAT copies that disagree, a dirty volume under a writing session) is
    /// [`Stale::Changed`]; a device error there is [`Stale::Lost`] or [`Stale::Unconfirmed`].
    pub fn open(
        &mut self,
        zone: Rule,
        now_ns: u64,
    ) -> Result<FatDestination<Guarded<Dv>>, SessionError> {
        if self.identity.format != Format::Fat32 {
            return Err(SessionError::Format);
        }
        let guarded = self.open_device(now_ns)?;
        let r = match self.access {
            Access::Write => FatDestination::open(guarded, zone),
            Access::Check => FatDestination::open_to_check(guarded, zone),
        };
        let id = &self.identity;
        let admitted = (id.offset, id.len, id.layout);
        let why = match r {
            Ok(d) if d.placed() == admitted => return Ok(d),
            Ok(_) => Stale::Changed,
            Err(OpenRefusal::Device(e)) => stale_for(e),
            // Admission opened it this way: any refusal now is a disk that changed.
            Err(_) => Stale::Changed,
        };
        self.shared.stale(why);
        Err(SessionError::Stale(why))
    }

    /// Gives the session's one destination on a Kura export disk (6K-4b, invariant K-E4):
    /// [`Session::open_device`], then the pool on it, which is found and checked again
    /// ([`KuraDestination::open`], or [`KuraDestination::open_to_check`] for a check session).
    /// What the export makes for itself belongs to `ours`; `now_ns` is the time of every
    /// change and commit. Reads only (the pool's writable open may settle what its last
    /// session left, through the guarded device). A pool that no longer opens as admitted (not
    /// an export disk any more, found elsewhere, another pool's UUID, or one this build cannot
    /// write) is [`Stale::Changed`]; a device error there is [`Stale::Lost`] or
    /// [`Stale::Unconfirmed`].
    pub fn open_kura(
        &mut self,
        ours: ExportOwner,
        now_ns: u64,
    ) -> Result<KuraDestination<Guarded<Dv>>, SessionError> {
        self.open_kura_at(ours, now_ns, now_ns)
    }

    /// [`Session::open_kura`] with two clocks (KuraFS 6K-6a): `now_ns` on the consent's clock,
    /// for its age (in `kurafsd` the monotonic clock), and `wall_ns`, the UTC time the pool
    /// on the export disk takes for its changes and commits. `open_kura` gives both one
    /// value, for a caller whose consent is dated on the wall clock.
    pub fn open_kura_at(
        &mut self,
        ours: ExportOwner,
        now_ns: u64,
        wall_ns: u64,
    ) -> Result<KuraDestination<Guarded<Dv>>, SessionError> {
        if self.identity.format != Format::Kura {
            return Err(SessionError::Format);
        }
        let guarded = self.open_device(now_ns)?;
        let id = &self.identity;
        let r = KuraDestination::open_confirmed(guarded, ours, wall_ns, self.access, id);
        let admitted = (id.offset, id.len, id.layout);
        let why = match r {
            Ok(d) if d.placed() == admitted && d.uuid() == id.pool => return Ok(d),
            Ok(_) => Stale::Changed,
            Err(OpenRefusal::Device(e)) => stale_for(e),
            Err(_) => Stale::Changed,
        };
        self.shared.stale(why);
        Err(SessionError::Stale(why))
    }
}

/// The export disk's device as a session hands it to the FAT volume: it checks the disk's
/// identity before every write phase and refuses everything once the session is stale
/// (module docs).
#[derive(Debug)]
pub struct Guarded<Dv: Device> {
    dev: Dv,
    identity: Identity,
    /// The session may write.
    write: bool,
    /// What has been checked since the last flush. Opening checks for
    /// reads. Each write phase still needs its own fresh identity check.
    fresh: Option<Access>,
    shared: Arc<Shared>,
}

impl<Dv: Device> Guarded<Dv> {
    /// A device answer, latching [`Stale::Lost`] on `Gone`.
    fn seen<T>(&self, r: Result<T, DeviceError>) -> Result<T, DeviceError> {
        if matches!(r, Err(DeviceError::Gone)) {
            self.shared.stale(Stale::Lost);
        }
        r
    }

    fn live(&self) -> Result<(), DeviceError> {
        if self.shared.is_stale() {
            Err(DeviceError::Gone)
        } else {
            Ok(())
        }
    }
}

impl<Dv: Device> Device for Guarded<Dv> {
    /// Also used before crediting earlier copies at Run. A disk may
    /// change during review without a later write to reveal the swap.
    fn revalidate(&mut self) -> Result<(), DeviceError> {
        self.live()?;
        let id = &self.identity;
        match id.current(&mut self.dev) {
            Ok(d) if d == id.digest => Ok(()),
            Ok(_) => {
                self.shared.stale(Stale::Changed);
                Err(DeviceError::Gone)
            }
            Err(e) => {
                self.shared.stale(stale_for(e));
                Err(DeviceError::Gone)
            }
        }
    }

    fn size(&self) -> u64 {
        self.dev.size()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        self.live()?;
        if self.fresh.is_none() {
            self.revalidate()?;
            self.fresh = Some(Access::Check);
        }
        let r = self.dev.read(off, buf);
        self.seen(r)
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        self.live()?;
        if !self.write {
            return Err(DeviceError::Io);
        }
        if self.fresh != Some(Access::Write) {
            self.shared.checks.fetch_add(1, Ordering::Relaxed);
            self.revalidate()?;
            self.fresh = Some(Access::Write);
        }
        let r = self.dev.write(off, buf);
        self.seen(r)
    }

    fn flush(&mut self) -> Result<(), DeviceError> {
        self.live()?;
        if !self.write {
            return Err(DeviceError::Io);
        }
        // The next write starts a new phase, checked again.
        self.fresh = None;
        let r = self.dev.flush();
        self.seen(r)
    }

    fn generation(&self) -> Option<u64> {
        self.dev.generation()
    }
}

impl<Dv: Device> Drop for Guarded<Dv> {
    fn drop(&mut self) {
        // A stale state stays: it says why the session ended.
        self.shared.change(OPEN, DONE);
        self.shared.held.store(false, Ordering::Release);
    }
}

/// The one export session (module docs, "One export disk").
#[derive(Debug)]
pub struct Sessions<Dv: Device> {
    slot: Option<Session<Dv>>,
}

impl<Dv: Device> Default for Sessions<Dv> {
    fn default() -> Self {
        Sessions { slot: None }
    }
}

impl<Dv: Device> Sessions<Dv> {
    /// [`Candidate::admit`], unless a session holds the export disk ([`AdmitRefusal::Busy`],
    /// checked before `open` is called); a session that let it go is forgotten first.
    pub fn admit(
        &mut self,
        candidate: Candidate,
        consent: Consent,
        open: impl FnOnce() -> Result<Dv, DeviceError>,
        ctx: &Context<'_>,
        owner: u64,
        now_ns: u64,
    ) -> Result<&mut Session<Dv>, AdmitRefusal> {
        self.expire(now_ns);
        if self.slot.is_some() {
            return Err(AdmitRefusal::Busy);
        }
        let s = candidate.admit(consent, open, ctx, owner, now_ns)?;
        Ok(self.slot.insert(s))
    }

    /// The live session, for its owner only.
    pub fn get(&mut self, owner: u64) -> Option<&mut Session<Dv>> {
        self.slot
            .as_mut()
            .filter(|s| s.owner == owner && !s.ended && s.state().live())
    }

    /// Whether a session holds the export disk ([`Session::holds_disk`]).
    pub fn busy(&self) -> bool {
        self.slot.as_ref().is_some_and(Session::holds_disk)
    }

    /// Ends `owner`'s session; true when there was one. An admitted session releases its
    /// device now. An open one's device is with its destination, which the run closes (6K-6's
    /// [`super::Watch`] stops the run when the owner goes, so the engine publishes what is
    /// staged and closes the disk cleanly): until then the owner no longer reaches it, but it
    /// still holds the export disk ([`Sessions::busy`]).
    pub fn end(&mut self, owner: u64) -> bool {
        let Some(s) = self.slot.as_mut().filter(|s| s.owner == owner && !s.ended) else {
            return false;
        };
        if s.holds_disk() && s.state() != SessionState::Admitted {
            s.ended = true;
        } else {
            self.slot = None;
        }
        true
    }

    /// The owner's connection closed: its session ends.
    pub fn connection_closed(&mut self, owner: u64) {
        self.end(owner);
    }

    /// When the admitted session's consent ends, if one waits to be opened, on the clock the
    /// consent was given on (in `kurafsd` the monotonic clock, `clock_get`): the caller calls
    /// [`Sessions::expire`] then (6K-1b: `kurafsd`'s loop waits until it).
    pub fn deadline(&self) -> Option<u64> {
        self.slot
            .as_ref()
            .filter(|s| s.state() == SessionState::Admitted)
            .map(|s| s.expires_ns)
    }

    /// Expires an admitted session past its consent and forgets one that let the disk go;
    /// `now_ns` is on the consent's clock (in `kurafsd` the monotonic clock).
    pub fn expire(&mut self, now_ns: u64) {
        if let Some(s) = self.slot.as_mut() {
            s.expire(now_ns);
            if !s.holds_disk() {
                self.slot = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::admit::{Format, Layout};
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cell::RefCell;
    use std::rc::Rc;

    /// A disk in memory the test keeps a hold of: it can change the bytes, the size, and make
    /// the next call answer `Gone`.
    #[derive(Clone, Default)]
    struct Mem(Rc<RefCell<(Vec<u8>, bool, usize)>>);

    impl Mem {
        fn new(len: usize) -> Self {
            let m = Mem::default();
            m.0.borrow_mut().0 = (0..len).map(|i| (i % 251) as u8).collect();
            m
        }
        fn poke(&self, at: usize) {
            self.0.borrow_mut().0[at] ^= 0xFF;
        }
        fn blip(&self) {
            self.0.borrow_mut().1 = true;
        }
        fn writes(&self) -> usize {
            self.0.borrow().2
        }
    }

    impl Device for Mem {
        fn size(&self) -> u64 {
            self.0.borrow().0.len() as u64
        }
        fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
            let mut m = self.0.borrow_mut();
            if core::mem::take(&mut m.1) {
                return Err(DeviceError::Gone);
            }
            let at = off as usize;
            buf.copy_from_slice(&m.0[at..at + buf.len()]);
            Ok(())
        }
        fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
            let mut m = self.0.borrow_mut();
            if core::mem::take(&mut m.1) {
                return Err(DeviceError::Gone);
            }
            let at = off as usize;
            m.0[at..at + buf.len()].copy_from_slice(buf);
            m.2 += 1;
            Ok(())
        }
        fn flush(&mut self) -> Result<(), DeviceError> {
            let mut m = self.0.borrow_mut();
            if core::mem::take(&mut m.1) {
                return Err(DeviceError::Gone);
            }
            Ok(())
        }
    }

    /// A guarded device over `m` bound to its identity now, for a volume at `offset`.
    fn guard(m: &Mem, offset: u64, write: bool) -> (Guarded<Mem>, Arc<Shared>) {
        let mut d = m.clone();
        let len = d.size() - offset;
        let super::super::admit::Digests {
            digest,
            stable,
            generation,
        } = super::super::admit::identity_digests(
            &mut d,
            "/dev/blk1",
            Format::Fat32,
            Layout::Mbr,
            offset,
            len,
            [0; 16],
        )
        .unwrap();
        let shared = Arc::new(Shared::default());
        shared.state.store(OPEN, Ordering::Release);
        shared.held.store(true, Ordering::Release);
        let g = Guarded {
            dev: d,
            identity: Identity {
                node: "/dev/blk1".into(),
                size: m.size(),
                format: Format::Fat32,
                layout: Layout::Mbr,
                offset,
                len,
                volume_id: 0,
                label: [b' '; 11],
                pool: [0; 16],
                volume: [0; 16],
                generation,
                stable,
                digest,
            },
            write,
            fresh: Some(Access::Check),
            shared: shared.clone(),
        };
        (g, shared)
    }

    const SECTOR: usize = 512;
    const DATA: u64 = 64 * 512;

    #[test]
    fn verification_after_a_flush_checks_the_disk_without_admitting_a_write() {
        let m = Mem::new(128 * SECTOR);
        for before_read in [true, false] {
            let (mut g, shared) = guard(&m, 8 * 512, true);
            g.flush().unwrap();
            if before_read {
                m.poke(0);
                assert_eq!(g.read(DATA, &mut [0; SECTOR]), Err(DeviceError::Gone));
            } else {
                g.read(DATA, &mut [0; SECTOR]).unwrap();
                m.poke(0);
                assert_eq!(g.write(DATA, &[0; SECTOR]), Err(DeviceError::Gone));
            }
            assert_eq!(shared.get(), SessionState::Stale(Stale::Changed));
            assert_eq!(m.writes(), 0);
        }
    }

    #[test]
    fn each_phase_is_checked_and_a_change_latches() {
        let m = Mem::new(128 * SECTOR);
        let (mut g, shared) = guard(&m, 8 * 512, true);
        let s = [7u8; SECTOR];
        g.write(DATA, &s).unwrap();
        g.write(DATA, &s).unwrap();
        assert_eq!(shared.checks.load(Ordering::Acquire), 1);
        g.flush().unwrap();
        g.write(DATA, &s).unwrap();
        assert_eq!(shared.checks.load(Ordering::Acquire), 2);
        g.flush().unwrap();
        // Each identity sector: sector 0, sector 1 before a partitioned volume, the volume's
        // boot sector.
        for at in [0, SECTOR + 3, 8 * SECTOR + 11] {
            let m = Mem::new(128 * SECTOR);
            let (mut g, shared) = guard(&m, 8 * 512, true);
            m.poke(at);
            assert_eq!(g.write(DATA, &s), Err(DeviceError::Gone), "{at}");
            assert_eq!(shared.get(), SessionState::Stale(Stale::Changed));
            // Put back as it was: still stale, nothing read or written through it again.
            m.poke(at);
            let w = m.writes();
            assert_eq!(g.write(DATA, &s), Err(DeviceError::Gone));
            assert_eq!(g.flush(), Err(DeviceError::Gone));
            assert_eq!(g.read(DATA, &mut [0; SECTOR]), Err(DeviceError::Gone));
            assert_eq!(m.writes(), w);
            assert_eq!(w, 0);
        }
        // A disk of another size with the same first sectors is another disk.
        let big = Mem::new(128 * SECTOR);
        let (mut g, shared) = guard(&big, 8 * 512, true);
        big.0.borrow_mut().0.extend(vec![0; SECTOR]);
        assert_eq!(g.write(DATA, &s), Err(DeviceError::Gone));
        assert_eq!(shared.get(), SessionState::Stale(Stale::Changed));
        // A whole-disk volume's sector 1 (its FSInfo, which FAT writes) is not identity.
        let m = Mem::new(128 * SECTOR);
        let (mut g, shared) = guard(&m, 0, true);
        m.poke(SECTOR + 3);
        g.write(DATA, &s).unwrap();
        assert_eq!(shared.get(), SessionState::Open);
    }

    /// 6K-1b: a partition's window over a disk, and a guarded device over that, report the
    /// disk's medium generation, as the disk does.
    #[test]
    fn a_window_and_a_guard_report_the_disks_generation() {
        struct Gen(Mem, Option<u64>);
        impl Device for Gen {
            fn size(&self) -> u64 {
                self.0.size()
            }
            fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
                self.0.read(off, buf)
            }
            fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
                self.0.write(off, buf)
            }
            fn flush(&mut self) -> Result<(), DeviceError> {
                self.0.flush()
            }
            fn generation(&self) -> Option<u64> {
                self.1
            }
        }
        let m = Mem::new(128 * SECTOR);
        for g in [None, Some(0), Some(41)] {
            let w = crate::export::fat::Window::new(Gen(m.clone(), g), 8 * 512, 64 * 512).unwrap();
            assert_eq!(w.generation(), g);
        }
        let (g, _) = guard(&m, 8 * 512, true);
        assert_eq!(g.generation(), None);
    }

    #[test]
    fn gone_on_any_call_latches_lost() {
        let s = [7u8; SECTOR];
        for call in 0..3 {
            let m = Mem::new(128 * SECTOR);
            let (mut g, shared) = guard(&m, 0, true);
            g.write(DATA, &s).unwrap();
            m.blip();
            let r = match call {
                0 => g.write(DATA, &s),
                1 => g.read(DATA, &mut [0; SECTOR]),
                _ => g.flush(),
            };
            assert_eq!(r, Err(DeviceError::Gone), "{call}");
            assert_eq!(shared.get(), SessionState::Stale(Stale::Lost), "{call}");
            // The disk answers again: nothing goes to it.
            let w = m.writes();
            assert_eq!(g.read(DATA, &mut [0; SECTOR]), Err(DeviceError::Gone));
            assert_eq!(g.write(DATA, &s), Err(DeviceError::Gone));
            assert_eq!(m.writes(), w);
        }
        // `Gone` while the identity is read again.
        let m = Mem::new(128 * SECTOR);
        let (mut g, shared) = guard(&m, 0, true);
        m.blip();
        assert_eq!(g.write(DATA, &s), Err(DeviceError::Gone));
        assert_eq!(shared.get(), SessionState::Stale(Stale::Lost));
        // A dropped device ends an open session, never a stale one.
        drop(g);
        assert_eq!(shared.get(), SessionState::Stale(Stale::Lost));
        assert!(!shared.held.load(Ordering::Acquire));
        let (g, shared) = guard(&Mem::new(128 * SECTOR), 0, true);
        drop(g);
        assert_eq!(shared.get(), SessionState::Done);
        assert!(!shared.held.load(Ordering::Acquire));
    }

    #[test]
    fn a_check_session_never_writes_or_flushes() {
        let m = Mem::new(128 * SECTOR);
        let (mut g, shared) = guard(&m, 0, false);
        assert_eq!(g.write(DATA, &[1; SECTOR]), Err(DeviceError::Io));
        assert_eq!(g.flush(), Err(DeviceError::Io));
        g.read(DATA, &mut [0; SECTOR]).unwrap();
        assert_eq!(m.writes(), 0);
        assert_eq!(shared.checks.load(Ordering::Acquire), 0);
        assert_eq!(shared.get(), SessionState::Open);
    }
}
