//! The kernel's log ring (design spec §7.2): the system log, a fixed ring of records that
//! readers (`object::log`) and the panic page read.
//!
//! [`LOG_SLOTS`] slots of [`LOG_SLOT_BYTES`] (256 KiB in all, static: it works before the heap
//! exists and never allocates). Record `seq` lives in slot `seq % LOG_SLOTS`, in the wire format
//! `log_read` hands out ([`LogRecord`]): a 40-byte header, the tag (at most [`LOG_TAG_MAX`]
//! bytes), the text (at most [`LOG_TEXT_MAX`]), zero padding to a multiple of 8. The longest
//! record fills a slot exactly (40 + 32 + 440 = 512, ruling F9). The ring overwrites its
//! oldest record; a reader that falls behind sees the overwritten ones as missing sequence
//! numbers, which is how it counts what was dropped.
//!
//! # Writing
//!
//! [`append`] cuts the tag to [`LOG_TAG_MAX`] bytes and the text into records of at most
//! [`LOG_TEXT_MAX`] bytes (whole characters; continuation records keep the time and tag),
//! builds each record on the stack, and then, under the ring's lock ([`RING`]), takes the next
//! sequence number and writes the slot: its stamp `2 * seq + 1`, the body, its stamp
//! `2 * seq + 2` (Release), then publishes `seq + 1` ([`PUBLISHED`]). Each hold copies at most
//! one slot, so it is constant work (invariant L7). After the last record it calls
//! `deferred::kick_log`, which wakes the readers' notifier (ruling F7).
//!
//! # Reading without tearing (Review Focus 1)
//!
//! The stamps are a sequence lock per slot, kept in their own array so a body is 512 bytes
//! whole. A reader wanting record `seq` reads the stamp (Acquire), copies the body, and reads
//! the stamp again (after an Acquire fence); it keeps the copy only if both reads are
//! `2 * seq + 2`. A slot being written (an odd stamp) or overwritten since (a later even one)
//! fails the check: the record is skipped, a gap, never a mix of old and new. The body is kept
//! as atomic words, so the racing copy is not a data race.
//!
//! [`read`] reads up to the published sequence number, so it never meets a record still being
//! written for the first time; only one being overwritten, which it skips.
//! [`last_records_unlocked`] (the panic page) takes no lock at all, since the panic may have
//! cut a writer off with the lock held: it reads up to the last sequence number taken, so a
//! record cut off half-written fails its stamp check and is skipped.
//!
//! # Locks
//!
//! The ring's lock is a leaf (invariant L6): taken from under any other lock, as every kernel
//! log line takes it, and nothing is taken under it. Once a panic has begun it is only tried
//! (a halted core may hold it): a refused record is dropped.

use core::sync::atomic::{AtomicU64, Ordering, fence};

use sumi_abi::{LOG_RECORD_MAX, LOG_TAG_MAX, LOG_TEXT_MAX, LogRecord, LogRecordView};

use crate::panic;
use crate::sched::deferred;
use crate::sync::{IrqSpinGuard, IrqSpinLock};

/// How many records the ring holds.
pub const LOG_SLOTS: usize = 512;
/// The bytes of one slot's body: exactly the largest record.
pub const LOG_SLOT_BYTES: usize = 512;
const _: () = assert!(LOG_SLOT_BYTES == LOG_RECORD_MAX);

/// A slot's body in words.
const WORDS: usize = LOG_SLOT_BYTES / 8;

/// A record as [`last_records_unlocked`] passes it: the wire format's fields, the tag and text
/// borrowed from a copy of the slot.
pub type RecordView<'a> = LogRecordView<'a>;

/// The writers' side of the ring, under [`RING`].
struct RingHead {
    /// The next sequence number to take.
    next: u64,
}

/// Serialises the writers: one takes a sequence number and writes its slot at a time.
static RING: IrqSpinLock<RingHead> = IrqSpinLock::new(RingHead { next: 0 });

/// The next sequence number to take, mirrored from [`RING`] before the slot's first stamp is
/// written, for [`last_records_unlocked`], which takes no lock.
static TAKEN: AtomicU64 = AtomicU64::new(0);

/// Every record below this one has been written whole (it may have been overwritten since).
static PUBLISHED: AtomicU64 = AtomicU64::new(0);

/// Each slot's stamp: `2 * seq + 1` while record `seq` is written into it, `2 * seq + 2` once
/// it is whole; 0 before the first. No record's whole stamp is 0, so an unused slot matches
/// nothing.
static STAMPS: [AtomicU64; LOG_SLOTS] = [const { AtomicU64::new(0) }; LOG_SLOTS];

/// Each slot's body, as native-endian words of the record's wire format.
static BODIES: [[AtomicU64; WORDS]; LOG_SLOTS] =
    [const { [const { AtomicU64::new(0) }; WORDS] }; LOG_SLOTS];

/// The longest prefix of `s` of at most `max` bytes that ends on a character boundary.
fn prefix(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Appends a line to the ring: its time `time_ns` (nanoseconds since boot: the message's, so
/// every record of one message has the same), `level` (`LOG_DEBUG` to `LOG_OK`), the writer's
/// `pid` and `app` (0 for the kernel), its `tag` (cut to [`LOG_TAG_MAX`] bytes), and `text`, one
/// record per [`LOG_TEXT_MAX`] bytes of it (an empty text is one empty record). Then kicks the
/// readers' notifier. Never allocates or waits for anything but the ring's lock (only tried
/// once a panic has begun); each hold of it is constant work.
pub fn append(time_ns: u64, level: u8, pid: u64, app: u64, tag: &str, text: &str) {
    let mut record = LogRecordView {
        seq: 0,
        time_ns,
        pid,
        app,
        level,
        tag: prefix(tag, LOG_TAG_MAX),
        text: "",
    };
    let mut rest = text;
    loop {
        // At least one character, so every round takes some of `rest`.
        record.text = prefix(rest, LOG_TEXT_MAX);
        rest = &rest[record.text.len()..];
        write(&record);
        if rest.is_empty() {
            break;
        }
    }
    deferred::kick_log();
}

/// The ring's lock: waited for, or only tried once a panic has begun (B4).
fn lock_ring() -> Option<IrqSpinGuard<'static, RingHead>> {
    if panic::in_progress() {
        RING.try_lock()
    } else {
        Some(RING.lock())
    }
}

/// Writes `record` (its `seq` ignored) as the next record, in one hold of the ring's lock.
fn write(record: &LogRecordView) {
    let mut image = [0u8; LOG_SLOT_BYTES];
    // The tag and text were cut to their maxima, so it fits.
    let Some(size) = record.encode(&mut image) else {
        return;
    };
    let mut words = [0u64; WORDS];
    for (w, bytes) in words.iter_mut().zip(image.as_chunks::<8>().0) {
        *w = u64::from_ne_bytes(*bytes);
    }
    let words = &mut words[..size / 8];
    let Some(mut head) = lock_ring() else {
        return;
    };
    let seq = head.next;
    head.next += 1;
    // Relaxed: the stamps say whether a slot is whole; this only bounds where the panic page
    // looks.
    TAKEN.store(seq + 1, Ordering::Relaxed);
    // `seq` is the header's first word.
    words[0] = seq;
    let slot = seq as usize % LOG_SLOTS;
    let stamp = &STAMPS[slot];
    let body = &BODIES[slot];
    // The odd stamp, then (Release fence) the body: a reader that sees any of the new body
    // sees the odd stamp, or a later one, on its second read.
    stamp.store(2 * seq + 1, Ordering::Relaxed);
    fence(Ordering::Release);
    let half = words.len() / 2;
    for (to, w) in body.iter().zip(&words[..half]) {
        to.store(*w, Ordering::Relaxed);
    }
    #[cfg(feature = "ktest")]
    tests::at_hold(record.tag);
    for (to, w) in body[half..].iter().zip(&words[half..]) {
        to.store(*w, Ordering::Relaxed);
    }
    // Release: a reader that reads this stamp first sees the whole body.
    stamp.store(2 * seq + 2, Ordering::Release);
    // SeqCst: pairs with `kick_log`'s check for live readers (see `object::log`'s
    // "Notifying").
    PUBLISHED.store(seq + 1, Ordering::SeqCst);
}

/// Copies record `seq` from its slot into `out` and returns its size, or `None` if the slot
/// does not hold it whole (being written, overwritten since, or never written).
fn copy_slot(seq: u64, out: &mut [u8; LOG_SLOT_BYTES]) -> Option<usize> {
    let slot = seq as usize % LOG_SLOTS;
    let whole = 2 * seq + 2;
    // Acquire, paired with the writer's Release store of this stamp: the body it finished is
    // visible to the copy.
    if STAMPS[slot].load(Ordering::Acquire) != whole {
        return None;
    }
    let mut words = [0u64; WORDS];
    for (w, from) in words.iter_mut().zip(&BODIES[slot]) {
        *w = from.load(Ordering::Relaxed);
    }
    // Acquire fence, paired with the writer's Release fence after its odd stamp: if the copy
    // saw any word of a later write, the second read sees that write's stamp (or a later one).
    fence(Ordering::Acquire);
    if STAMPS[slot].load(Ordering::Relaxed) != whole {
        return None;
    }
    for (bytes, w) in out.as_chunks_mut::<8>().0.iter_mut().zip(words) {
        *bytes = w.to_ne_bytes();
    }
    let (record, size) = LogRecord::parse(out)?;
    (record.seq == seq).then_some(size)
}

/// Every record below this sequence number has been written whole: the end of what [`read`]
/// reads, and what a log reader compares its cursor with for `SIG_READABLE`.
pub fn published() -> u64 {
    // SeqCst: pairs with the store in `write` (see `object::log`'s "Notifying").
    PUBLISHED.load(Ordering::SeqCst)
}

/// What [`read_records`] did.
pub struct Read {
    /// Bytes of whole records written to the start of the buffer.
    pub bytes: usize,
    /// The sequence number to read from next.
    pub next: u64,
    /// It stopped because the record at `next` did not fit, not because it had read
    /// everything published.
    pub full: bool,
}

/// [`read`], also saying whether it stopped for room, and reading no record at or past
/// `until` (a log reader passes what was published when its call began, so a writer that keeps
/// pace cannot keep one call going; `u64::MAX`: everything published).
pub fn read_records(from_seq: u64, until: u64, out: &mut [u8]) -> Read {
    let end = published().min(until);
    let mut seq = from_seq.max(end.saturating_sub(LOG_SLOTS as u64));
    let mut bytes = 0;
    let mut slot = [0u8; LOG_SLOT_BYTES];
    while seq < end {
        if let Some(size) = copy_slot(seq, &mut slot) {
            let Some(to) = out.get_mut(bytes..bytes + size) else {
                return Read {
                    bytes,
                    next: seq,
                    full: true,
                };
            };
            to.copy_from_slice(&slot[..size]);
            bytes += size;
        }
        // A record not held whole was overwritten after `end` was read: a gap.
        seq += 1;
    }
    Read {
        bytes,
        next: seq,
        full: false,
    }
}

/// Copies whole records from `from_seq` (or the oldest the ring still holds, if that is later)
/// into `out`, in the wire format, as many as fit; returns the bytes written and the sequence
/// number to read from next. A record overwritten while it was copied is skipped (Review
/// Focus 1): the reader sees a gap. Takes no lock.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // readers use `read_records`
pub fn read(from_seq: u64, out: &mut [u8]) -> (usize, u64) {
    let read = read_records(from_seq, u64::MAX, out);
    (read.bytes, read.next)
}

/// Passes each whole record among the last `n` sequence numbers taken (at most [`LOG_SLOTS`])
/// to `f`, oldest first, skipping one cut off half-written by a panic or overwritten meanwhile.
/// Takes no lock: for the panic page, which may run with a writer stopped mid-record.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // the panic page uses it (Task 6)
pub fn last_records_unlocked(n: usize, mut f: impl FnMut(&RecordView)) {
    let taken = TAKEN.load(Ordering::Relaxed);
    let first = taken.saturating_sub(n.min(LOG_SLOTS) as u64);
    let mut slot = [0u8; LOG_SLOT_BYTES];
    for seq in first..taken {
        if let Some(size) = copy_slot(seq, &mut slot)
            && let Some((record, _)) = LogRecord::parse(&slot[..size])
        {
            f(&record);
        }
    }
}

#[cfg(feature = "ktest")]
pub(crate) mod tests {
    use alloc::string::{String, ToString};
    use alloc::vec;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicU8, Ordering};

    use sumi_abi::{LOG_DEBUG, LOG_ERROR, LOG_INFO, LOG_OK, LOG_WARN};

    use super::*;
    use crate::arch::x86_64::{percpu, smp};
    use crate::ktest::ktest;
    use crate::sched::{self, ExitStatus};
    use crate::time;

    /// The tag whose next record [`at_hold`] stops, when armed.
    const HELD_TAG: &str = "ring-held";

    /// The hold's states: open; armed (stop the next `HELD_TAG` record); held (stopped).
    const OPEN: u8 = 0;
    const ARMED: u8 = 1;
    const HELD: u8 = 2;
    static HOLD: AtomicU8 = AtomicU8::new(OPEN);

    /// The longest a writer stays held: the hold opens by itself after this.
    const LIMIT_NS: u64 = 10_000_000_000;

    /// In `write`, between the slot's two stamps with half the body written (ring lock held,
    /// interrupts off): stops a record tagged [`HELD_TAG`] there while the hold is armed, until
    /// released (at most [`LIMIT_NS`]).
    pub(super) fn at_hold(tag: &str) {
        if tag != HELD_TAG
            || HOLD
                .compare_exchange(ARMED, HELD, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        let start = time::nanos_since_boot();
        while HOLD.load(Ordering::SeqCst) == HELD {
            if time::nanos_since_boot().saturating_sub(start) >= LIMIT_NS {
                HOLD.store(OPEN, Ordering::SeqCst);
                break;
            }
            core::hint::spin_loop();
        }
    }

    /// A writer that the hold stops mid-record.
    fn held_writer() {
        append(
            time::nanos_since_boot(),
            LOG_WARN,
            0,
            0,
            HELD_TAG,
            "the record held half-written",
        );
        sched::exit(0)
    }

    /// Starts a writer on another core and returns once it is stopped between its slot's two
    /// stamps: its thread, and its record's sequence number (nothing after it is published).
    /// Makes sure the ring has wrapped first, so the held record overwrites an older one.
    fn hold_a_writer() -> (sched::ThreadId, u64) {
        while published() < 2 * LOG_SLOTS as u64 {
            append(
                time::nanos_since_boot(),
                LOG_DEBUG,
                0,
                0,
                "ring-fill",
                "a record to fill the ring",
            );
        }
        assert!(smp::cores() >= 2, "needs a second core for the held writer");
        let there = {
            let _irq = crate::sync::IrqOff::new();
            (percpu::index() + 1) % smp::cores()
        };
        HOLD.store(ARMED, Ordering::SeqCst);
        let id = sched::spawn_kernel_on(there, held_writer, "held-writer").expect("a thread");
        let start = time::nanos_since_boot();
        while HOLD.load(Ordering::SeqCst) != HELD {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < LIMIT_NS,
                "the writer never reached its hold"
            );
            sched::yield_now();
        }
        let seq = published();
        // Relaxed: the writer stored it before it stopped, and is stopped still.
        assert_eq!(
            TAKEN.load(Ordering::Relaxed),
            seq + 1,
            "the held record is the last one taken"
        );
        (id, seq)
    }

    /// Lets the held writer finish, and waits for it.
    fn release_writer(id: sched::ThreadId) {
        HOLD.store(OPEN, Ordering::SeqCst);
        assert_eq!(sched::join(id), ExitStatus::Exited(0));
    }

    /// Every record from `from` to what is published now: (sequence numbers, records with the
    /// tag `tag` as (level, text)).
    fn read_all(from: u64, tag: &str) -> (Vec<u64>, Vec<(u8, String)>) {
        let mut buf = vec![0u8; LOG_SLOTS * LOG_SLOT_BYTES];
        let mut seqs = Vec::new();
        let mut tagged = Vec::new();
        let mut next = from;
        loop {
            let (n, after) = read(next, &mut buf);
            let mut rest = &buf[..n];
            while let Some((record, size)) = LogRecord::parse(rest) {
                seqs.push(record.seq);
                if record.tag == tag {
                    tagged.push((record.level, record.text.to_string()));
                }
                rest = &rest[size..];
            }
            assert!(rest.is_empty(), "read returned a part of a record");
            next = after;
            if n == 0 {
                return (seqs, tagged);
            }
        }
    }

    ktest!(log_ring_keeps_order_and_levels, {
        let from = published();
        let levels = [LOG_DEBUG, LOG_INFO, LOG_WARN, LOG_ERROR, LOG_OK];
        for level in levels {
            for i in 0..10 {
                append(
                    time::nanos_since_boot(),
                    level,
                    0,
                    0,
                    "ordertest",
                    &alloc::format!("{level} {i}"),
                );
            }
        }
        let (seqs, records) = read_all(from, "ordertest");
        let expected: Vec<(u8, String)> = levels
            .iter()
            .flat_map(|&l| (0..10).map(move |i| (l, alloc::format!("{l} {i}"))))
            .collect();
        assert_eq!(records, expected, "the records as written, in order");
        assert!(
            seqs.windows(2).all(|w| w[0] < w[1]),
            "sequence numbers rise"
        );
        // A long line continues in the next records, with the same time and tag; a long tag is
        // cut to 32 bytes; text is cut on a character boundary.
        let from = published();
        let tag = "t".repeat(40);
        let text = alloc::format!("{}{}", "a".repeat(439), "é".repeat(300));
        append(time::nanos_since_boot(), LOG_INFO, 7, 3, &tag, &text);
        let mut buf = vec![0u8; 4 * LOG_SLOT_BYTES];
        let mut pieces: Vec<(u64, String)> = Vec::new();
        let mut next = from;
        while pieces.iter().map(|(_, t)| t.len()).sum::<usize>() < text.len() {
            let (n, after) = read(next, &mut buf);
            assert!(n > 0, "the continuation records are there");
            let mut rest = &buf[..n];
            while let Some((record, size)) = LogRecord::parse(rest) {
                if record.pid == 7 {
                    assert_eq!((record.tag, record.app), (&tag[..32], 3));
                    pieces.push((record.time_ns, record.text.to_string()));
                }
                rest = &rest[size..];
            }
            next = after;
        }
        let texts: Vec<&str> = pieces.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(texts.concat(), text);
        assert_eq!(texts.len(), 3, "1039 bytes in records of at most 440");
        assert_eq!(texts[0].len(), 439, "cut before a two-byte character");
        assert!(texts.iter().all(|t| t.len() <= LOG_TEXT_MAX));
        assert!(pieces.iter().all(|(t, _)| *t == pieces[0].0), "one time");
    });

    ktest!(log_reader_sees_gap_not_torn, {
        // Review Focus 1: a writer stopped between the two stamps of slot k, overwriting the
        // record k held, half its body new. A read of everything the ring holds returns the
        // records in the slots before and after k, whole, and not k's.
        // Allocated first: nothing here waits on another core while the writer is held.
        let mut buf = vec![0u8; LOG_SLOTS * LOG_SLOT_BYTES];
        let (id, held) = hold_a_writer();
        let k = held as usize % LOG_SLOTS;
        // The slot is torn: its stamp odd, its first word the new record's.
        let torn = (
            STAMPS[k].load(Ordering::SeqCst),
            BODIES[k][0].load(Ordering::SeqCst),
        );
        let (n, next) = read(0, &mut buf);
        release_writer(id);
        assert_eq!(torn, (2 * held + 1, held), "slot {k} was torn");
        let oldest = held - LOG_SLOTS as u64;
        let mut seqs = Vec::new();
        let mut rest = &buf[..n];
        while let Some((record, size)) = LogRecord::parse(rest) {
            assert_ne!(record.seq, held, "the half-written record was read");
            seqs.push(record.seq);
            rest = &rest[size..];
        }
        assert!(rest.is_empty(), "read returned a part of a record");
        // The 511 records in every other slot, those after k (older) and before it (newer):
        // the one slot k held is the gap.
        let expected: Vec<u64> = (oldest + 1..held).collect();
        assert_eq!(seqs, expected, "every record but slot k's, in order");
        assert_eq!(next, held, "the reader goes on at the held record");
        // Released, the record is whole and reads like any other.
        let (seqs, records) = read_all(held, HELD_TAG);
        assert_eq!(seqs.first(), Some(&held));
        assert_eq!(
            records,
            [(LOG_WARN, "the record held half-written".to_string())]
        );
    });

    ktest!(panic_skips_half_written_record, {
        // Review Focus 1, the panic page's side: with a writer cut off between its stamps
        // (as a panic would leave it, the lock held), the last 20 records yield 19 whole ones
        // and skip the half-written one, without taking the lock.
        // Allocated first: nothing here waits on another core while the writer is held.
        let mut seqs = Vec::with_capacity(20);
        let (id, held) = hold_a_writer();
        last_records_unlocked(20, |r| seqs.push(r.seq));
        release_writer(id);
        assert!(
            !seqs.contains(&held),
            "the half-written record was passed on"
        );
        let expected: Vec<u64> = (held - 19..held).collect();
        assert_eq!(seqs, expected, "the 19 whole records before the held one");
        // Released, it is passed on like any other.
        let mut last = None;
        last_records_unlocked(LOG_SLOTS, |r| {
            if r.seq == held {
                last = Some(r.text.to_string());
            }
        });
        assert_eq!(last.as_deref(), Some("the record held half-written"));
    });
}
