//! The system a start serves as `/sys` (KuraFS 6L-2b; invariant K-L2), host-compiled: chosen
//! once per process from the installation record, never by the name `sys`, and the same one
//! across every restart within a boot through `init`'s boot latch
//! (`sumi_proto::storage::latch`). `main.rs` reads the latch, calls [`start_system`] right
//! after the pool's open (before anything is published), writes back what it says to record
//! and logs its lines; the tree then follows the served volume (`Fs::serve_system`: the `sys`
//! and `bin` nodes, slices, the `sys` budget).
//!
//! **The choice** ([`choose`]), by what the latch holds:
//! - [`Latch::Empty`]: this boot's first start to choose. A writable pool with a default
//!   consumes an armed trial (`Pool::consume_trial`, once) and serves it (`system_to_serve`
//!   with the token); a trial that turns out missing, unusable or incompatible with this
//!   system and pool (KuraFS 6L-3b, owner ruling 2026-12-19: `SystemError::Incompatible`, the
//!   engine's compatibility check) falls back to the default (`system_to_serve(None)`), the
//!   recovery spec's "a failed trial returns to the previous safe default". The trial stays
//!   consumed, as for any failed trial: it is not booted again, and `kura system keep` refuses
//!   it. A read-only pool cannot consume: the default. Whatever is served is to be
//!   recorded in the latch ([`Choice::record`]).
//! - [`Latch::System`] or [`Latch::Trial`]: a restart within the boot. It consumes nothing (a trial armed during
//!   this boot is for the next one) and serves the latched system again
//!   (`Pool::system_to_serve_again`) as long as it is one usable sealed volume, else nothing:
//!   never the default or another system swapped in under the running boot. A volume that
//!   stopped being usable during the boot cannot be served whatever chose it, so that check
//!   stays. A latched trial is not checked for compatibility again (KuraFS 6L-3b ruling 5,
//!   revised 2026-12-20 to follow the owner-accepted 6L-2b ruling 10): the first start
//!   checked it, the latch carries that decision, and sealed manifests are not written
//!   in a boot, so checking again could only refuse it over a ro_compat bit this engine set
//!   during the boot. A selection the record made during the boot (another default, another
//!   trial) waits for the next boot.
//! - [`Latch::Damaged`]: nothing, never a guess.
//! - No latch at all (`init` lent none, it could not be read, or it is empty and could not be
//!   written, [`latch_to_use`]: `init` lends it writable to one start only, so a later start
//!   of the boot finds an empty latch read-only): the default, and no trial is consumed,
//!   since the choice could not survive a restart.
//!
//! A consume that fails (`Pool::consume_trial`'s error) starts no trial: the recovery spec's
//! "a failed or uncertain consume prevents handoff". A refusal before its first write leaves
//! the pool and the trial as they were (still armed, for the next boot) and the default is
//! served and recorded; a failed write fails the pool, and nothing is served.
//!
//! **A record with no default** (owner ruling 2026-12-19: such a pool is not served) never
//! gets here in `kurafsd`: its start reads the record before anything is written
//! (`decide::before_open`, `sumi_kurafs::read_install_record`) and stops with
//! `Stopped(NoDefaultSystem)`, serving nothing. A pool that reaches the choice anyway (a
//! record that changed between the two reads, which nothing does) is caught after the open
//! by [`unservable`], before the choice, and stopped the same way, though its open may
//! then have written (a stale record copy repaired, a guard replayed). [`choose`] itself still
//! serves nothing and consumes nothing on such a pool.

use std::fmt;

use sumi_kurafs::{Disk, Error, Guid, Mode, Pool, ServedSystem, SystemError, SystemRole};
use sumi_kurafs_serve::Fs;
use sumi_proto::storage::latch::{LATCH_LEN, Latch, decode, encode, encode_trial};

/// Why nothing is served as `/sys`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotServed {
    /// The record's answer (no default, a pointer to nothing usable, a failed pool), or a
    /// latched system that is no longer one usable sealed volume.
    System(SystemError),
    /// The boot latch holds bytes no start writes.
    DamagedLatch,
}

impl fmt::Display for NotServed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotServed::System(e) => fmt::Display::fmt(e, f),
            NotServed::DamagedLatch => f.write_str("the boot latch holds bytes no start writes"),
        }
    }
}

/// What [`choose`] decided.
#[derive(Debug, PartialEq, Eq)]
pub struct Choice {
    /// The system to serve, or why none.
    pub served: Result<ServedSystem, NotServed>,
    /// The uuid to record in the latch (this boot's first choice), if any.
    pub record: Option<Guid>,
    /// The trial this start consumed, if it tried: `Ok(None)` when none was armed.
    pub consumed: Option<Result<Option<Guid>, Error>>,
    /// The consumed trial could not be served (missing, unusable or incompatible), so the
    /// default was.
    pub fell_back: Option<SystemError>,
}

/// The system this start serves (module docs). `latch` is what `init`'s boot latch holds, or
/// `None` without a readable latch. Writes only the record's trial selector, and only for an
/// [`Latch::Empty`] latch on a writable pool with a trial armed.
pub fn choose<D: Disk>(pool: &mut Pool<D>, latch: Option<Latch>) -> Choice {
    let mut choice = Choice {
        served: Err(NotServed::DamagedLatch),
        record: None,
        consumed: None,
        fell_back: None,
    };
    match latch {
        Some(Latch::Damaged) => choice.served = Err(NotServed::DamagedLatch),
        Some(Latch::System(uuid) | Latch::Trial(uuid)) => {
            choice.served = pool.system_to_serve_again(uuid).map_err(NotServed::System);
        }
        None => {
            choice.served = pool.system_to_serve(None).map_err(NotServed::System);
        }
        Some(Latch::Empty) => {
            // A pool with no default (owner ruling 2026-12-19) is stopped before its open
            // (module docs); asked anyway, nothing is consumed and nothing is served.
            let has_default = pool
                .install_record()
                .is_some_and(|r| r.default_system.is_some());
            let started = if pool.mode() == Mode::ReadWrite && has_default {
                let consumed = pool.consume_trial();
                choice.consumed = Some(
                    consumed
                        .as_ref()
                        .map(|t| t.as_ref().map(|t| t.uuid()))
                        .map_err(|e| *e),
                );
                consumed.ok().flatten()
            } else {
                None
            };
            let mut served = pool.system_to_serve(started.as_ref());
            if let Err(
                e @ (SystemError::Missing {
                    role: SystemRole::Trial,
                    ..
                }
                | SystemError::Unusable {
                    role: SystemRole::Trial,
                    ..
                }
                | SystemError::Incompatible {
                    role: SystemRole::Trial,
                    ..
                }),
            ) = served
            {
                choice.fell_back = Some(e);
                served = pool.system_to_serve(None);
            }
            choice.record = served.as_ref().ok().map(|s| s.uuid);
            choice.served = served.map_err(NotServed::System);
        }
    }
    choice
}

/// The latch [`choose`] is given, from what the handle gave (`main.rs`): `read` is `None`
/// without a latch, else the read of its bytes; `probe` writes zeros over it and is called only
/// when it is empty. An empty latch this start could not write is no latch: a first start
/// that consumed a trial and then failed to record it would leave the latch empty, and a
/// restart, lent it writable, would choose again as a first start and serve the default (or a
/// trial armed since) under the boot's running trial (ruling 3 of 6L-2b). So the write is
/// proved before anything is consumed; and `init` lends the latch writable to one start of the
/// boot only (`sumi_supervise::latch::latch_rights`), so a later start finds an empty latch
/// read-only and takes it as none. The second answer is the one line to log when there is no
/// latch, with why.
pub fn latch_to_use<E: fmt::Debug>(
    read: Option<Result<[u8; LATCH_LEN], E>>,
    probe: impl FnOnce() -> Result<(), E>,
) -> (Option<Latch>, Option<String>) {
    let none = |why: String| (None, Some(no_latch_line(&why)));
    match read {
        None => none("none was lent".into()),
        Some(Err(e)) => none(format!("unreadable: {e:?}")),
        Some(Ok(bytes)) => match decode(&bytes) {
            Latch::Empty => match probe() {
                Ok(()) => (Some(Latch::Empty), None),
                Err(e) => none(format!("empty and not writable: {e:?}")),
            },
            held => (Some(held), None),
        },
    }
}

/// The line for a start without a latch ([`latch_to_use`]): why, and that no trial starts.
fn no_latch_line(why: &str) -> String {
    format!("no boot latch ({why}): no trial is started this boot")
}

/// Why the pool cannot be served at all (owner ruling 2026-12-19), checked after the open and
/// before the choice (module docs): a record with no default system, or no record. `main.rs`
/// then stops the start (`Stopped(NoDefaultSystem)`) and serves nothing.
pub fn unservable<D: Disk>(pool: &Pool<D>) -> Option<SystemError> {
    match pool.install_record() {
        None => Some(SystemError::NoRecord),
        Some(r) if r.default_system.is_none() => Some(SystemError::NoDefault),
        Some(_) => None,
    }
}

/// The line `main.rs` logs once the tree is served: the boot scripts wait for the first, so
/// it stays exactly as it was; the second when nothing is served as `/sys` and `/bin`.
pub fn serving_line(system: bool) -> &'static str {
    if system {
        "serving /sys /bin /usr /applications"
    } else {
        "serving /usr /applications; no system is served as /sys and /bin"
    }
}

/// The line `main.rs` logs when the choice could not be recorded in the latch after the
/// probe proved it writable: the latch stays empty, and `init` lends it read-only to every
/// later start of the boot, so a restart starts no trial and serves the default.
pub fn unrecorded_line<E: fmt::Debug>(e: E) -> String {
    format!(
        "boot latch not written ({e:?}): a restart this boot finds it empty and read-only, \
         starts no trial and serves the default"
    )
}

/// Record the initial choice before publishing the tree. A failed
/// write leaves later starts serving the default (K-L2). At offset
/// zero all 32 bytes fit in one kernel `vmo_write` chunk and one VMO
/// page. All fallible checks finish before that page is copied. A trial
/// must therefore stop here, or the next storage restart could switch
/// systems mid-session and login could miss its one-shot notice.
pub fn record_choice<E: fmt::Debug>(
    bytes: &[u8; LATCH_LEN],
    write: impl FnOnce(&[u8; LATCH_LEN]) -> Result<(), E>,
    warn: impl FnOnce(&str),
) -> bool {
    if let Err(e) = write(bytes) {
        warn(&unrecorded_line(e));
        return matches!(decode(bytes), Latch::System(_));
    }
    true
}

/// The uuid in 32 lowercase hex digits, for the log.
pub fn hex(uuid: &Guid) -> String {
    uuid.iter().map(|b| format!("{b:02x}")).collect()
}

/// [`choose`], then the served volume given to `fs` (`Fs::serve_system`): what to record in
/// the latch, and the lines to log. Quiet when the default is served as before; a line for a
/// trial, a fallback, a restart serving its latched trial, a consume that failed, and every
/// case that serves nothing (with the reason's text, `NoDefault`'s recreate text included).
/// No latch is [`latch_to_use`]'s line, not one of these.
pub fn start_system<D: Disk>(
    fs: &mut Fs<D>,
    latch: Option<Latch>,
) -> (Option<[u8; LATCH_LEN]>, Vec<String>) {
    let mut lines = Vec::new();
    let restart = matches!(latch, Some(Latch::System(_) | Latch::Trial(_)));
    let choice = choose(fs.pool_mut(), latch);
    if let Some(Err(e)) = choice.consumed {
        lines.push(format!("the trial selector could not be consumed: {e:?}"));
    }
    if let Some(e) = choice.fell_back {
        lines.push(format!("trial not served: {e}; serving the default system"));
    }
    let record = match choice.served {
        Ok(s) => match fs.serve_system(s.vol) {
            Ok(()) => {
                match s.role {
                    SystemRole::Trial => {
                        let how = if restart {
                            "this boot's trial, again after a restart"
                        } else {
                            "consumed by this start"
                        };
                        lines.push(format!("serving trial system {} ({how})", hex(&s.uuid)));
                    }
                    SystemRole::Retained => lines.push(format!(
                        "serving system {} again after a restart: this boot started with it; \
                         the record's new choice waits for the next boot",
                        hex(&s.uuid)
                    )),
                    SystemRole::Default => {}
                }
                // A failed attempt can consume a trial yet serve the
                // default. Only the system handed to Fs sets the tag
                // that init uses for the login notice (D17, D32).
                choice.record.map(|uuid| match s.role {
                    SystemRole::Trial => encode_trial(uuid),
                    SystemRole::Default | SystemRole::Retained => encode(uuid),
                })
            }
            Err(status) => {
                lines.push(format!(
                    "no system served as /sys: system {} not served ({status:?})",
                    hex(&s.uuid)
                ));
                None
            }
        },
        Err(why) => {
            lines.push(format!("no system served as /sys: {why}"));
            None
        }
    };
    (record, lines)
}

#[cfg(test)]
pub(crate) mod tests;
