//! `dnsfake`: the fake DNS server of `dnsd`'s guest check (phase 11 milestone 3 plan, Task 9,
//! decision 1). QEMU's `guestfwd` forwards TCP only and a DNS query is UDP, so the server the
//! login test disk names (`/etc/net.conf`: `net0 = dhcp dns 127.0.0.1`) runs in the guest, on
//! UDP 127.0.0.1:53: loopback needs no listen grant, and takes datagrams from any sender
//! (invariant NET4). `dnsd` sends each query from a fresh socket on a random port, connected to
//! 127.0.0.1:53; each reply goes back to the address and port the query came from.
//!
//! What it answers, building each reply by hand (RFC 1035 §4: the query's id, `QR`, `RD` and
//! `RA` set, the one question echoed, an A record whose name is a compression pointer to the
//! question's, TTL [`TTL_S`]):
//! - `fake.test`: 10.0.2.77;
//! - `nx.test`: a name error (`RCODE` 3), no answer;
//! - `spoofed.test`: first a reply with the wrong id (the query's id with its low bit flipped)
//!   and another address, 10.0.2.66, which `dnsd` must drop (invariant NET9), then the right
//!   one with 10.0.2.78; were the forged reply taken, `dnscheck` would see 10.0.2.66 and fail;
//! - any other name, or a query it cannot read: a name error (or nothing, for a query too
//!   short to hold an id).
//!
//! It logs `dnsfake: ready` once bound and one line per query (`dnsfake: <name> from
//! 127.0.0.1:<port>`), and serves until `netd` goes.
//!
//! Bootstrap: `debug_log`, `ns` (`/boot /svc/net`).
//!
//! Exit codes: 1 a failure (logged `dnsfake: FAIL <what>: <reason>`); 2 a bootstrap handle is
//! missing. It never exits 0: it serves until stopped.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use sumi_net::{Net, NetError, Sys, UdpSocket};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Handle, WAIT_FOREVER, bootstrap, deadline_after, debug_format};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long `netd`'s node may take to answer the open.
const OPEN_NS: u64 = 10 * SECOND;
/// How long one request to `netd` may take.
const ANSWER_NS: u64 = 10 * SECOND;

const LOOPBACK: [u8; 4] = [127, 0, 0, 1];
const DNS_PORT: u16 = 53;
/// The TTL of every answer.
const TTL_S: u32 = 60;
/// `fake.test`'s address.
const FAKE: [u8; 4] = [10, 0, 2, 77];
/// `spoofed.test`'s address, in the reply with the right id.
const SPOOFED: [u8; 4] = [10, 0, 2, 78];
/// The address in `spoofed.test`'s forged reply (wrong id): never to be answered.
const FORGED: [u8; 4] = [10, 0, 2, 66];

const HEADER_LEN: usize = 12;
const FLAG_QR: u16 = 0x8000;
const FLAG_RD: u16 = 0x0100;
const FLAG_RA: u16 = 0x0080;
const RCODE_NAME_ERROR: u16 = 3;
const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;
/// A compression pointer to the question's name, which starts right after the header.
const POINTER_TO_QUESTION: [u8; 2] = [0xc0, HEADER_LEN as u8];

/// A query as far as the replies need it.
struct Query {
    id: u16,
    /// The question's name, lowercase and dotted (`fake.test`).
    name: String,
    /// The question as it came (its name, type and class), echoed in the reply.
    question: Vec<u8>,
    /// Type A, class IN.
    is_a: bool,
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

/// Reads `msg`'s one question (a name without compression, as `dnsd` sends it). `None` if the
/// message is not a query it can read.
fn read_query(msg: &[u8]) -> Option<Query> {
    let id = be16(msg, 0)?;
    let flags = be16(msg, 2)?;
    if flags & FLAG_QR != 0 || be16(msg, 4)? != 1 {
        return None;
    }
    let mut pos = HEADER_LEN;
    let mut name = String::new();
    loop {
        let len = usize::from(*msg.get(pos)?);
        if len == 0 {
            pos += 1;
            break;
        }
        // A pointer or a reserved label kind: not in a query `dnsd` sends.
        if len > 63 {
            return None;
        }
        let label = msg.get(pos + 1..pos + 1 + len)?;
        if !name.is_empty() {
            name.push('.');
        }
        name.extend(label.iter().map(|b| char::from(b.to_ascii_lowercase())));
        pos += 1 + len;
        if pos - HEADER_LEN > 255 {
            return None;
        }
    }
    let is_a = be16(msg, pos)? == TYPE_A && be16(msg, pos + 2)? == CLASS_IN;
    let question = msg.get(HEADER_LEN..pos + 4)?.to_vec();
    Some(Query {
        id,
        name,
        question,
        is_a,
    })
}

/// The reply to `q` with `id`: one A record with `addr`, or a name error with `None`.
fn reply(q: &Query, id: u16, addr: Option<[u8; 4]>) -> Vec<u8> {
    let rcode = if addr.is_some() { 0 } else { RCODE_NAME_ERROR };
    let flags = FLAG_QR | FLAG_RD | FLAG_RA | rcode;
    let ancount: u16 = if addr.is_some() { 1 } else { 0 };
    let mut out = Vec::with_capacity(HEADER_LEN + q.question.len() + 16);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    // QDCOUNT 1, ANCOUNT, NSCOUNT 0, ARCOUNT 0.
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&ancount.to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&q.question);
    if let Some(a) = addr {
        out.extend_from_slice(&POINTER_TO_QUESTION);
        out.extend_from_slice(&TYPE_A.to_be_bytes());
        out.extend_from_slice(&CLASS_IN.to_be_bytes());
        out.extend_from_slice(&TTL_S.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&a);
    }
    out
}

/// The replies to `q`, in the order they are sent.
fn replies(q: &Query) -> Vec<Vec<u8>> {
    match (q.is_a, q.name.as_str()) {
        (true, "fake.test") => alloc::vec![reply(q, q.id, Some(FAKE))],
        (true, "spoofed.test") => alloc::vec![
            reply(q, q.id ^ 1, Some(FORGED)),
            reply(q, q.id, Some(SPOOFED)),
        ],
        _ => alloc::vec![reply(q, q.id, None)],
    }
}

fn log(h: Handle, line: &str) {
    let _ = debug_format(h, format_args!("{line}"));
}

/// A failure: what was being done and why.
struct Fail {
    what: &'static str,
    why: String,
}

fn fail(what: &'static str) -> impl FnOnce(NetError) -> Fail {
    move |e| Fail {
        what,
        why: alloc::format!("{e:?}"),
    }
}

fn run(out: Handle, view: Handle) -> Result<(), Fail> {
    let n = Net::open(Sys, view, deadline_after(OPEN_NS)).map_err(|s| Fail {
        what: "open /svc/net",
        why: StatusName(s).to_string(),
    })?;
    let mut no_grant = None;
    let mut sock = UdpSocket::bind(
        &n,
        LOOPBACK,
        DNS_PORT,
        &mut no_grant,
        deadline_after(ANSWER_NS),
    )
    .map_err(fail("bind 127.0.0.1:53"))?;
    log(out, "dnsfake: ready");
    loop {
        let d = sock.recv_from(WAIT_FOREVER).map_err(fail("recv"))?;
        let Some(q) = read_query(&d.bytes) else {
            let _ = debug_format(
                out,
                format_args!(
                    "dnsfake: unreadable query ({} bytes) from {}.{}.{}.{}:{}",
                    d.bytes.len(),
                    d.addr[0],
                    d.addr[1],
                    d.addr[2],
                    d.addr[3],
                    d.port
                ),
            );
            continue;
        };
        let _ = debug_format(
            out,
            format_args!(
                "dnsfake: {} from {}.{}.{}.{}:{}",
                q.name, d.addr[0], d.addr[1], d.addr[2], d.addr[3], d.port
            ),
        );
        for r in replies(&q) {
            sock.send_to(d.addr, d.port, &r, deadline_after(ANSWER_NS))
                .map_err(fail("send"))?;
        }
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(out) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        log(out, "dnsfake: FAIL bootstrap: missing ns");
        return 2;
    };
    match run(out, view) {
        Ok(()) => 0,
        Err(Fail { what, why }) => {
            let _ = debug_format(out, format_args!("dnsfake: FAIL {what}: {why}"));
            1
        }
    }
}
