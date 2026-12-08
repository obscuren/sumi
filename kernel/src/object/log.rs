//! The system log's objects: the log source and log readers (design spec §7.2, invariant B11).
//!
//! The kernel's log ring (`log_ring`) is the system log. Only a holder of the **log source**
//! ([`LogSource`], one static object) reads it: init gets it in its bootstrap
//! (`log_source`, with `LOG_SOURCE_RIGHTS`) and passes it only to direct children granted
//! `log_source`. With `READ` on it, `log_reader_create` makes a **log reader** ([`LogReader`]):
//! a cursor into the ring, starting at sequence number 0 (so it reads the oldest record the
//! ring still holds: the boot log, while it is there; ruling F8), with a waiter list and an
//! observer list. A reader asserts `SIG_READABLE` while the ring has published a record at or
//! past its cursor; `log_read` copies whole records from the cursor and moves it past them.
//!
//! # How many
//!
//! At most [`LOG_READERS_MAX`] readers are alive at a time, in the whole system (`NoMemory`
//! past it): each takes a slot in [`READERS`] when made and gives it back when it dies (its
//! last handle closed). A reader is the kernel's, on the kernel's own heap pages, and charged to
//! no job: [`notify_readers`] holds a reference to each reader it notifies until it is done, so
//! a reader whose last handle closes meanwhile is freed by the notify, a moment after the
//! close. Charged to its maker's job, its pages would stay charged past the close (and past
//! its process's `SIG_EXITED`), against invariant J7. The cap bounds what the kernel holds: at
//! most [`LOG_READERS_MAX`] readers, a small block and an observer list each, from the kernel
//! reserve (J2). Only holders of the log source make readers (B11).
//!
//! # Notifying
//!
//! A record appended to the ring (`log_ring::append`) calls `deferred::kick_log`, which sets a
//! flag and, with interrupts on, kicks the running core's deferred-work thread; with
//! interrupts off it only sets the flag, and the next tick on any core kicks its own (ruling
//! F7: a line may be logged under any lock). The deferred-work thread takes the flag and calls
//! [`notify_readers`]: it walks the [`LOG_READERS_MAX`] slots, one hold of [`READERS`]' lock
//! per slot, and wakes the waiters and posts the observations of every reader that asserts
//! `SIG_READABLE`, in thread context with interrupts on (invariant S13).
//!
//! `kick_log` does nothing while no reader is alive ([`any_alive`]): logging costs no wake
//! then. Nothing is lost by it: a reader counts itself alive before anyone can wait on it, and
//! `published` is stored before the count is read (both `SeqCst`), so either the append sees
//! the reader, or the reader's first check (after its waiter or observation is linked) sees
//! the record.
//!
//! # Locks
//!
//! [`READERS`]' lock is a leaf (invariant L6): only slot edits and `Weak` upgrades happen
//! under it, and nothing is dropped there (a reader's `Drop` takes its slot's `Weak` out and
//! drops it after). A reader's last reference may go anywhere a handle is dropped, the
//! deferred-work thread included: its `Drop` takes that lock and nothing else. Readers are the
//! kernel's own and carry no job charge (invariant J1's exception).

use alloc::sync::{Arc, Weak};
use core::fmt;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use sumi_abi::{Error, LOG_READERS_MAX, SIG_READABLE};

use super::wait::{ObserverList, WaiterList};
use crate::log_ring;
use crate::mm::heap;
use crate::sync::IrqSpinLock;

/// The log source: holding it with `READ` lets one make log readers. One static object.
#[derive(Debug)]
pub struct LogSource {
    _private: (),
}

static SOURCE: LogSource = LogSource { _private: () };

/// The log source, for init's bootstrap.
pub fn log_source() -> &'static LogSource {
    &SOURCE
}

impl LogSource {
    /// A new log reader of the system log ([`LogReader::new`]), the kernel's.
    pub fn new_reader(&self) -> Result<Arc<LogReader>, Error> {
        LogReader::new()
    }
}

/// The most bytes one round of [`LogReader::read`] copies through the kernel's buffer.
const BOUNCE_BYTES: usize = 4096;

/// A cursor into the log ring (see the module docs).
pub struct LogReader {
    /// The next sequence number to read. Moved only by a compare-and-swap from the value a
    /// read started from, so two reads of one reader never both hand out the same records.
    cursor: AtomicU64,
    waiters: WaiterList,
    /// The observations of the reader (`wait_async` for `SIG_READABLE`).
    observers: Arc<ObserverList>,
    /// Its slot in [`READERS`], until it dies.
    slot: usize,
}

impl fmt::Debug for LogReader {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("LogReader")
            .field("cursor", &self.cursor)
            .finish_non_exhaustive()
    }
}

/// The live readers, each by a `Weak` in its slot; a slot taken by a reader being made holds
/// an empty `Weak` until it is made. `None` is free.
static READERS: IrqSpinLock<[Option<Weak<LogReader>>; LOG_READERS_MAX]> =
    IrqSpinLock::new([const { None }; LOG_READERS_MAX]);

/// How many readers are alive (or being made): `kick_log` skips the wake at 0.
static ALIVE: AtomicUsize = AtomicUsize::new(0);

/// Whether any log reader is alive, so a new record may have someone to notify.
pub fn any_alive() -> bool {
    // SeqCst: pairs with `log_ring`'s store of `published` and `LogReader::new`'s increment
    // (see "Notifying").
    ALIVE.load(Ordering::SeqCst) != 0
}

impl LogReader {
    /// A reader at sequence number 0, allocated for the kernel, outside any charging scope
    /// (see "How many"). `NoMemory` if [`LOG_READERS_MAX`] readers are alive.
    pub fn new() -> Result<Arc<LogReader>, Error> {
        heap::for_kernel(LogReader::make)
    }

    /// [`LogReader::new`]'s reader, allocated for the kernel.
    fn make() -> Result<Arc<LogReader>, Error> {
        let slot = {
            let mut readers = READERS.lock();
            let slot = readers
                .iter()
                .position(Option::is_none)
                .ok_or(Error::NoMemory)?;
            readers[slot] = Some(Weak::new());
            slot
        };
        // SeqCst: before anyone can wait on it (see "Notifying").
        ALIVE.fetch_add(1, Ordering::SeqCst);
        let reader = Arc::new(LogReader {
            cursor: AtomicU64::new(0),
            waiters: WaiterList::new(),
            observers: ObserverList::new(),
            slot,
        });
        // The empty `Weak` it replaces owns no allocation: dropping it under the lock frees
        // nothing.
        READERS.lock()[slot] = Some(Arc::downgrade(&reader));
        Ok(reader)
    }

    /// `SIG_READABLE` while the ring has published a record at or past the cursor.
    pub fn signals(&self) -> u32 {
        // Acquire: pairs with the Release in `read`'s move of the cursor; any order would do
        // for the comparison itself, which the ring's `published` makes `SeqCst`.
        if log_ring::published() > self.cursor.load(Ordering::Acquire) {
            SIG_READABLE
        } else {
            0
        }
    }

    pub fn waiters(&self) -> &WaiterList {
        &self.waiters
    }

    pub fn observers(&self) -> &Arc<ObserverList> {
        &self.observers
    }

    /// Copies whole records from the cursor, as many as fit in `len` bytes, passing them to
    /// `sink` in rounds of at most 4 KiB (`sink(offset, bytes)`: where in the caller's buffer
    /// they go), then moves the cursor past them; returns the bytes passed. A record the ring
    /// overwrote is skipped (a gap). `Invalid` if the next record does not fit in `len` (then
    /// `sink` is not called); an error from `sink` (a fault) is returned as it is, and the
    /// cursor stays where it was. If another read of this reader moved the cursor meanwhile,
    /// it reads again from there.
    ///
    /// One call reads no record published after it began: it reads up to the ring's
    /// `published` as it was on entry, however fast writers on other cores log meanwhile, so
    /// it ends after at most the ring's worth of records it could have read then (at most
    /// `LOG_SLOTS`, a gap skipping any older), and a later call reads the rest. A retry
    /// after another read moved the cursor reads less again, and none once the cursor has
    /// passed that point. Takes no lock; interrupts stay on.
    pub fn read(
        &self,
        len: usize,
        mut sink: impl FnMut(usize, &[u8]) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        let mut bounce = [0u8; BOUNCE_BYTES];
        // What this call reads up to, and no further (see above).
        let until = log_ring::published();
        loop {
            // Acquire: pairs with the Release of the read that moved it here.
            let start = self.cursor.load(Ordering::Acquire);
            if start >= until {
                return Ok(0);
            }
            let mut next = start;
            let mut done = 0;
            loop {
                let room = (len - done).min(BOUNCE_BYTES);
                let read = log_ring::read_records(next, until, &mut bounce[..room]);
                if read.bytes > 0 {
                    sink(done, &bounce[..read.bytes])?;
                    done += read.bytes;
                }
                next = read.next;
                // Caught up, or the next record does not fit in what is left.
                if !read.full || read.bytes == 0 {
                    if read.full && done == 0 {
                        return Err(Error::Invalid);
                    }
                    break;
                }
            }
            // Release: what a later read of the cursor relies on (nothing but the value).
            if self
                .cursor
                .compare_exchange(start, next, Ordering::Release, Ordering::Relaxed)
                .is_ok()
            {
                return Ok(done);
            }
        }
    }

    /// The cursor (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn cursor(&self) -> u64 {
        self.cursor.load(Ordering::Acquire)
    }
}

impl Drop for LogReader {
    fn drop(&mut self) {
        let weak = READERS.lock()[self.slot].take();
        // SeqCst: as in `new`.
        ALIVE.fetch_sub(1, Ordering::SeqCst);
        // A `Weak` to this reader, dropped past the lock.
        drop(weak);
    }
}

/// Wakes the waiters and posts the observations of every live reader that asserts
/// `SIG_READABLE` (see "Notifying"). In a deferred-work thread, with interrupts on and no lock
/// held: one hold of [`READERS`]' lock per slot, and a reader's last reference may be dropped
/// here.
pub fn notify_readers() {
    #[cfg(feature = "ktest")]
    tests::notifying();
    for slot in 0..LOG_READERS_MAX {
        let reader = READERS.lock()[slot].as_ref().and_then(Weak::upgrade);
        let Some(reader) = reader else {
            continue;
        };
        if reader.signals() != 0 {
            reader.waiters.wake_all();
            // Read again under the observer list's lock: a read may have withdrawn it.
            reader.observers.notify_unlocked_with(|| reader.signals());
        }
        drop(reader);
    }
}

#[cfg(feature = "ktest")]
pub(crate) mod tests {
    use alloc::vec;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicU32, Ordering};

    use sumi_abi::{JobLimits, LOG_INFO, LOG_READER_RIGHTS, LogRecord, PACKET_SIGNAL};
    use x86_64::instructions::interrupts;

    use super::*;
    use crate::ktest::ktest;
    use crate::log_ring::{LOG_SLOT_BYTES, LOG_SLOTS, append};
    use crate::object::Object;
    use crate::object::job::Job;
    use crate::object::port::Port;
    use crate::object::wait::{self, deadline_after, observe};
    use crate::sched::deferred;

    const SECOND: u64 = 1_000_000_000;

    /// How the last [`notify_readers`] ran: 0 not seen; 1 in a deferred-work thread with
    /// interrupts on; 2 otherwise.
    static NOTIFIED: AtomicU32 = AtomicU32::new(0);

    pub(super) fn notifying() {
        let good = interrupts::are_enabled() && deferred::tests::in_deferred_thread();
        NOTIFIED.store(if good { 1 } else { 2 }, Ordering::SeqCst);
    }

    /// Reads everything `reader` has not read; returns the records' sequence numbers.
    fn drain(reader: &LogReader) -> Vec<u64> {
        let mut buf = vec![0u8; LOG_SLOTS * LOG_SLOT_BYTES];
        let mut seqs = Vec::new();
        loop {
            let n = reader
                .read(buf.len(), |at, bytes| {
                    buf[at..at + bytes.len()].copy_from_slice(bytes);
                    Ok(())
                })
                .expect("a whole slot's worth fits");
            if n == 0 {
                return seqs;
            }
            let mut rest = &buf[..n];
            while let Some((record, size)) = LogRecord::parse(rest) {
                seqs.push(record.seq);
                rest = &rest[size..];
            }
            assert!(rest.is_empty(), "a part of a record");
        }
    }

    fn job() -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job")
    }

    ktest!(log_ring_overwrites_and_counts, {
        // A reader that falls behind sees the overwritten records as a gap (ruling F8): made
        // first and drained, then not read while 1000 records go through the 512-slot ring.
        let job = job();
        let reader = LogReader::new().expect("room for a reader");
        assert_eq!(reader.cursor(), 0, "a new reader starts at 0");
        drain(&reader);
        let s = reader.cursor();
        for i in 0..1000 {
            append(
                crate::time::nanos_since_boot(),
                LOG_INFO,
                0,
                0,
                "overwrite",
                &alloc::format!("record {i}"),
            );
        }
        let before = log_ring::published();
        let seqs = drain(&reader);
        let after = log_ring::published();
        let first = *seqs.first().expect("records");
        // The oldest the ring held when the read began (later only if more were logged).
        assert!(
            first >= before - LOG_SLOTS as u64 && first <= after - LOG_SLOTS as u64,
            "first {first}, published {before}..{after}"
        );
        assert!(
            seqs.windows(2).all(|w| w[1] == w[0] + 1),
            "no gap after the first"
        );
        let gap = first - s;
        assert!(gap >= 488, "a gap of {gap}");
        crate::klog::kinfo!(
            tag: "ktest",
            "log_ring_overwrites_and_counts: gap {gap} (488 when nothing else logged)"
        );
        drop(reader);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(reader_readable_after_append, {
        // An observation of SIG_READABLE is posted once a record is appended, by the
        // deferred-work thread with interrupts on: for a line logged with interrupts on (kicked
        // at once), and for one logged with them off (kicked by the next tick, ruling F7).
        let job = job();
        let p = wait::tests::process(&job);
        let port = Port::new(&job).expect("room for a port");
        let reader = LogReader::new().expect("room for a reader");
        let h = p
            .handles
            .lock()
            .insert(Object::LogReader(reader.clone()), LOG_READER_RIGHTS)
            .expect("room for a handle");
        for irqs_off in [false, true] {
            drain(&reader);
            // Nothing new (unless another core logs meanwhile): the observation stays armed,
            // or is posted at once.
            observe(
                &Object::LogReader(reader.clone()),
                &p,
                h,
                SIG_READABLE,
                &port,
                7,
                &job,
            )
            .expect("room");
            NOTIFIED.store(0, Ordering::SeqCst);
            let line = "a line for the reader";
            if irqs_off {
                interrupts::without_interrupts(|| {
                    append(
                        crate::time::nanos_since_boot(),
                        LOG_INFO,
                        0,
                        0,
                        "readable",
                        line,
                    )
                });
            } else {
                append(
                    crate::time::nanos_since_boot(),
                    LOG_INFO,
                    0,
                    0,
                    "readable",
                    line,
                );
            }
            let got = port
                .wait(deadline_after(5 * SECOND))
                .expect("the append posts");
            assert_eq!((got.key, got.kind), (7, PACKET_SIGNAL));
            assert_eq!(
                got.data[1] & u64::from(SIG_READABLE),
                u64::from(SIG_READABLE)
            );
            // Posted by a notify in the deferred-work thread, interrupts on (or, if another
            // line came first, posted at once by `observe`: the notify still runs).
            let start = crate::time::nanos_since_boot();
            while NOTIFIED.load(Ordering::SeqCst) == 0 {
                assert!(
                    crate::time::nanos_since_boot() - start < 5 * SECOND,
                    "no notify ran"
                );
                crate::sched::sleep(1_000_000);
            }
            assert_eq!(
                NOTIFIED.load(Ordering::SeqCst),
                1,
                "the notify ran outside a deferred-work thread or with interrupts off"
            );
        }
        p.close_handle(h).expect("the handle is open");
        drop((reader, port, p));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(log_readers_capped, {
        // At most LOG_READERS_MAX alive (NoMemory past it); one dropped makes room for one.
        // Each is the kernel's: made from a process's charging scope, it charges that job
        // nothing.
        let job = job();
        // Room made first: the scope has no headroom for the vector.
        let mut readers = Vec::with_capacity(LOG_READERS_MAX);
        heap::charging(&job, 0, || {
            for _ in 0..LOG_READERS_MAX {
                readers.push(LogReader::new().expect("room for a reader"));
            }
        })
        .expect("a scope with no headroom");
        assert!(matches!(LogReader::new(), Err(Error::NoMemory)));
        assert_eq!(
            job.usage(),
            JobLimits::default(),
            "the readers are the kernel's"
        );
        assert_eq!(heap::held(&job), 0);
        readers.pop();
        let again = LogReader::new().expect("room again");
        assert!(matches!(LogReader::new(), Err(Error::NoMemory)));
        drop((readers, again));
        assert!(!any_alive());
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Set to stop [`keep_logging`].
    static STOP_LOGGING: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);

    /// Appends records without a pause until told to stop, or for at most 10 s.
    fn keep_logging() {
        let start = crate::time::nanos_since_boot();
        let mut i = 0u64;
        while !STOP_LOGGING.load(Ordering::SeqCst)
            && crate::time::nanos_since_boot() - start < 10 * SECOND
        {
            append(
                crate::time::nanos_since_boot(),
                LOG_INFO,
                0,
                0,
                "keep-pace",
                &alloc::format!("record {i}"),
            );
            i += 1;
        }
    }

    ktest!(read_ends_while_a_writer_keeps_pace, {
        // One read call reads at most up to what was published when it began (as a stream
        // call moves at most one ring's worth): a writer on another core logging without a
        // pause cannot keep it going. Each round of this read sleeps 1 ms, far slower than the
        // writer, so a read that went on until it caught up would run until the writer
        // stopped (10 s); this one ends within 2 s, and reads no record published after its
        // first round began.
        use crate::arch::x86_64::{percpu, smp};
        assert!(smp::cores() >= 2, "needs a second core for the writer");
        let reader = LogReader::new().expect("room for a reader");
        drain(&reader);
        STOP_LOGGING.store(false, Ordering::SeqCst);
        let there = interrupts::without_interrupts(|| (percpu::index() + 1) % smp::cores());
        let id = crate::sched::spawn_kernel_on(there, keep_logging, "keep-pace").expect("a thread");
        let before = log_ring::published();
        while log_ring::published() < before + 100 {
            crate::sched::sleep(1_000_000);
        }
        let mut first_round = None;
        let mut last_seq = 0;
        let start = crate::time::nanos_since_boot();
        let n = reader
            .read(1 << 30, |_, bytes| {
                first_round.get_or_insert_with(log_ring::published);
                let mut rest = bytes;
                while let Some((record, size)) = LogRecord::parse(rest) {
                    last_seq = record.seq;
                    rest = &rest[size..];
                }
                crate::sched::sleep(1_000_000);
                Ok(())
            })
            .expect("the read succeeds");
        let took = crate::time::nanos_since_boot() - start;
        STOP_LOGGING.store(true, Ordering::SeqCst);
        crate::sched::join(id);
        crate::klog::kinfo!(tag: "ktest", "read_ends_while_a_writer_keeps_pace: {n} bytes in {took} ns");
        let first_round = first_round.expect("records to read");
        assert!(took < 2 * SECOND, "one read took {took} ns");
        assert!(
            last_seq < first_round,
            "read record {last_seq}, published after its first round began ({first_round})"
        );
        drop(reader);
    });
}
