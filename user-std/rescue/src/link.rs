//! The menu's read-only questions to the rescue pool (K-R5).
//! An ordinary tree connection carries public health and the public
//! check, including all its polls. A protected request consumes one
//! foreground proof callback on a separate, freshly opened tree.

use std::sync::atomic::{AtomicBool, Ordering};

use sumi_proto::header::Header;
use sumi_proto::kura::rescue::{self, RewindAsk, RewindView, RootRef};
use sumi_proto::kura::{self, Op, Page, Request, Row};
use sumi_proto::{
    BAD_MESSAGE, BUSY, CANCELLED, IO, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED,
};

/// A connection for public requests only.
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
    send: impl FnOnce(&mut [u8], &mut [u8]) -> Result<usize, Status>,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    reply_max: usize,
    decode: impl FnOnce(&[u8]) -> Result<T, Status>,
) -> Result<T, Status> {
    let mut msg = vec![0; kura::MAX];
    let n = encode(&mut msg)?;
    msg.truncate(n);
    let mut reply = vec![0; reply_max];
    let got = send(&mut msg, &mut reply)?;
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

fn public(link: &mut impl Link, q: &Request) -> Result<Page, Status> {
    if !matches!(q.op, Op::Health | Op::Check) {
        return Err(BAD_MESSAGE);
    }
    ask(
        |msg, reply| link.call(msg, reply),
        |b| q.encode(b),
        kura::MAX,
        Page::decode,
    )
}

/// A failed proof must not distinguish missing accounts, a wrong password
/// or a verifier that cannot establish current authority.
fn refused(status: Status) -> String {
    match status {
        CANCELLED => "Request cancelled or timed out.".into(),
        BAD_MESSAGE => failed(status),
        _ => "Access remains locked.".into(),
    }
}

/// The header's pool line: the public state only (owner ruling 20: with no password, only what
/// is open to everyone), as `kura status` shows it.
pub fn pool_line(link: &mut impl Link) -> String {
    match public(link, &Request::new(Op::Health)).map(|p| p.row) {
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

/// Only the public health line can travel on `link`. The current
/// administrator must authorize this one detailed report via `prove`.
pub fn inspect(
    link: &mut impl Link,
    prove: impl FnOnce(&mut [u8], &mut [u8]) -> Result<usize, Status>,
) -> Vec<String> {
    let line = pool_line(link);
    let request = Request::new(Op::PoolStatus);
    let report = match ask(prove, |b| request.encode(b), kura::MAX, Page::decode) {
        Ok(Page {
            next: 0,
            row: Row::Report { poll: 0, text },
            ..
        }) => text,
        Ok(_) => failed(BAD_MESSAGE),
        Err(s) => refused(s),
    };
    vec![line, report]
}

/// Check the public reply shape before the menu or shell prints it.
/// The request value is zero only at start. The server supplies a
/// nonzero token for every incomplete observation. Only a later poll
/// can finish the scan. Reject legacy reports with private details,
/// including any that put them only in the free-form text.
pub fn check_page(page: Page, expected: u64) -> Result<(u64, String), Status> {
    let Page {
        revision: 0,
        next: 0,
        row: Row::Report { poll, text },
    } = page
    else {
        return Err(BAD_MESSAGE);
    };
    match (expected, poll, text.as_str()) {
        (0, 1.., "Check requested. Coverage incomplete.") => {}
        (
            1..,
            0,
            "Check completed. No damage found. No repairs."
            | "Check completed with findings. No repairs.",
        ) => {}
        (1.., _, "Checking. Coverage incomplete.") if poll == expected => {}
        _ => return Err(BAD_MESSAGE),
    }
    Ok((poll, text))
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
    for _ in 0..MAX_POLLS {
        if cancel.load(Ordering::Relaxed) {
            return vec!["Stopped. The check made no changes.".into()];
        }
        match public(link, &q).and_then(|page| check_page(page, q.value)) {
            Ok((0, text)) => return vec![text],
            Ok((poll, text)) => {
                q.value = poll;
                progress(&text);
            }
            // `kurafsd` keeps an unstarted check across a busy turn.
            Err(BUSY) if q.value != 0 => {}
            Err(BUSY) => return vec!["A check is already running.".into()],
            Err(s) => return vec![failed(s)],
        }
        pause();
    }
    vec!["The check took too long and was stopped.".into()]
}

/// Ask for the protected list or exactly one protected preview. Never
/// send a write or carry a successful proof over to another selection.
pub fn rewind(
    prove: impl FnOnce(&mut [u8], &mut [u8]) -> Result<usize, Status>,
    root: Option<RootRef>,
) -> Result<RewindView, String> {
    let view = ask(
        prove,
        |b| RewindAsk { root }.encode(b),
        rescue::REWIND_MAX,
        RewindView::decode,
    )
    .map_err(refused)?;
    if root.is_some() && !view.roots.is_empty() {
        return Err(failed(BAD_MESSAGE));
    }
    Ok(view)
}
