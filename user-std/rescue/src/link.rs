//! The menu's questions to the rescue pool (KuraFS 6J-7, invariant K-R5): asked on a worker, on
//! a connection to one of `kurafsd rescue`'s tree nodes below `/pool`, which answers them
//! read-only with no approval. Each function here is one job; none sends anything that writes,
//! and a check stops when its cancel flag is set (the worker then closes the connection, which
//! ends the check in `kurafsd`). [`inspect`] and [`check`] ask for what only administrators read
//! online; the menu offers them only with `sumi_rescue::ADMIN_READS` (off pending the owner),
//! and `kurafsd` refuses them without it.

use std::sync::atomic::{AtomicBool, Ordering};

use sumi_proto::header::Header;
use sumi_proto::kura::rescue::{self, RewindAsk, RewindView, RootRef};
use sumi_proto::kura::{self, Op, Page, Request, Row};
use sumi_proto::{BAD_MESSAGE, BUSY, IO, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED};

/// A connection to the rescue pool.
pub trait Link {
    /// Send `msg` and put the reply in `reply`: its length.
    fn call(&mut self, msg: &[u8], reply: &mut [u8]) -> Result<usize, Status>;
}

/// The most polls of one check: as `kura check` (six hours of polls at its pace).
pub const MAX_POLLS: usize = 6 * 60 * 60 * 200;

/// A failed question in words.
pub fn failed(s: Status) -> String {
    let why = match s {
        IO => "the disk could not be read",
        BUSY => "the pool is busy",
        UNAVAILABLE => "the storage service did not answer",
        NOT_FOUND | UNSUPPORTED => "the storage service does not answer this here",
        BAD_MESSAGE => "the answer could not be read",
        _ if (-12..0).contains(&s) => "the storage service refused it",
        _ => "it failed",
    };
    format!("No answer: {why} ({s}).")
}

/// One question and its checked answer: the same ordinal, `OK`.
fn ask<T>(
    link: &mut impl Link,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    reply_max: usize,
    decode: impl FnOnce(&[u8]) -> Result<T, Status>,
) -> Result<T, Status> {
    let mut msg = vec![0; kura::MAX];
    let n = encode(&mut msg)?;
    msg.truncate(n);
    let mut reply = vec![0; reply_max];
    let got = link.call(&msg, &mut reply)?;
    let bytes = reply.get(..got).ok_or(BAD_MESSAGE)?;
    let (asked, h) = (Header::decode(&msg)?, Header::decode(bytes)?);
    if h.ordinal != asked.ordinal {
        return Err(BAD_MESSAGE);
    }
    if h.status != OK {
        return Err(h.status);
    }
    decode(bytes)
}

fn manage(link: &mut impl Link, q: &Request) -> Result<Page, Status> {
    ask(link, |b| q.encode(b), kura::MAX, Page::decode)
}

/// The header's pool line: the public state only (owner ruling 20: with no password, only what
/// is open to everyone), as `kura status` shows it.
pub fn pool_line(link: &mut impl Link) -> String {
    match manage(link, &Request::new(Op::Health)).map(|p| p.row) {
        Ok(Row::Health { state, read_only }) => {
            let writes = if read_only {
                " New writes are refused."
            } else {
                ""
            };
            format!("Pool state: {}.{writes}", state.word())
        }
        Ok(_) => format!("Pool: {}", failed(BAD_MESSAGE)),
        Err(s) => format!("Pool: {}", failed(s)),
    }
}

/// Inspect health: the pool line and the administrator's report (counts, never names), from
/// the recorded evidence, with no scan.
pub fn inspect(link: &mut impl Link) -> Vec<String> {
    let mut out = vec![pool_line(link)];
    out.push(
        match manage(link, &Request::new(Op::PoolStatus)).map(|p| p.row) {
            Ok(Row::Report { poll: 0, text }) => text,
            Ok(_) => failed(BAD_MESSAGE),
            Err(s) => failed(s),
        },
    );
    out
}

/// Check for damage: start a check, then poll it until it ends, `cancel` is set or
/// [`MAX_POLLS`]; `progress` gets each running answer's text, `pause` runs between polls.
/// The final lines: the result, or why there is none.
pub fn check(
    link: &mut impl Link,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&str),
    mut pause: impl FnMut(),
) -> Vec<String> {
    let mut q = Request::new(Op::Check);
    let mut started = false;
    for _ in 0..MAX_POLLS {
        if cancel.load(Ordering::Relaxed) {
            return vec!["Stopped. The check ended; nothing was changed.".into()];
        }
        match manage(link, &q).map(|p| p.row) {
            Ok(Row::Report { poll: 0, text }) => return vec![text],
            Ok(Row::Report { poll, text }) if q.value == 0 || poll == q.value => {
                q.value = poll;
                started = true;
                progress(&text);
            }
            // `kurafsd` keeps an unstarted check across a busy turn.
            Err(BUSY) if started => {}
            Err(BUSY) => return vec!["A check is already running.".into()],
            Ok(_) => return vec![failed(BAD_MESSAGE)],
            Err(s) => return vec![failed(s)],
        }
        pause();
    }
    vec!["The check took too long and was stopped.".into()]
}

/// The rewind view: the list of retained states (`root` `None`) or one state's preview,
/// read-only. Never a rewind: nothing here can ask for one.
pub fn rewind(link: &mut impl Link, root: Option<RootRef>) -> Result<RewindView, String> {
    ask(
        link,
        |b| RewindAsk { root }.encode(b),
        rescue::REWIND_MAX,
        RewindView::decode,
    )
    .map_err(failed)
}
