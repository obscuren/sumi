//! Exercises the system log through the system calls (plan 7a Task 4, invariants B10 and B11):
//! lines written at each level come back through a log reader with this process's pid, app and
//! name as the tag, whatever it writes; levels outside the four are refused; text is made safe
//! for one line; a long line is cut at `LOG_TEXT_MAX` bytes into records with one time; the
//! reader's rights hold, and the source's (for readers and the kept panic report); at most
//! `LOG_READERS_MAX` readers live at a time; and a buffer that holds no record is refused.
//! Exits with 0 if every rule held, otherwise with the number of the first check that failed.
//!
//! Its bootstrap passes the debug log as `debug_log` and the log source as `log_source`.
#![no_std]
#![no_main]

use sumi_rt::log::Records;
use sumi_rt::{
    Error, Handle, LOG_DEBUG, LOG_ERROR, LOG_INFO, LOG_READERS_MAX, LOG_RECORD_MAX, LOG_TEXT_MAX,
    LOG_WARN, LogRecordView, MsgInfo, SIG_READABLE, bootstrap, channel_create, channel_read,
    channel_write, deadline_after, debug_write, handle_close, handle_duplicate, log_panic_report,
    log_read, log_read_raw, log_reader_create, log_write, log_write_raw, rights, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// The name this program is started with: the kernel tags its lines with it.
const NAME: &str = "log_rules";

/// How long a check waits for a signal that must come: long, for TCG.
const SECOND: u64 = 1_000_000_000;

/// This process's pid and app, as the kernel stamps them on a message it sends (to itself).
fn me() -> Option<(u64, u64)> {
    let (a, b) = channel_create().ok()?;
    channel_write(a, b"me", &[]).ok()?;
    let mut bytes = [0u8; 2];
    let mut info = MsgInfo::default();
    let read = channel_read(b, &mut bytes, &mut [], &mut info);
    let _ = handle_close(a);
    let _ = handle_close(b);
    read.ok()?;
    Some((info.stamp.pid, info.stamp.app))
}

/// Reads every record `reader` has not read yet, passing each to `f`.
fn drain(reader: Handle, mut f: impl FnMut(&LogRecordView)) -> Result<(), Error> {
    let mut buf = [0u8; 4096];
    loop {
        let n = log_read(reader, &mut buf)?;
        if n == 0 {
            return Ok(());
        }
        for record in Records::new(&buf[..n]) {
            f(&record);
        }
    }
}

/// What came back of this program's own lines in one drain: for each marker in `markers`, the
/// record that carries it (the last one, if several).
fn find<'a, const N: usize>(
    reader: Handle,
    markers: [&str; N],
    out: &'a mut [Option<Found>; N],
) -> Result<&'a [Option<Found>; N], Error> {
    drain(reader, |r| {
        for (i, m) in markers.iter().enumerate() {
            if r.text == *m {
                out[i] = Some(Found::of(r));
            }
        }
    })?;
    Ok(out)
}

/// What a record says about its writer.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Found {
    seq: u64,
    pid: u64,
    app: u64,
    level: u8,
    /// The tag was [`NAME`].
    tagged: bool,
}

impl Found {
    fn of(r: &LogRecordView) -> Found {
        Found {
            seq: r.seq,
            pid: r.pid,
            app: r.app,
            level: r.level,
            tagged: r.tag == NAME,
        }
    }
}

/// Lines at each level, read back in order with this process's pid, app and name, and
/// `debug_write` at `LOG_INFO`. Returns 0, or the number of the check that failed.
fn levels(log: Handle, reader: Handle, pid: u64, app: u64) -> i64 {
    let markers = [
        "log_rules at debug",
        "log_rules at info",
        "log_rules at warn",
        "log_rules at error",
    ];
    for (level, text) in [LOG_DEBUG, LOG_INFO, LOG_WARN, LOG_ERROR]
        .iter()
        .zip(markers)
    {
        check!(10 + i64::from(*level), log_write(log, *level, text).is_ok());
    }
    check!(14, debug_write(log, "log_rules plain").is_ok());
    // Readable: the reader has records it has not read.
    check!(
        15,
        wait_one(reader, SIG_READABLE, deadline_after(5 * SECOND))
            .is_ok_and(|s| s & SIG_READABLE != 0)
    );
    let mut found = [None; 5];
    let Ok(found) = find(
        reader,
        [
            markers[0],
            markers[1],
            markers[2],
            markers[3],
            "log_rules plain",
        ],
        &mut found,
    ) else {
        return 16;
    };
    let mut last_seq = None;
    for (i, f) in found.iter().enumerate() {
        let Some(f) = f else {
            return 20 + i as i64;
        };
        // The kernel's pid, app and tag, whatever the program wrote.
        check!(30 + i as i64, f.pid == pid && f.app == app && f.tagged);
        // `debug_write` is `log_write` at info.
        let level = if i == 4 { LOG_INFO } else { i as u8 };
        check!(40 + i as i64, f.level == level);
        // In the order written.
        check!(50 + i as i64, last_seq.is_none_or(|s| s < f.seq));
        last_seq = Some(f.seq);
    }
    0
}

/// Levels outside the four, and handles of the wrong kind or without `WRITE`.
fn refused(log: Handle, source: Handle, reader: Handle) -> i64 {
    let text = "log_rules refused";
    let write = |h: Handle, level: u64| log_write_raw(h, level, text.as_ptr() as u64, 17);
    check!(60, write(log, 4) == Error::Invalid as i64);
    check!(61, write(log, 9) == Error::Invalid as i64);
    check!(62, write(log, (1 << 32) | 1) == Error::Invalid as i64);
    check!(63, write(log, u64::MAX) == Error::Invalid as i64);
    check!(64, write(log, 0) == 17);
    // The handle is checked first.
    check!(65, write(reader, 1) == Error::WrongType as i64);
    check!(66, write(source, 1) == Error::WrongType as i64);
    let Ok(no_write) = handle_duplicate(log, rights::DUPLICATE) else {
        return 67;
    };
    check!(68, write(no_write, 1) == Error::AccessDenied as i64);
    check!(69, write(no_write, 9) == Error::AccessDenied as i64);
    check!(70, handle_close(no_write).is_ok());
    0
}

/// Text that would break out of its line comes back escaped.
fn sanitised(log: Handle, reader: Handle) -> i64 {
    check!(
        80,
        log_write(log, LOG_INFO, "log_rules a\nb\x1bc\\d\u{202e}e\u{2028}f").is_ok()
    );
    let mut found = None;
    let drained = drain(reader, |r| {
        if r.tag == NAME && r.text.starts_with("log_rules a") {
            let mut copy = [0u8; 64];
            let n = r.text.len().min(64);
            copy[..n].copy_from_slice(&r.text.as_bytes()[..n]);
            found = Some((copy, n));
        }
    });
    check!(81, drained.is_ok());
    let Some((copy, n)) = found else {
        return 82;
    };
    check!(
        83,
        &copy[..n] == b"log_rules a\\x0ab\\x1bc\\\\d\\u{202e}e\\u{2028}f"
    );
    0
}

/// A line longer than a record's text continues in the next record, cut at `LOG_TEXT_MAX`
/// bytes, every record with the line's time.
fn long_line(log: Handle, reader: Handle, pid: u64) -> i64 {
    const PREFIX: &[u8] = b"log_rules long ";
    let mut bytes = [b'x'; 600];
    bytes[..PREFIX.len()].copy_from_slice(PREFIX);
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return 130;
    };
    check!(131, log_write(log, LOG_INFO, text).is_ok());
    // (length, time, whole and as written) of each of this process's records, up to 4.
    let mut pieces = [(0usize, 0u64, false); 4];
    let mut count = 0;
    let mut at = 0;
    let drained = drain(reader, |r| {
        if r.pid != pid || r.tag != NAME {
            return;
        }
        if count < pieces.len() {
            let len = r.text.len();
            let as_written = bytes.get(at..at + len) == Some(r.text.as_bytes());
            pieces[count] = (len, r.time_ns, as_written);
            at += len;
        }
        count += 1;
    });
    check!(132, drained.is_ok());
    check!(133, count == 2);
    check!(
        134,
        pieces[0].0 == LOG_TEXT_MAX && pieces[1].0 == 600 - LOG_TEXT_MAX
    );
    check!(135, pieces[0].2 && pieces[1].2);
    check!(136, pieces[0].1 == pieces[1].1);
    0
}

/// The reader's own rights, and the source's.
fn reader_rights(log: Handle, source: Handle, reader: Handle) -> i64 {
    let mut buf = [0u8; LOG_RECORD_MAX];
    let Ok(wait_only) = handle_duplicate(reader, rights::WAIT) else {
        return 90;
    };
    check!(
        91,
        log_read(wait_only, &mut buf) == Err(Error::AccessDenied)
    );
    check!(92, handle_close(wait_only).is_ok());
    check!(93, log_read(source, &mut buf) == Err(Error::WrongType));
    check!(94, log_read(log, &mut buf) == Err(Error::WrongType));
    check!(95, log_reader_create(log) == Err(Error::WrongType));
    check!(96, log_reader_create(reader) == Err(Error::WrongType));
    let Ok(no_read) = handle_duplicate(source, rights::DUPLICATE) else {
        return 97;
    };
    check!(98, log_reader_create(no_read) == Err(Error::AccessDenied));
    // The kept panic report needs `READ` on the source too; this boot had no panic before it.
    check!(
        100,
        log_panic_report(no_read, &mut buf) == Err(Error::AccessDenied)
    );
    check!(
        101,
        log_panic_report(reader, &mut buf) == Err(Error::WrongType)
    );
    check!(102, log_panic_report(source, &mut []) == Ok(0));
    check!(99, handle_close(no_read).is_ok());
    0
}

/// A buffer that holds no record is refused; a fresh reader starts at the oldest record.
fn small_buffer(source: Handle) -> i64 {
    let Ok(fresh) = log_reader_create(source) else {
        return 110;
    };
    let mut buf = [0u8; LOG_RECORD_MAX];
    check!(
        111,
        log_read_raw(fresh, buf.as_mut_ptr() as u64, 8) == Error::Invalid as i64
    );
    // A whole slot's worth always holds the next record.
    let Ok(n) = log_read(fresh, &mut buf) else {
        return 112;
    };
    let mut records = Records::new(&buf[..n]);
    check!(113, records.next().is_some());
    check!(114, handle_close(fresh).is_ok());
    0
}

/// At most `LOG_READERS_MAX` readers alive; closing one makes room for one.
fn reader_limit(source: Handle) -> i64 {
    let mut readers = [Handle(0); LOG_READERS_MAX];
    for r in &mut readers {
        let Ok(h) = log_reader_create(source) else {
            return 120;
        };
        *r = h;
    }
    check!(121, log_reader_create(source) == Err(Error::NoMemory));
    check!(122, handle_close(readers[3]).is_ok());
    let Ok(again) = log_reader_create(source) else {
        return 123;
    };
    readers[3] = again;
    check!(124, log_reader_create(source) == Err(Error::NoMemory));
    for r in readers {
        check!(125, handle_close(r).is_ok());
    }
    let Ok(one) = log_reader_create(source) else {
        return 126;
    };
    check!(127, handle_close(one).is_ok());
    0
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(source)) = (boot.take("debug_log"), boot.take("log_source")) else {
        return 1;
    };
    let Some((pid, app)) = me() else {
        return 2;
    };
    check!(3, pid != 0 && app != 0);
    let Ok(reader) = log_reader_create(source) else {
        return 4;
    };
    for result in [
        levels(log, reader, pid, app),
        refused(log, source, reader),
        sanitised(log, reader),
        long_line(log, reader, pid),
        reader_rights(log, source, reader),
    ] {
        if result != 0 {
            return result;
        }
    }
    check!(5, handle_close(reader).is_ok());
    for result in [small_buffer(source), reader_limit(source)] {
        if result != 0 {
            return result;
        }
    }
    let _ = debug_write(log, "rules held");
    0
}
