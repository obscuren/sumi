//! Health acknowledgements that must wait (6I-8).
//!
//! A notice acknowledgement publishes a commit. While repairs are pending
//! (the engine answers `Busy`), the pool is short of space, or a waiting
//! approval holds background commits (K-I2, K-I3; any approval since 6G-R,
//! within the hold budget), it is owed
//! instead of refusing the client and applied on a later [`Health`] turn.
//! Until then the notice is not delivered again and delivery steps over it
//! to the owner's next notice. The engine takes only the owner's oldest
//! notice, so once one of an owner's acknowledgements is owed, the later
//! ones are owed behind it and applied in the order acknowledged (oldest
//! first in normal delivery). One the engine no longer takes when applied
//! is dropped and its notice delivered again. A crash before that
//! delivers them again (at least once), never loses them.
use super::{ACKS, Dates, Health};
use sumi_kurafs::{Disk, Error, Pool};

impl Health {
    /// Whether a health acknowledgement for this notice is owed.
    pub fn acknowledged(&self, uid: u32, seq: u64) -> bool {
        self.acks.contains(&(uid, seq))
    }

    /// An acknowledgement made room in `uid`'s notices: retry theirs now.
    pub(super) fn release(&mut self, uid: u32, mono: u64) {
        for (o, at) in &mut self.dropped {
            if o.file.is_some_and(|f| f.owner == uid) {
                *at = mono;
            }
        }
    }

    /// `NOTICE` with a nonzero ID (module header). `held` says a hold
    /// (K-I2) is in force: the acknowledgement is owed untried, as
    /// it is behind an owed one of the same owner. A notice the owner does
    /// not have answers `NotFound`.
    pub fn acknowledge<D: Disk>(
        &mut self,
        pool: &mut Pool<D>,
        (uid, seq): (u32, u64),
        held: bool,
        mono: u64,
        clocks: Dates,
    ) -> Result<(), Error> {
        if self.acknowledged(uid, seq) {
            return Ok(());
        }
        let behind = self.acks.iter().any(|&(u, _)| u == uid);
        if held || behind {
            if !pending(pool, uid, seq) {
                return Err(Error::NotFound);
            }
            return self.owe(uid, seq);
        }
        match pool.acknowledge(uid, seq, dated(pool, (uid, seq), clocks)) {
            Ok(()) => {
                self.release(uid, mono);
                Ok(())
            }
            Err(Error::Busy | Error::NoSpace) if pending(pool, uid, seq) => self.owe(uid, seq),
            Err(e) => Err(e),
        }
    }

    fn owe(&mut self, uid: u32, seq: u64) -> Result<(), Error> {
        if self.acks.len() >= ACKS {
            return Err(Error::Busy);
        }
        self.acks.push((uid, seq));
        Ok(())
    }
}

/// The time an acknowledgement is dated: a file-health notice's is a
/// health commit (the validated stamp); any other is a Stage 5 commit,
/// dated by the raw clock as before Stage 6, so a zero stamp never sets
/// the pool's session clock to zero.
pub(super) fn dated<D: Disk>(pool: &Pool<D>, (uid, seq): (u32, u64), clocks: Dates) -> u64 {
    if pool.notice_file(uid, seq).is_some() {
        clocks.wall
    } else {
        clocks.raw
    }
}

/// Whether `uid` still has notice `seq` to acknowledge.
fn pending<D: Disk>(pool: &Pool<D>, uid: u32, seq: u64) -> bool {
    seq.checked_sub(1)
        .and_then(|s| pool.notice_after(uid, s))
        .is_some_and(|a| a.seq == seq)
}
