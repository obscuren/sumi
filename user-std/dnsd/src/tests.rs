//! Host tests of `dnsd`'s decisions (milestone 3 plan, Task 3), Review Focus 1–5 among them.

use sumi_abi::Error;
use sumi_proto::dns::Resolved;
use sumi_proto::{BUSY, NOT_FOUND, Status, UNAVAILABLE, from_error};

use crate::Ipv4;
use crate::backoff::{Backoff, REOPEN_FIRST_NS, REOPEN_MAX_NS};
use crate::cache::{Cache, Cached, NEGATIVE_TTL_S, TTL_MAX_S, TTL_MIN_S};
use crate::hosts::{HOSTS_ENTRIES_MAX, HOSTS_MAX_BYTES, Hosts};
use crate::limits::{QUERIES_PER_APP, QUERIES_TOTAL, Queries};
use crate::name::{dotted_quad, normalize};
use crate::resolver::{Action, ClientRef, Dropped, Local, Resolver, TryId};
use crate::trouble::{TROUBLE_LOG_MAX, TROUBLE_WINDOW_NS, Trouble};
use crate::wire::{self, Answer, Rejected};

/// One second, in the nanoseconds every `now` is counted in.
const S: u64 = 1_000_000_000;

const S1: Ipv4 = [10, 0, 2, 3];
const S2: Ipv4 = [192, 168, 1, 1];
const S3: Ipv4 = [8, 8, 8, 8];
const S4: Ipv4 = [1, 1, 1, 1];
const S5: Ipv4 = [9, 9, 9, 9];

fn invalid() -> Status {
    from_error(Error::Invalid)
}

fn timed_out() -> Status {
    from_error(Error::TimedOut)
}

// ---- Building replies ----

/// `name` in the wire's form: length-prefixed labels and a zero.
fn wname(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for label in name.split('.').filter(|l| !l.is_empty()) {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out
}

/// A resource record; `owner` is already in the wire's form (a name or a pointer).
#[derive(Clone)]
struct Rr {
    owner: Vec<u8>,
    rtype: u16,
    class: u16,
    ttl: u32,
    rdata: Vec<u8>,
}

fn a(owner: &str, ttl: u32, addr: Ipv4) -> Rr {
    Rr {
        owner: wname(owner),
        rtype: 1,
        class: 1,
        ttl,
        rdata: addr.to_vec(),
    }
}

fn cname(owner: &str, ttl: u32, target: &str) -> Rr {
    Rr {
        owner: wname(owner),
        rtype: 5,
        class: 1,
        ttl,
        rdata: wname(target),
    }
}

fn put_rr(out: &mut Vec<u8>, rr: &Rr) {
    out.extend_from_slice(&rr.owner);
    out.extend_from_slice(&rr.rtype.to_be_bytes());
    out.extend_from_slice(&rr.class.to_be_bytes());
    out.extend_from_slice(&rr.ttl.to_be_bytes());
    out.extend_from_slice(&(rr.rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(&rr.rdata);
}

/// QR, RD and RA set, the opcode 0.
const REPLY_FLAGS: u16 = 0x8180;

/// A whole message: the header, one question (`qname`, `qtype`, class `qclass`) and the three
/// sections.
#[allow(clippy::too_many_arguments)]
fn message(
    id: u16,
    flags: u16,
    qname: &str,
    qtype: u16,
    qclass: u16,
    answers: &[Rr],
    authority: &[Rr],
    additional: &[Rr],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    for n in [1, answers.len(), authority.len(), additional.len()] {
        out.extend_from_slice(&(n as u16).to_be_bytes());
    }
    out.extend_from_slice(&wname(qname));
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&qclass.to_be_bytes());
    for rr in answers.iter().chain(authority).chain(additional) {
        put_rr(&mut out, rr);
    }
    out
}

/// A `NOERROR` reply to the A question for `name` with `answers`.
fn reply(id: u16, name: &str, answers: &[Rr]) -> Vec<u8> {
    message(id, REPLY_FLAGS, name, 1, 1, answers, &[], &[])
}

/// A reply with the given RCODE and no records.
fn reply_rcode(id: u16, name: &str, rcode: u16) -> Vec<u8> {
    message(id, REPLY_FLAGS | rcode, name, 1, 1, &[], &[], &[])
}

// ---- Reading actions ----

fn opens(actions: &[Action]) -> Vec<(TryId, Ipv4, Vec<u8>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Open {
                try_id,
                server,
                bytes,
            } => Some((*try_id, *server, bytes.clone())),
            _ => None,
        })
        .collect()
}

fn closes(actions: &[Action]) -> Vec<TryId> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Close { try_id } => Some(*try_id),
            _ => None,
        })
        .collect()
}

fn answers(actions: &[Action]) -> Vec<(ClientRef, Result<Resolved, Status>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Answer { client, result } => Some((*client, result.clone())),
            _ => None,
        })
        .collect()
}

fn drops(actions: &[Action]) -> Vec<Dropped> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Dropped { why } => Some(*why),
            _ => None,
        })
        .collect()
}

fn asks(actions: &[Action]) -> bool {
    actions.contains(&Action::AskServers)
}

/// The one `Open` in `actions`: its try, server and the query's id.
fn one_open(actions: &[Action]) -> (TryId, Ipv4, u16) {
    let o = opens(actions);
    assert_eq!(o.len(), 1, "one Open in {actions:?}");
    let (t, s, bytes) = &o[0];
    (*t, *s, u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// The one answer in `actions`.
fn one_answer(actions: &[Action]) -> Result<Resolved, Status> {
    let a = answers(actions);
    assert_eq!(a.len(), 1, "one Answer in {actions:?}");
    a[0].1.clone()
}

fn client(conn: u64) -> ClientRef {
    ClientRef { conn, txid: 1 }
}

fn ok(addrs: &[Ipv4], ttl_s: u32) -> Result<Resolved, Status> {
    Ok(Resolved {
        ttl_s,
        addrs: addrs.to_vec(),
    })
}

/// A resolver with `servers` reported at time 0.
fn resolver(servers: &[Ipv4]) -> Resolver {
    let mut r = Resolver::new(0x5eed);
    r.servers(servers.to_vec(), 0);
    r
}

fn no_hosts() -> Hosts {
    Hosts::parse("")
}

/// Runs `r` from `now` by its wakes until an answer comes; returns every action and the time.
fn run_to_answer(r: &mut Resolver, mut now: u64) -> (Vec<Action>, u64) {
    let mut all = Vec::new();
    for _ in 0..100 {
        let Some(wake) = r.next_wake() else { break };
        assert!(wake >= now, "a wake in the past");
        now = wake;
        let acts = r.tick(now);
        let done = !answers(&acts).is_empty();
        all.extend(acts);
        if done {
            return (all, now);
        }
    }
    panic!("no answer: {all:?}");
}

/// xorshift64*: deterministic, so a failure reproduces (as `sumi-proto`'s tests).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

// ---- The tests ----

#[test]
fn names_are_normalized_or_refused() {
    assert_eq!(normalize("Example.COM."), Ok("example.com".into()));
    assert_eq!(normalize("example.com"), Ok("example.com".into()));
    assert_eq!(normalize("a_b-c.D9"), Ok("a_b-c.d9".into()));
    assert_eq!(normalize("localhost"), Ok("localhost".into()));
    let label63 = "a".repeat(63);
    assert_eq!(normalize(&label63), Ok(label63.clone()));
    // 253 bytes: 63 + 1 + 63 + 1 + 63 + 1 + 61.
    let longest = format!("{label63}.{label63}.{label63}.{}", "b".repeat(61));
    assert_eq!(longest.len(), 253);
    assert_eq!(normalize(&longest), Ok(longest.clone()));
    // A final dot counts toward the 253 (as `sumi_proto::dns::NAME_MAX`).
    let shorter = &longest[..252];
    assert_eq!(normalize(&format!("{shorter}.")), Ok(shorter.into()));

    for bad in [
        String::new(),
        ".".into(),
        "..".into(),
        "a..b".into(),
        ".a".into(),
        "a.b..".into(),
        "a b".into(),
        "a/b".into(),
        "ä.com".into(),
        "a\0b".into(),
        "a*.com".into(),
        "a".repeat(64),
        format!("{}.com", "x".repeat(64)),
        format!("{longest}."),
        format!("{longest}a"),
        "a".repeat(400),
    ] {
        assert_eq!(normalize(&bad), Err(invalid()), "{bad:?}");
    }

    assert_eq!(dotted_quad("10.0.2.15"), Some([10, 0, 2, 15]));
    assert_eq!(dotted_quad("255.255.255.255"), Some([255; 4]));
    for not in [
        "256.1.1.1",
        "1.2.3",
        "1.2.3.4.5",
        "01.2.3.4",
        "1..2.3",
        "a.b.c.d",
        "",
    ] {
        assert_eq!(dotted_quad(not), None, "{not:?}");
    }
}

#[test]
fn localhost_and_dotted_quads_answer_at_once() {
    // No server, and `/etc/hosts` says otherwise: neither matters.
    let mut r = Resolver::new(1);
    let hosts = Hosts::parse("1.2.3.4 localhost\n5.6.7.8 10.0.2.15\n");
    for name in ["localhost", "LocalHost.", "foo.localhost", "a.b.LOCALHOST"] {
        let acts = r.resolve(1, client(1), name, 0, &hosts, 0);
        assert!(opens(&acts).is_empty());
        assert_eq!(
            answers(&acts),
            vec![(client(1), ok(&[[127, 0, 0, 1]], 86_400))]
        );
    }
    let acts = r.resolve(1, client(2), "10.0.2.15", 0, &hosts, 0);
    assert_eq!(one_answer(&acts), ok(&[[10, 0, 2, 15]], 86_400));
    assert!(opens(&acts).is_empty());
    assert_eq!(r.outstanding(), 0);
    // `localhostx` and `256.1.1.1` are ordinary names: with no server, `UNAVAILABLE`.
    for name in ["localhostx", "256.1.1.1", "notlocalhost"] {
        let acts = r.resolve(1, client(3), name, 0, &no_hosts(), 0);
        assert_eq!(one_answer(&acts), Err(UNAVAILABLE), "{name}");
    }
    // A name that breaks the rules is `INVALID` before anything else.
    let acts = r.resolve(1, client(4), "bad name", 0, &no_hosts(), 0);
    assert_eq!(one_answer(&acts), Err(invalid()));
}

#[test]
fn reply_must_match_query() {
    let name = "example.org";
    let mut r = resolver(&[S1, S2]);
    let acts = r.resolve(7, client(1), name, 0, &no_hosts(), 0);
    let (t, server, id) = one_open(&acts);
    assert_eq!(server, S1);
    let good = reply(id, name, &[a(name, 300, [93, 184, 216, 34])]);

    // Each of these is dropped, counted, and the query waits on.
    let long_name = (0..40).map(|_| "abcdefg").collect::<Vec<_>>().join(".");
    let mut overrun = good.clone();
    overrun[7] = 5; // ANCOUNT 5, one record present
    let mut label64 = reply(id, name, &[]);
    label64[7] = 1;
    label64.extend_from_slice(&[0x40]);
    label64.extend(std::iter::repeat_n(b'a', 64));
    label64.extend_from_slice(&[0, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 1, 2, 3, 4]);
    let mut two_questions = good.clone();
    two_questions[5] = 2;
    let wire_cases: Vec<(&str, Vec<u8>, Rejected)> = vec![
        (
            "wrong id",
            reply(id.wrapping_add(1), name, &[a(name, 300, [6, 6, 6, 6])]),
            Rejected::WrongId,
        ),
        (
            "QR unset",
            message(
                id,
                0x0180,
                name,
                1,
                1,
                &[a(name, 300, [6, 6, 6, 6])],
                &[],
                &[],
            ),
            Rejected::NotReply,
        ),
        (
            "another opcode",
            message(
                id,
                REPLY_FLAGS | 0x2000,
                name,
                1,
                1,
                &[a(name, 1, [6, 6, 6, 6])],
                &[],
                &[],
            ),
            Rejected::NotReply,
        ),
        (
            "another name",
            reply(id, "example.com", &[a("example.com", 300, [6, 6, 6, 6])]),
            Rejected::WrongQuestion,
        ),
        (
            "AAAA question",
            message(
                id,
                REPLY_FLAGS,
                name,
                28,
                1,
                &[a(name, 300, [6, 6, 6, 6])],
                &[],
                &[],
            ),
            Rejected::WrongQuestion,
        ),
        (
            "class CH",
            message(
                id,
                REPLY_FLAGS,
                name,
                1,
                3,
                &[a(name, 300, [6, 6, 6, 6])],
                &[],
                &[],
            ),
            Rejected::WrongQuestion,
        ),
        ("two questions", two_questions, Rejected::WrongQuestion),
        ("counts overrun", overrun, Rejected::Malformed),
        ("label of 64", label64, Rejected::Malformed),
        (
            "owner over 255",
            reply(
                id,
                name,
                &[Rr {
                    owner: wname(&long_name),
                    ..a(name, 1, [6, 6, 6, 6])
                }],
            ),
            Rejected::Malformed,
        ),
        (
            "cut short",
            good[..good.len() - 2].to_vec(),
            Rejected::Malformed,
        ),
        ("header only", good[..12].to_vec(), Rejected::Malformed),
        ("too short", good[..5].to_vec(), Rejected::Malformed),
        (
            "A record of 5 bytes",
            reply(
                id,
                name,
                &[Rr {
                    rdata: vec![1, 2, 3, 4, 5],
                    ..a(name, 1, [0; 4])
                }],
            ),
            Rejected::Malformed,
        ),
    ];
    let mut dropped = 0;
    for (what, bytes, why) in &wire_cases {
        assert_eq!(wire::answer(bytes, id, name), Err(*why), "{what}");
        let acts = r.reply(t, (S1, 53), bytes, S / 2);
        assert_eq!(drops(&acts), vec![Dropped::Reply(*why)], "{what}");
        assert!(
            answers(&acts).is_empty() && closes(&acts).is_empty(),
            "{what}"
        );
        dropped += 1;
    }
    // The right reply from the wrong address or port.
    for from in [(S2, 53), (S1, 5353), ([10, 0, 2, 4], 53)] {
        let acts = r.reply(t, from, &good, S / 2);
        assert_eq!(drops(&acts), vec![Dropped::WrongPeer]);
        assert!(answers(&acts).is_empty());
        dropped += 1;
    }
    assert_eq!(r.dropped(), dropped);
    assert_eq!(r.outstanding(), 1);
    // The question's name matches in any case; the right reply is answered.
    let upper = reply(
        id,
        "EXAMPLE.Org",
        &[a("Example.ORG", 300, [93, 184, 216, 34])],
    );
    let acts = r.reply(t, (S1, 53), &upper, S / 2);
    assert_eq!(one_answer(&acts), ok(&[[93, 184, 216, 34]], 300));
    assert_eq!(closes(&acts), vec![t]);
    assert_eq!(r.outstanding(), 0);
}

#[test]
fn random_replies_never_panic() {
    let name = "www.example.org";
    let valid = |id: u16| {
        let mut m = message(
            id,
            REPLY_FLAGS,
            name,
            1,
            1,
            &[
                // Owner by pointer to the question, a chain through a compressed target.
                Rr {
                    owner: vec![0xC0, 12],
                    ..cname(name, 300, "x")
                },
                a("x.example.org", 60, [10, 0, 0, 1]),
                a("x.example.org", 60, [10, 0, 0, 2]),
            ],
            &[Rr {
                owner: vec![0xC0, 16],
                ..a("y", 1, [1, 1, 1, 1])
            }],
            &[a("z", 5, [2, 2, 2, 2])],
        );
        // The CNAME's target written as the label `x` and a pointer to the question's
        // `example.org` (offset 16): its rdata starts after the question, the owner pointer
        // and the record's fixed part.
        let at = 12 + wname(name).len() + 4 + 2 + 10;
        m.splice(at..at + 3, [1, b'x', 0xC0, 16]);
        m[at - 2..at].copy_from_slice(&4u16.to_be_bytes());
        m
    };
    let mut rng = Rng(9001);
    let mut r = resolver(&[S1]);
    let mut now = 0;
    let mut pending: Option<(TryId, u16)> = None;
    let mut answered = 0;
    for i in 0..10_000 {
        let id = rng.next() as u16;
        let input = match i % 3 {
            0 => {
                let len = rng.below(600);
                rng.bytes(len)
            }
            1 => {
                let mut m = vec![0u8; 12];
                m[..2].copy_from_slice(&id.to_be_bytes());
                m[2..4].copy_from_slice(&REPLY_FLAGS.to_be_bytes());
                for at in [5, 7, 9, 11] {
                    m[at] = rng.below(5) as u8;
                }
                let len = rng.below(500);
                m.extend(rng.bytes(len));
                m
            }
            _ => {
                let mut m = valid(id);
                for _ in 0..1 + rng.below(4) {
                    let at = rng.below(m.len());
                    m[at] = match rng.below(4) {
                        0 => 0,
                        1 => 0xFF,
                        2 => 0xC0 | (rng.next() as u8 & 0x3F),
                        _ => rng.next() as u8,
                    };
                }
                match rng.below(4) {
                    0 => m.truncate(rng.below(m.len() + 1)),
                    1 => {
                        let len = rng.below(16);
                        m.extend(rng.bytes(len));
                    }
                    _ => {}
                }
                m
            }
        };
        let _ = wire::answer(&input, id, name);
        // Through the resolver as well, under its pending query's id.
        let (t, qid) = match pending {
            Some(p) => p,
            None => {
                let acts = r.resolve(1, client(1), name, 30_000, &no_hosts(), now);
                let (t, _, qid) = one_open(&acts);
                pending = Some((t, qid));
                (t, qid)
            }
        };
        let mut input = input;
        if input.len() >= 2 && i % 2 == 0 {
            input[..2].copy_from_slice(&qid.to_be_bytes());
        }
        let acts = r.reply(t, (S1, 53), &input, now);
        if !answers(&acts).is_empty() {
            answered += 1;
            pending = None;
            // A fresh resolver, so the next query is not answered from the cache.
            r = resolver(&[S1]);
        } else if !opens(&acts).is_empty() {
            // A failure answer moved the query on to its next try.
            let (t2, _, q2) = one_open(&acts);
            pending = Some((t2, q2));
        } else if !closes(&acts).is_empty() {
            pending = None;
        }
        now += 1000;
        let _ = r.tick(now);
    }
    // The untouched reply decodes; a few mutated ones may have too.
    assert_eq!(
        wire::answer(&valid(7), 7, name),
        Ok(Answer::Found {
            addrs: vec![[10, 0, 0, 1], [10, 0, 0, 2]],
            ttl_s: 60
        })
    );
    assert!(answered > 0, "some mutated replies still reach an answer");
}

#[test]
fn pointer_loops_and_forward_pointers_drop() {
    let name = "example.org";
    let id = 0x1234;
    // The question's name starts at offset 12.
    let base = reply(id, name, &[]);
    let with_answers = |records: &[(Vec<u8>, u16, Vec<u8>)]| {
        let mut m = base.clone();
        m[7] = records.len() as u8;
        for (owner, rtype, rdata) in records {
            put_rr(
                &mut m,
                &Rr {
                    owner: owner.clone(),
                    rtype: *rtype,
                    class: 1,
                    ttl: 60,
                    rdata: rdata.clone(),
                },
            );
        }
        m
    };
    // A pointer back to the question: fine.
    let m = with_answers(&[(vec![0xC0, 12], 1, vec![1, 2, 3, 4])]);
    assert_eq!(
        wire::answer(&m, id, name),
        Ok(Answer::Found {
            addrs: vec![[1, 2, 3, 4]],
            ttl_s: 60
        })
    );
    // A pointer to itself.
    let own = base.len() as u8;
    let m = with_answers(&[(vec![0xC0, own], 1, vec![1, 2, 3, 4])]);
    assert_eq!(wire::answer(&m, id, name), Err(Rejected::Malformed));
    // A pointer forward (to the record's own rdata, which spells the name).
    let fwd = (base.len() + 2 + 10) as u8;
    let m = with_answers(&[(vec![0xC0, fwd], 16, wname(name))]);
    assert_eq!(wire::answer(&m, id, name), Err(Rejected::Malformed));
    // A pointer past the end.
    let m = with_answers(&[(vec![0xC0, 0xFF], 1, vec![1, 2, 3, 4])]);
    assert_eq!(wire::answer(&m, id, name), Err(Rejected::Malformed));
    // A pointer cut short.
    let mut m = base.clone();
    m[7] = 1;
    m.push(0xC0);
    assert_eq!(wire::answer(&m, id, name), Err(Rejected::Malformed));
    // The reserved label kinds 0x40 and 0x80.
    for kind in [0x40u8, 0x80] {
        let m = with_answers(&[(vec![kind, 12], 1, vec![1, 2, 3, 4])]);
        assert_eq!(
            wire::answer(&m, id, name),
            Err(Rejected::Malformed),
            "{kind:#x}"
        );
    }

    // A chain of backward pointers kept in a TXT record's data: the A record's owner points at
    // its end. 32 jumps are followed, 33 are not.
    let chain = |jumps: usize| {
        // The TXT record's rdata starts after its owner pointer (2) and fixed part (10).
        let start = base.len() + 2 + 10;
        let mut rdata = Vec::new();
        // p0 points at the question's name; each next one at the one before.
        let mut prev = 12u16;
        for k in 0..jumps - 1 {
            let at = (start + 2 * k) as u16;
            rdata.extend_from_slice(&(0xC000 | prev).to_be_bytes());
            prev = at;
        }
        with_answers(&[
            (vec![0xC0, 12], 16, rdata),
            ((0xC000 | prev).to_be_bytes().to_vec(), 1, vec![5, 6, 7, 8]),
        ])
    };
    assert_eq!(
        wire::answer(&chain(32), id, name),
        Ok(Answer::Found {
            addrs: vec![[5, 6, 7, 8]],
            ttl_s: 60
        })
    );
    assert_eq!(wire::answer(&chain(33), id, name), Err(Rejected::Malformed));

    // A name that pointers build past 255 bytes: four 63-byte labels, each followed by a
    // pointer to the one before, the first to the question.
    let start = base.len() + 2 + 10;
    let mut rdata = Vec::new();
    let mut prev = 12u16;
    for &c in b"abcd" {
        let at = (start + rdata.len()) as u16;
        rdata.push(63);
        rdata.extend(std::iter::repeat_n(c, 63));
        rdata.extend_from_slice(&(0xC000 | prev).to_be_bytes());
        prev = at;
    }
    let m = with_answers(&[
        (vec![0xC0, 12], 16, rdata),
        ((0xC000 | prev).to_be_bytes().to_vec(), 1, vec![5, 6, 7, 8]),
    ]);
    assert_eq!(wire::answer(&m, id, name), Err(Rejected::Malformed));
}

#[test]
fn cname_chain_is_followed_and_bounded() {
    let name = "www.example.org";
    let id = 99;
    // Out of order, a target in another case, an unrelated A record.
    let m = reply(
        id,
        name,
        &[
            a("c2.example.net", 200, [1, 2, 3, 4]),
            a("other.example", 1, [6, 6, 6, 6]),
            cname("C1.Example.NET", 100, "c2.example.net"),
            cname(name, 300, "c1.example.net"),
        ],
    );
    assert_eq!(
        wire::answer(&m, id, name),
        Ok(Answer::Found {
            addrs: vec![[1, 2, 3, 4]],
            ttl_s: 100
        })
    );

    let chain = |steps: usize| {
        let mut records = Vec::new();
        let mut owner = name.to_string();
        for k in 0..steps {
            let target = format!("c{k}.example.net");
            records.push(cname(&owner, 600, &target));
            owner = target;
        }
        records.push(a(&owner, 600, [10, 0, 0, steps as u8]));
        reply(id, name, &records)
    };
    assert_eq!(
        wire::answer(&chain(8), id, name),
        Ok(Answer::Found {
            addrs: vec![[10, 0, 0, 8]],
            ttl_s: 600
        })
    );
    assert_eq!(wire::answer(&chain(9), id, name), Ok(Answer::Failed));
    // A loop never ends by itself: it runs into the bound.
    let m = reply(
        id,
        name,
        &[
            cname(name, 60, "loop.example"),
            cname("loop.example", 60, name),
        ],
    );
    assert_eq!(wire::answer(&m, id, name), Ok(Answer::Failed));
    // A chain that ends with no address: the server recursed, so this is no data (RFC 2308
    // §2.2), a negative answer.
    let m = reply(id, name, &[cname(name, 60, "nowhere.example")]);
    assert_eq!(wire::answer(&m, id, name), Ok(Answer::NoSuchName));
    // `NOERROR` with no record for the name at all: no such name.
    let m = reply(id, name, &[]);
    assert_eq!(wire::answer(&m, id, name), Ok(Answer::NoSuchName));
    // Through the resolver, the answer's TTL is the chain's least.
    let mut r = resolver(&[S1]);
    let (t, _, qid) = one_open(&r.resolve(1, client(1), name, 0, &no_hosts(), 0));
    let m = reply(
        qid,
        name,
        &[
            cname(name, 3600, "edge.example"),
            a("edge.example", 120, [1, 1, 2, 2]),
        ],
    );
    assert_eq!(
        one_answer(&r.reply(t, (S1, 53), &m, 0)),
        ok(&[[1, 1, 2, 2]], 120)
    );
}

#[test]
fn silent_server_times_out_in_bounds() {
    // Three servers, each tried twice in order, 2 s a try: `TIMED_OUT` at 12 s.
    let mut r = resolver(&[S1, S2, S3]);
    let t0 = 2 * S;
    let first = r.resolve(1, client(1), "silent.example", 0, &no_hosts(), t0);
    let (all, at) = run_to_answer(&mut r, t0);
    let mut every = first.clone();
    every.extend(all.iter().cloned());
    let servers: Vec<Ipv4> = opens(&every).iter().map(|o| o.1).collect();
    assert_eq!(servers, vec![S1, S2, S3, S1, S2, S3]);
    assert_eq!(closes(&every).len(), 6, "every try's socket is closed");
    assert_eq!(one_answer(&all), Err(timed_out()));
    assert_eq!(at, t0 + 12 * S);
    assert!(asks(&all), "a round with no answer asks netd again");
    assert_eq!(r.outstanding(), 0);
    assert_eq!(r.next_wake(), None);

    // The client's own timeout comes first.
    let mut r = resolver(&[S1, S2, S3]);
    let first = r.resolve(1, client(2), "silent.example", 3000, &no_hosts(), t0);
    let (all, at) = run_to_answer(&mut r, t0);
    assert_eq!(at, t0 + 3 * S);
    assert_eq!(one_answer(&all), Err(timed_out()));
    assert_eq!(opens(&first).len() + opens(&all).len(), 2);
    assert_eq!(closes(&all).len(), 2);

    // One server: two tries, 4 s.
    let mut r = resolver(&[S1]);
    let _ = r.resolve(1, client(3), "silent.example", 0, &no_hosts(), t0);
    let (all, at) = run_to_answer(&mut r, t0);
    assert_eq!(at, t0 + 4 * S);
    assert_eq!(one_answer(&all), Err(timed_out()));

    // A server failure (SERVFAIL, or a truncated reply) moves on at once.
    let name = "fails.example";
    let mut r = resolver(&[S1, S2]);
    let (t, _, id) = one_open(&r.resolve(1, client(4), name, 0, &no_hosts(), t0));
    let acts = r.reply(t, (S1, 53), &reply_rcode(id, name, 2), t0 + S / 10);
    assert_eq!(closes(&acts), vec![t]);
    let (t2, s2, id2) = one_open(&acts);
    assert_eq!(s2, S2);
    let tc = message(id2, REPLY_FLAGS | 0x0200, name, 1, 1, &[], &[], &[]);
    let acts = r.reply(t2, (S2, 53), &tc, t0 + S / 5);
    let (_, s3, _) = one_open(&acts);
    assert_eq!(s3, S1, "the second round");
    assert!(answers(&acts).is_empty());
}

#[test]
fn no_server_is_unavailable() {
    // Never told of any server.
    let mut r = Resolver::new(3);
    let acts = r.resolve(1, client(1), "example.org", 0, &no_hosts(), 0);
    assert_eq!(one_answer(&acts), Err(UNAVAILABLE));
    assert!(opens(&acts).is_empty());
    assert!(asks(&acts), "dnsd asks netd for its servers");
    assert_eq!(r.outstanding(), 0);
    assert_eq!(r.next_wake(), None);
    // Told of an empty list.
    r.servers(vec![], S);
    let acts = r.resolve(1, client(2), "example.org", 0, &no_hosts(), S);
    assert_eq!(one_answer(&acts), Err(UNAVAILABLE));
    assert!(!asks(&acts), "the empty list is fresh");
    // Once servers come, queries go out.
    r.servers(vec![S1], 2 * S);
    let acts = r.resolve(1, client(3), "example.org", 0, &no_hosts(), 2 * S);
    assert_eq!(one_open(&acts).1, S1);
    assert!(answers(&acts).is_empty());
}

#[test]
fn late_reply_is_dropped() {
    let name = "late.example";
    let mut r = resolver(&[S1, S2]);
    let (t1, _, id1) = one_open(&r.resolve(1, client(1), name, 0, &no_hosts(), 0));
    // The first try runs out; the second goes to S2.
    let acts = r.tick(2 * S);
    assert_eq!(closes(&acts), vec![t1]);
    let (t2, s2, id2) = one_open(&acts);
    assert_eq!(s2, S2);
    assert_ne!(t1, t2);
    // The first try's reply, late.
    let late = reply(id1, name, &[a(name, 60, [6, 6, 6, 6])]);
    let acts = r.reply(t1, (S1, 53), &late, 2 * S + 1);
    assert_eq!(drops(&acts), vec![Dropped::Late]);
    assert!(answers(&acts).is_empty());
    // The second try's reply is answered; a repeat of it is late.
    let good = reply(id2, name, &[a(name, 60, [1, 2, 3, 4])]);
    assert_eq!(
        one_answer(&r.reply(t2, (S2, 53), &good, 3 * S)),
        ok(&[[1, 2, 3, 4]], 60)
    );
    let acts = r.reply(t2, (S2, 53), &good, 3 * S + 1);
    assert_eq!(drops(&acts), vec![Dropped::Late]);
    assert!(answers(&acts).is_empty());
    // A reply after the query timed out is late too.
    let mut r = resolver(&[S1]);
    let (t, _, id) = one_open(&r.resolve(1, client(2), name, 1000, &no_hosts(), 0));
    assert_eq!(one_answer(&r.tick(S)), Err(timed_out()));
    let acts = r.reply(
        t,
        (S1, 53),
        &reply(id, name, &[a(name, 60, [1, 2, 3, 4])]),
        S + 1,
    );
    assert_eq!(drops(&acts), vec![Dropped::Late]);
    assert!(answers(&acts).is_empty());
}

#[test]
fn query_limits_hold() {
    // The ledger alone.
    let mut q = Queries::new();
    let mine: Vec<_> = (0..QUERIES_PER_APP).map(|_| q.start(1).unwrap()).collect();
    assert_eq!(q.start(1), Err(BUSY));
    q.end(mine[0]);
    q.end(mine[0]); // twice is harmless
    assert!(q.start(1).is_ok());
    assert_eq!(q.outstanding(), QUERIES_PER_APP);

    // Through the resolver.
    assert_eq!((QUERIES_PER_APP, QUERIES_TOTAL), (8, 32));
    let mut r = resolver(&[S1]);
    let mut conn = 0;
    let mut ask = |r: &mut Resolver, app: u64| {
        conn += 1;
        r.resolve(
            app,
            client(conn),
            &format!("n{conn}.example"),
            0,
            &no_hosts(),
            0,
        )
    };
    let mut first_try = None;
    for _ in 0..QUERIES_PER_APP {
        let acts = ask(&mut r, 1);
        let o = one_open(&acts);
        first_try.get_or_insert(o);
    }
    // The 9th of app 1 is `BUSY`, at once and without a socket.
    let acts = ask(&mut r, 1);
    assert_eq!(one_answer(&acts), Err(BUSY));
    assert!(opens(&acts).is_empty());
    // Another app is still answered.
    for app in [2, 3, 4] {
        for _ in 0..QUERIES_PER_APP {
            one_open(&ask(&mut r, app));
        }
    }
    assert_eq!(r.outstanding(), QUERIES_TOTAL);
    // The 33rd in all is `BUSY`, from an app with none outstanding.
    let acts = ask(&mut r, 5);
    assert_eq!(one_answer(&acts), Err(BUSY));
    // Answers from the cache, `/etc/hosts` and the built-ins need no slot.
    let acts = r.resolve(5, client(900), "localhost", 0, &no_hosts(), 0);
    assert_eq!(one_answer(&acts), ok(&[[127, 0, 0, 1]], 86_400));
    // One query answered frees its slot.
    let (t, _, id) = first_try.unwrap();
    let acts = r.reply(
        t,
        (S1, 53),
        &reply(id, "n1.example", &[a("n1.example", 60, [1, 1, 1, 1])]),
        0,
    );
    assert_eq!(one_answer(&acts), ok(&[[1, 1, 1, 1]], 60));
    one_open(&ask(&mut r, 5));
    assert_eq!(r.outstanding(), QUERIES_TOTAL);
}

#[test]
fn client_gone_frees_its_queries() {
    let mut r = resolver(&[S1]);
    let mut tries = Vec::new();
    for k in 0..QUERIES_PER_APP as u32 {
        let c = ClientRef { conn: 1, txid: k };
        let acts = r.resolve(1, c, &format!("q{k}.example"), 0, &no_hosts(), 0);
        tries.push(one_open(&acts));
    }
    let other = one_open(&r.resolve(2, client(2), "other.example", 0, &no_hosts(), 0));
    assert_eq!(
        one_answer(&r.resolve(1, client(3), "x.example", 0, &no_hosts(), 0)),
        Err(BUSY)
    );
    let acts = r.client_gone(1, S);
    let mut closed = closes(&acts);
    closed.sort();
    let mut want: Vec<_> = tries.iter().map(|t| t.0).collect();
    want.sort();
    assert_eq!(closed, want);
    assert!(answers(&acts).is_empty(), "no one to answer");
    assert_eq!(r.outstanding(), 1);
    // App 1 may ask again.
    one_open(&r.resolve(1, client(4), "y.example", 0, &no_hosts(), S));
    // Replies to the closed tries are late.
    let (t, _, id) = tries[0];
    let acts = r.reply(
        t,
        (S1, 53),
        &reply(id, "q0.example", &[a("q0.example", 60, [1; 4])]),
        S,
    );
    assert_eq!(drops(&acts), vec![Dropped::Late]);
    // The other client's query is untouched.
    let acts = r.reply(
        other.0,
        (S1, 53),
        &reply(other.2, "other.example", &[a("other.example", 60, [2; 4])]),
        S,
    );
    assert_eq!(answers(&acts), vec![(client(2), ok(&[[2; 4]], 60))]);
    // A connection with nothing outstanding: nothing to do.
    assert!(r.client_gone(77, S).is_empty());
}

#[test]
fn each_try_has_a_fresh_id() {
    let name = "fresh.example";
    let mut r = resolver(&[S1, S2]);
    let mut ids = Vec::new();
    let mut try_ids = Vec::new();
    let mut now = 0;
    for k in 0..100u64 {
        let first = r.resolve(1, client(k), name, 0, &no_hosts(), now);
        let (all, at) = run_to_answer(&mut r, now);
        now = at;
        let mut every = first;
        every.extend(all);
        let o = opens(&every);
        assert_eq!(o.len(), 4);
        let mut prev: Option<u16> = None;
        for (t, server, bytes) in o {
            let id = u16::from_be_bytes([bytes[0], bytes[1]]);
            // The query is the wire's, with this try's id.
            assert_eq!(bytes, wire::query(id, name));
            assert!(wire::answer(&reply(id, name, &[]), id, name).is_ok());
            if let Some(p) = prev {
                assert_ne!(p, id, "a try's id differs from the try before");
            }
            prev = Some(id);
            ids.push(id);
            try_ids.push(t);
            assert!(server == S1 || server == S2);
        }
    }
    let mut unique = try_ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), try_ids.len(), "a try id is never reused");
    let mut distinct = ids.clone();
    distinct.sort();
    distinct.dedup();
    assert!(
        distinct.len() >= 390,
        "ids are random: {} distinct of 400",
        distinct.len()
    );
    let sequential = ids
        .windows(2)
        .filter(|w| w[1] == w[0].wrapping_add(1))
        .count();
    assert!(sequential < 5);

    // A reply carrying the previous try's id on the current try is dropped.
    let mut r = resolver(&[S1]);
    let (t1, _, id1) = one_open(&r.resolve(1, client(1), name, 0, &no_hosts(), 0));
    let (t2, _, id2) = one_open(&r.tick(2 * S));
    assert_ne!(t1, t2);
    assert_ne!(id1, id2);
    let acts = r.reply(
        t2,
        (S1, 53),
        &reply(id1, name, &[a(name, 60, [1; 4])]),
        2 * S,
    );
    assert_eq!(drops(&acts), vec![Dropped::Reply(Rejected::WrongId)]);

    // The query's layout: the id, RD set, one question, type A, class IN.
    let q = wire::query(0xABCD, "a.bc");
    assert_eq!(
        q,
        vec![
            0xAB, 0xCD, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0, 1, b'a', 2, b'b', b'c', 0, 0, 1, 0, 1
        ]
    );
}

#[test]
fn servers_capped_at_three() {
    let mut r = resolver(&[S1, S2, S3, S4, S5]);
    let first = r.resolve(1, client(1), "capped.example", 0, &no_hosts(), 0);
    let (all, at) = run_to_answer(&mut r, 0);
    let mut every = first;
    every.extend(all);
    let servers: Vec<Ipv4> = opens(&every).iter().map(|o| o.1).collect();
    assert_eq!(servers, vec![S1, S2, S3, S1, S2, S3]);
    assert_eq!(at, 12 * S);
    // A new list replaces the old.
    r.servers(vec![S5, S4], 20 * S);
    let acts = r.resolve(1, client(2), "capped.example", 0, &no_hosts(), 20 * S);
    assert_eq!(one_open(&acts).1, S5);
}

#[test]
fn hosts_reread_and_bad_lines_skipped() {
    let text = "\
# a comment
\n\
10.0.2.100 echo.test echo\t# the echo host
::1 v6.test
fe80::1%net0 v6b.test
300.1.1.1 bad.test
10.0.2.101
10.0.2.102\tgood.test   Alias.Test.
1.2.3.4 bad!name ok.test
10.0.2.103 echo.test
   10.0.2.104   spaced.test
010.0.2.105 zero.test
";
    let hosts = Hosts::parse(text);
    assert_eq!(
        hosts.lookup("echo.test"),
        Some(vec![[10, 0, 2, 100], [10, 0, 2, 103]])
    );
    assert_eq!(hosts.lookup("echo"), Some(vec![[10, 0, 2, 100]]));
    assert_eq!(hosts.lookup("good.test"), Some(vec![[10, 0, 2, 102]]));
    assert_eq!(hosts.lookup("alias.test"), Some(vec![[10, 0, 2, 102]]));
    assert_eq!(hosts.lookup("spaced.test"), Some(vec![[10, 0, 2, 104]]));
    for missing in [
        "v6.test",
        "v6b.test",
        "bad.test",
        "ok.test",
        "zero.test",
        "nothing.test",
    ] {
        assert_eq!(hosts.lookup(missing), None, "{missing}");
    }

    // The resolver is handed the current file: a change is seen at the next lookup.
    let mut r = resolver(&[S1]);
    let acts = r.resolve(1, client(1), "ECHO.test.", 0, &hosts, 0);
    assert_eq!(
        one_answer(&acts),
        ok(&[[10, 0, 2, 100], [10, 0, 2, 103]], TTL_MIN_S)
    );
    assert!(opens(&acts).is_empty());
    let changed = Hosts::parse("10.0.2.200 echo.test\n");
    let acts = r.resolve(1, client(2), "echo.test", 0, &changed, S);
    assert_eq!(one_answer(&acts), ok(&[[10, 0, 2, 200]], TTL_MIN_S));
    // A missing file (the program hands an empty one) is no error: the name goes to a server.
    let acts = r.resolve(1, client(3), "echo.test", 0, &Hosts::default(), S);
    assert!(answers(&acts).is_empty());
    assert_eq!(one_open(&acts).1, S1);

    // The bounds: at most 1024 names, and only the first 64 KiB.
    let many: String = (0..HOSTS_ENTRIES_MAX + 10)
        .map(|i| format!("10.1.{}.{} h{i}.test\n", i / 256, i % 256))
        .collect();
    let hosts = Hosts::parse(&many);
    assert!(
        hosts
            .lookup(&format!("h{}.test", HOSTS_ENTRIES_MAX - 1))
            .is_some()
    );
    assert_eq!(hosts.lookup(&format!("h{}.test", HOSTS_ENTRIES_MAX)), None);
    let mut big = "#".repeat(HOSTS_MAX_BYTES - 10);
    big.push('\n');
    big.push_str("10.0.0.1 early.test\n10.0.0.2 late.test\n");
    let hosts = Hosts::parse(&big);
    assert_eq!(hosts.lookup("early.test"), None, "cut at 64 KiB mid-line");
    assert_eq!(hosts.lookup("late.test"), None);
    // At most 16 addresses for one name.
    let wide: String = (0..20).map(|i| format!("10.2.0.{i} wide.test\n")).collect();
    assert_eq!(
        Hosts::parse(&wide).lookup("wide.test").map(|v| v.len()),
        Some(16)
    );
}

#[test]
fn cache_respects_ttl_and_negative_answers() {
    let name = "cached.example";
    let mut r = resolver(&[S1]);
    let (t, _, id) = one_open(&r.resolve(1, client(1), name, 0, &no_hosts(), 0));
    let acts = r.reply(
        t,
        (S1, 53),
        &reply(id, name, &[a(name, 60, [1, 2, 3, 4])]),
        0,
    );
    assert_eq!(one_answer(&acts), ok(&[[1, 2, 3, 4]], 60));
    // From the cache, with the time left.
    let acts = r.resolve(1, client(2), "CACHED.example.", 0, &no_hosts(), 30 * S);
    assert_eq!(one_answer(&acts), ok(&[[1, 2, 3, 4]], 30));
    assert!(opens(&acts).is_empty());
    // Expired.
    r.servers(vec![S1], 61 * S);
    let acts = r.resolve(1, client(3), name, 0, &no_hosts(), 61 * S);
    assert!(answers(&acts).is_empty());
    one_open(&acts);

    // A TTL below 5 s is kept 5 s; above a day, a day.
    let mut c = Cache::new(8);
    c.put_found("short", vec![[1; 4]], 1, 0);
    assert!(c.get("short", 4 * S).is_some());
    assert_eq!(c.get("short", 5 * S), None);
    c.put_found("long", vec![[1; 4]], u32::MAX, 0);
    assert_eq!(
        c.get("long", 0),
        Some(Cached::Found {
            addrs: vec![[1; 4]],
            ttl_s: TTL_MAX_S
        })
    );
    assert!(c.get("long", u64::from(TTL_MAX_S) * S - 1).is_some());
    assert_eq!(c.get("long", u64::from(TTL_MAX_S) * S), None);
    // A negative answer is kept 30 s.
    c.put_missing("gone", 0);
    assert_eq!(c.get("gone", 29 * S), Some(Cached::Missing));
    assert_eq!(c.get("gone", 30 * S), None);
    // Full: the entry that expires first goes.
    let mut c = Cache::new(2);
    c.put_found("a", vec![[1; 4]], 100, 0);
    c.put_found("b", vec![[2; 4]], 10, 0);
    c.put_found("c", vec![[3; 4]], 50, 0);
    assert_eq!(c.len(), 2);
    assert_eq!(c.get("b", S), None);
    assert!(c.get("a", S).is_some() && c.get("c", S).is_some());
    // Putting a name again replaces it rather than taking a second place.
    c.put_found("a", vec![[9; 4]], 100, S);
    assert_eq!(c.len(), 2);

    // Through the resolver: a name error, and `NOERROR` with no A record, are `NOT_FOUND` and
    // remembered 30 s; a server failure is not remembered.
    let mut r = resolver(&[S1, S2]);
    for (k, (nx, bytes)) in [
        ("nx.example", reply_rcode(0, "nx.example", 3)),
        ("empty.example", reply(0, "empty.example", &[])),
    ]
    .into_iter()
    .enumerate()
    {
        let (t, _, id) = one_open(&r.resolve(1, client(10 + k as u64), nx, 0, &no_hosts(), 0));
        let mut bytes = bytes;
        bytes[..2].copy_from_slice(&id.to_be_bytes());
        assert_eq!(one_answer(&r.reply(t, (S1, 53), &bytes, 0)), Err(NOT_FOUND));
        let acts = r.resolve(1, client(20), nx, 0, &no_hosts(), 29 * S);
        assert_eq!(one_answer(&acts), Err(NOT_FOUND));
        assert!(opens(&acts).is_empty());
    }
    r.servers(vec![S1, S2], 31 * S);
    let acts = r.resolve(1, client(30), "nx.example", 0, &no_hosts(), 31 * S);
    one_open(&acts);
    let mut r = resolver(&[S1, S2]);
    let (t, _, id) = one_open(&r.resolve(1, client(40), "sf.example", 0, &no_hosts(), 0));
    let _ = r.reply(t, (S1, 53), &reply_rcode(id, "sf.example", 2), 0);
    let _ = r.client_gone(40, 0);
    let acts = r.resolve(1, client(41), "sf.example", 0, &no_hosts(), 0);
    one_open(&acts);
}

#[test]
fn unrelated_records_never_cached() {
    let name = "example.org";
    let mut r = resolver(&[S1]);
    let (t, _, id) = one_open(&r.resolve(1, client(1), name, 0, &no_hosts(), 0));
    let poisoned = message(
        id,
        REPLY_FLAGS,
        name,
        1,
        1,
        &[
            a(name, 300, [93, 184, 216, 34]),
            a("evil.test", 86_400, [6, 6, 6, 6]),
            cname("bank.test", 86_400, name),
        ],
        &[a("evil2.test", 86_400, [6, 6, 6, 7])],
        &[
            a("evil3.test", 86_400, [6, 6, 6, 8]),
            a(name, 86_400, [6, 6, 6, 9]),
        ],
    );
    let acts = r.reply(t, (S1, 53), &poisoned, 0);
    // Only the answer section's record for the asked name; not the additional one for it.
    assert_eq!(one_answer(&acts), ok(&[[93, 184, 216, 34]], 300));
    let acts = r.resolve(1, client(2), name, 0, &no_hosts(), S);
    assert_eq!(one_answer(&acts), ok(&[[93, 184, 216, 34]], 299));
    // Every other name goes to the server.
    for (k, other) in ["evil.test", "evil2.test", "evil3.test", "bank.test"]
        .iter()
        .enumerate()
    {
        let acts = r.resolve(1, client(3 + k as u64), other, 0, &no_hosts(), S);
        assert!(answers(&acts).is_empty(), "{other} was cached");
        one_open(&acts);
    }
    // A CNAME chain's target names are not cached under their own names either.
    let mut r = resolver(&[S1]);
    let (t, _, id) = one_open(&r.resolve(1, client(1), "www.example", 0, &no_hosts(), 0));
    let m = reply(
        id,
        "www.example",
        &[
            cname("www.example", 300, "edge.example"),
            a("edge.example", 300, [1, 1, 1, 1]),
        ],
    );
    assert_eq!(
        one_answer(&r.reply(t, (S1, 53), &m, 0)),
        ok(&[[1, 1, 1, 1]], 300)
    );
    let acts = r.resolve(1, client(2), "edge.example", 0, &no_hosts(), 0);
    assert!(answers(&acts).is_empty());
    one_open(&acts);
}

#[test]
fn netd_gone_fails_pending_queries() {
    let mut r = resolver(&[S1, S2]);
    let mut tries = Vec::new();
    for k in 0..3 {
        tries.push(one_open(&r.resolve(
            1,
            client(k),
            &format!("p{k}.example"),
            0,
            &no_hosts(),
            0,
        )));
    }
    let acts = r.netd_gone(S);
    let mut closed = closes(&acts);
    closed.sort();
    let mut want: Vec<_> = tries.iter().map(|t| t.0).collect();
    want.sort();
    assert_eq!(closed, want);
    let mut got = answers(&acts);
    got.sort_by_key(|a| a.0.conn);
    assert_eq!(
        got,
        (0..3)
            .map(|k| (client(k), Err(UNAVAILABLE)))
            .collect::<Vec<_>>()
    );
    assert_eq!(r.outstanding(), 0);
    assert_eq!(r.next_wake(), None);
    // The servers went with `netd`: `UNAVAILABLE` at once, and a request for the list.
    let acts = r.resolve(1, client(9), "p0.example", 0, &no_hosts(), S);
    assert_eq!(one_answer(&acts), Err(UNAVAILABLE));
    assert!(asks(&acts));
    // A late reply from before is dropped.
    let (t, _, id) = tries[0];
    let acts = r.reply(
        t,
        (S1, 53),
        &reply(id, "p0.example", &[a("p0.example", 60, [1; 4])]),
        S,
    );
    assert_eq!(drops(&acts), vec![Dropped::Late]);
    // `netd` back, its servers reported: queries go out again.
    r.servers(vec![S2], 3 * S);
    one_open(&r.resolve(1, client(10), "p0.example", 0, &no_hosts(), 3 * S));
}

#[test]
fn servers_are_asked_again_when_stale() {
    let mut r = resolver(&[S1]);
    // Fresh at 0: no request.
    let acts = r.resolve(1, client(1), "a.example", 0, &no_hosts(), S);
    assert!(!asks(&acts));
    // Older than 5 s at a miss: one request, not one per miss.
    let acts = r.resolve(1, client(2), "b.example", 0, &no_hosts(), 6 * S);
    assert!(asks(&acts));
    let acts = r.resolve(1, client(3), "c.example", 0, &no_hosts(), 7 * S);
    assert!(!asks(&acts));
    // A hit asks nothing.
    let acts = r.resolve(1, client(4), "localhost", 0, &no_hosts(), 20 * S);
    assert!(!asks(&acts));
}

/// Task 4: the program reads at most [`HOSTS_MAX_BYTES`] and one byte more of `/etc/hosts` and
/// hands the bytes over as they are: a line cut at the limit is dropped, bytes that are not
/// UTF-8 spoil only their own line, and an empty or missing file names nothing.
#[test]
fn hosts_bytes_are_cut_and_read_lossily() {
    let bytes = b"10.0.2.100 echo.test\n10.0.2.101 caf\xff.test\n10.0.2.102 good.test\n";
    let hosts = Hosts::parse_bytes(bytes);
    assert_eq!(hosts.lookup("echo.test"), Some(vec![[10, 0, 2, 100]]));
    assert_eq!(hosts.lookup("good.test"), Some(vec![[10, 0, 2, 102]]));
    assert_eq!(Hosts::parse_bytes(b""), Hosts::default());

    // A file past the limit: the line the limit cuts is dropped, the ones before it kept, and
    // nothing after it is read, even when a lossy read of the bytes before it grows them.
    let mut big = Vec::new();
    big.extend_from_slice(b"10.0.2.103 first.test # \xff\xff\xff\xff\n");
    let filler = b"# ........................................................\n";
    while big.len() + filler.len() < HOSTS_MAX_BYTES - 10 {
        big.extend_from_slice(filler);
    }
    big.extend_from_slice(b"10.0.2.104 cut.test\n10.0.2.105 after.test\n");
    assert!(big.len() > HOSTS_MAX_BYTES);
    let hosts = Hosts::parse_bytes(&big[..HOSTS_MAX_BYTES + 1]);
    assert_eq!(hosts.lookup("first.test"), Some(vec![[10, 0, 2, 103]]));
    assert_eq!(hosts.lookup("cut.test"), None);
    assert_eq!(hosts.lookup("after.test"), None);
    // Exactly at the limit, ending in a newline: the last line is whole, so kept.
    let mut exact = big[..HOSTS_MAX_BYTES - 200].to_vec();
    exact.truncate(exact.iter().rposition(|&b| b == b'\n').unwrap() + 1);
    exact.extend_from_slice(b"10.0.2.106 last.test\n");
    exact.resize(HOSTS_MAX_BYTES, b'\n');
    assert_eq!(
        Hosts::parse_bytes(&exact).lookup("last.test"),
        Some(vec![[10, 0, 2, 106]])
    );
}

/// Task 4: the program's log lines about dropped replies (and its other trouble) are limited
/// as `netd`'s are: at most [`TROUBLE_LOG_MAX`] per [`TROUBLE_WINDOW_NS`], and the first line
/// of the next window counts the ones left out.
#[test]
fn trouble_lines_are_rate_limited() {
    let mut t = Trouble::new(0);
    let mut logged = 0;
    for i in 0..20 {
        let lines = t.line(format!("line {i}"), i * S / 10);
        logged += lines.len();
    }
    assert_eq!(logged, TROUBLE_LOG_MAX as usize);
    let lines = t.line("next".to_string(), TROUBLE_WINDOW_NS);
    assert_eq!(
        lines,
        [
            format!("dnsd: {} more lines not logged", 20 - TROUBLE_LOG_MAX),
            "next".to_string()
        ]
    );
    // A quiet window says nothing of the one before.
    let lines = t.line("again".to_string(), 3 * TROUBLE_WINDOW_NS);
    assert_eq!(lines, ["again".to_string()]);
}

/// Task 4 review: the list asked as `netd` starts is often empty until its DHCP lease comes.
/// The program asks again before a request when the list is unknown, empty for 1 s or older
/// than 5 s ([`Resolver::take_servers_needed`]), at most once per that time, and the request's
/// own `AskServers` never asks a second time.
#[test]
fn empty_servers_are_asked_before_the_answer() {
    let mut r = Resolver::new(7);
    // Never reported: asked, once.
    assert!(r.take_servers_needed(0));
    assert!(!r.take_servers_needed(0));
    // The answer is empty (no lease yet): not asked again within 1 s.
    r.servers(vec![], S / 10);
    assert!(!r.take_servers_needed(S / 2));
    let acts = r.resolve(1, client(1), "a.example", 0, &no_hosts(), S / 2);
    assert_eq!(one_answer(&acts), Err(UNAVAILABLE));
    assert!(!asks(&acts));
    // 1 s on: asked before the request, and the request asks nothing more.
    let at = S / 10 + S;
    assert!(r.take_servers_needed(at));
    assert!(!r.take_servers_needed(at + S / 2));
    // The lease came: the request goes out at once.
    r.servers(vec![S1], at);
    let acts = r.resolve(1, client(2), "b.example", 0, &no_hosts(), at);
    assert_eq!(one_open(&acts).1, S1);
    assert!(!asks(&acts));
    // A list with servers is kept 5 s, then asked again before the next request.
    assert!(!r.take_servers_needed(at + 4 * S));
    assert!(r.take_servers_needed(at + 5 * S));
    let acts = r.resolve(1, client(3), "c.example", 0, &no_hosts(), at + 5 * S);
    assert!(!asks(&acts), "asked once, by the program");
    // An ask the program could not complete is throttled too: empty, asked, no answer.
    let mut r = Resolver::new(8);
    r.servers(vec![], 0);
    assert!(r.take_servers_needed(S));
    let acts = r.resolve(1, client(4), "d.example", 0, &no_hosts(), S + S / 2);
    assert!(!asks(&acts));
    assert!(r.take_servers_needed(2 * S));
}

/// Task 4 review: the count of the lines a window left out is logged when the window ends
/// even if no trouble line comes after it (the program's timer reaches [`Trouble::due`]),
/// once.
#[test]
fn left_out_trouble_is_counted_when_the_window_ends() {
    let mut t = Trouble::new(0);
    assert_eq!(t.due(), None);
    for i in 0..TROUBLE_LOG_MAX as u64 {
        assert_eq!(t.line(format!("line {i}"), i).len(), 1);
    }
    assert_eq!(t.due(), None, "nothing left out yet");
    assert!(t.line("over".to_string(), S).is_empty());
    assert!(t.line("over".to_string(), 2 * S).is_empty());
    assert_eq!(t.due(), Some(TROUBLE_WINDOW_NS));
    assert!(
        t.flush(TROUBLE_WINDOW_NS - 1).is_empty(),
        "the window has not ended"
    );
    assert_eq!(
        t.flush(TROUBLE_WINDOW_NS),
        ["dnsd: 2 more lines not logged".to_string()]
    );
    assert!(t.flush(TROUBLE_WINDOW_NS + S).is_empty(), "counted once");
    assert_eq!(t.due(), None);
    // The next line is logged in the new window, with no count before it.
    assert_eq!(
        t.line("next".to_string(), TROUBLE_WINDOW_NS + S),
        ["next".to_string()]
    );
}

/// Task 10 review: `dnsd` asks for recursion, so a CNAME to a name with no A record (an
/// IPv6-only host, say) in a `NOERROR` reply is a real no-data answer (RFC 2308 §2.2; spec
/// §5.5; plan decision 7): `NOT_FOUND`, kept 30 s, and no other server is asked.
#[test]
fn cname_to_a_name_without_an_address_is_not_found() {
    let name = "chain.example";
    let mut r = resolver(&[S1, S2]);
    let (t, s, id) = one_open(&r.resolve(1, client(1), name, 0, &no_hosts(), 0));
    assert_eq!(s, S1);
    let m = reply(id, name, &[cname(name, 60, "v6only.example")]);
    let acts = r.reply(t, (S1, 53), &m, 0);
    assert_eq!(one_answer(&acts), Err(NOT_FOUND));
    assert!(opens(&acts).is_empty(), "no second server: {acts:?}");
    assert_eq!(closes(&acts), vec![t]);
    // Kept 30 s: nothing goes out for the name before then; at 30 s it is asked again.
    let later = u64::from(NEGATIVE_TTL_S) * S;
    let acts = r.resolve(1, client(2), name, 0, &no_hosts(), later - 1);
    assert_eq!(one_answer(&acts), Err(NOT_FOUND));
    assert!(opens(&acts).is_empty());
    let (_, s, _) = one_open(&r.resolve(1, client(3), name, 0, &no_hosts(), later));
    assert_eq!(s, S1);
}

/// Task 10 fix wave: what is answered without a server (the name rules, `localhost`, dotted
/// quads, `/etc/hosts`, the cache) is told apart before anything asks `netd`
/// ([`Resolver::local`]), so a local answer never waits on `netd`; only a miss goes on to
/// [`Resolver::query`], after the program has asked for a fresh server list.
#[test]
fn local_answers_need_no_server() {
    // No servers, never asked.
    let mut r = Resolver::new(7);
    let hosts = Hosts::parse("10.1.2.3 printer\n");
    let cases = [
        ("localhost", ok(&[[127, 0, 0, 1]], TTL_MAX_S)),
        ("10.0.0.1", ok(&[[10, 0, 0, 1]], TTL_MAX_S)),
        ("Printer.", ok(&[[10, 1, 2, 3]], TTL_MIN_S)),
        ("bad..name", Err(invalid())),
    ];
    for (name, want) in cases {
        let Local::Answered(acts) = r.local(client(1), name, &hosts, 0) else {
            panic!("{name} needs no server");
        };
        assert_eq!(one_answer(&acts), want, "{name}");
        assert!(!asks(&acts), "{name}");
    }
    // The list was not touched: still unknown, so still needed.
    assert!(r.take_servers_needed(0));
    // A miss: the program asks `netd`, then hands the miss on.
    let Local::Miss(miss) = r.local(client(2), "Example.ORG.", &no_hosts(), 0) else {
        panic!("example.org needs a server");
    };
    r.servers(vec![S1], 0);
    let acts = r.query(1, miss, 0, 0);
    assert!(!asks(&acts), "asked once, by the program");
    let (t, _, id) = one_open(&acts);
    let m = reply(id, "example.org", &[a("example.org", 60, [5, 6, 7, 8])]);
    assert_eq!(
        one_answer(&r.reply(t, (S1, 53), &m, 0)),
        ok(&[[5, 6, 7, 8]], 60)
    );
    // Now cached: answered locally.
    let Local::Answered(acts) = r.local(client(3), "example.org", &no_hosts(), S) else {
        panic!("cached");
    };
    assert_eq!(one_answer(&acts), ok(&[[5, 6, 7, 8]], 59));
}

/// Task 10 fix wave: the reopen of `/svc/net` waits 1 s first, then 2, 4, ... up to 32 s
/// while reopens fail; `netd` gone (or a reopen that succeeds) starts again at 1 s.
#[test]
fn reopen_waits_start_at_one_second_and_double() {
    assert_eq!(REOPEN_FIRST_NS, S);
    assert_eq!(REOPEN_MAX_NS, 32 * S);
    let mut b = Backoff::new();
    let waits: Vec<u64> = (0..8).map(|_| b.next_wait()).collect();
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32].map(|s| s * S));
    b.reset();
    assert_eq!(b.next_wait(), S);
    assert_eq!(b.next_wait(), 2 * S);
}
