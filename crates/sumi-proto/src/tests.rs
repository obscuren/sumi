//! Host tests: every message encodes and decodes to itself, every truncation of every encoding
//! is `BAD_MESSAGE`, 10 000 seeded random inputs per decoder never panic, and the path rules.

use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

use sumi_abi::{Error, MAX_GROUPS, MSG_MAX_BYTES, MsiInfo, Stamp};

use crate::block::{self, AttachVmo, Attached, DetachVmo, Flush, GetInfo, Info, Io};
use crate::ctl::{self, HandlesInterrupts, Interrupt};
use crate::device::{Bar, BarKind, Bus, DEVICE_INFO, DeviceInfo, IsaName, Msix};
use crate::devices::{self, DriverEntry, Grant, List, ListReply, Restart};
use crate::dir::{
    self, Bind, BindScope, Derive, Entry, OnOpen, Open, ReadDir, ReadDirReply, Unbind,
};
use crate::echo::Echo;
use crate::file::{
    GetSlice, GetSliceReply, GetSnapshot, GetSnapshotReply, GetVmo, GetVmoReply, Read, ReadReply,
    SET_TIMES_NOW, SetSize, SetTimes, Stat, StatReply, Sync, Write, WriteReply,
};
use crate::header::{self, HEADER_LEN, Header};
use crate::input::{self, Events, InputEvent};
use crate::keeper::{HowMuch, HowMuchReply, Keep};
use crate::rtc::{GetTime, Time};
use crate::startup::{FLAG_SECURE, STARTUP_COUNT_MAX, Startup, child_terminal, split_bootstrap};
use crate::{BAD_MESSAGE, BAD_PATH, NAME_MAX, OK, PATH_MAX, Status, from_error, kind, path};

/// xorshift64*: deterministic, so a failure reproduces.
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

/// Random inputs per decoder.
const FUZZ_INPUTS: usize = 10_000;

/// The checks every message gets, given its encoder and a decoder that says whether the bytes
/// decode to the original message:
/// - it encodes, and decodes to itself;
/// - every truncation of the encoding, and the encoding with a byte more, is `BAD_MESSAGE`;
/// - encoding into any buffer too small fails, never writing past it;
/// - [`FUZZ_INPUTS`] seeded random inputs (random bytes, the right header with a random body,
///   and the encoding with random bytes changed, cut or extended) never panic.
fn check(
    seed: u64,
    encode: impl Fn(&mut [u8]) -> Result<usize, Status>,
    decodes_back: impl Fn(&[u8]) -> Result<bool, Status>,
) {
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let n = encode(&mut buf).expect("the message encodes");
    let encoding = buf[..n].to_vec();
    assert!(n >= HEADER_LEN);
    assert_eq!(decodes_back(&encoding), Ok(true), "decodes to itself");
    for len in 0..n {
        assert_eq!(
            decodes_back(&encoding[..len]),
            Err(BAD_MESSAGE),
            "truncated to {len} of {n} bytes"
        );
    }
    let mut longer = encoding.clone();
    longer.push(0);
    assert_eq!(decodes_back(&longer), Err(BAD_MESSAGE), "a trailing byte");
    for len in 0..n {
        // Guard bytes after the buffer show that nothing is written past it.
        let mut small = vec![0xAAu8; len + 8];
        assert!(
            encode(&mut small[..len]).is_err(),
            "{len} bytes are too few"
        );
        assert!(small[len..].iter().all(|&b| b == 0xAA));
    }
    let header = Header::decode(&encoding).expect("the encoding has a header");
    let mut rng = Rng(seed);
    for i in 0..FUZZ_INPUTS {
        let input = match i % 3 {
            0 => {
                let len = rng.below(300);
                rng.bytes(len)
            }
            1 => {
                let mut input = vec![0u8; HEADER_LEN];
                header.encode(&mut input).expect("room for a header");
                let len = rng.below(300);
                input.extend(rng.bytes(len));
                input
            }
            _ => {
                let mut input = encoding.clone();
                for _ in 0..1 + rng.below(4) {
                    let at = rng.below(input.len());
                    input[at] = match rng.below(3) {
                        0 => 0,
                        1 => 0xFF,
                        _ => rng.next() as u8,
                    };
                }
                match rng.below(4) {
                    0 => input.truncate(rng.below(input.len() + 1)),
                    1 => {
                        let len = rng.below(16);
                        input.extend(rng.bytes(len));
                    }
                    _ => {}
                }
                input
            }
        };
        let _ = decodes_back(&input);
    }
}

/// [`check`] for a message of type `$ty` (whose `encode` takes only the buffer).
macro_rules! check_message {
    ($seed:expr, $ty:ident, $msg:expr) => {{
        let msg = $msg;
        check(
            $seed,
            |b| msg.encode(b),
            |b| $ty::decode(b).map(|d| d == msg),
        );
    }};
}

fn stamp() -> Stamp {
    let mut groups = [0u32; MAX_GROUPS];
    groups[..3].copy_from_slice(&[100, 200, 300]);
    Stamp {
        pid: 42,
        app: 7,
        uid: 1000,
        gid: 1000,
        ngroups: 3,
        groups,
    }
}

/// A path of `len` bytes: 100-byte components and a shorter last one.
fn long_path(len: usize) -> String {
    let mut p = String::new();
    while p.len() < len {
        if !p.is_empty() {
            p.push('/');
        }
        let n = (len - p.len()).min(100);
        p.extend(std::iter::repeat_n('p', n));
    }
    assert_eq!(p.len(), len);
    p
}

#[test]
fn header_round_trip_and_truncations() {
    let h = Header {
        txid: 0xDEAD_BEEF,
        ordinal: 0x303,
        status: -106,
        flags: 0,
    };
    let mut buf = [0u8; HEADER_LEN];
    assert_eq!(h.encode(&mut buf), Ok(HEADER_LEN));
    // Little-endian, in field order.
    assert_eq!(&buf[..4], &0xDEAD_BEEFu32.to_le_bytes());
    assert_eq!(&buf[4..8], &0x303u32.to_le_bytes());
    assert_eq!(&buf[8..12], &(-106i32).to_le_bytes());
    assert_eq!(Header::decode(&buf), Ok(h));
    for len in 0..HEADER_LEN {
        assert_eq!(Header::decode(&buf[..len]), Err(BAD_MESSAGE));
        assert!(h.encode(&mut [0u8; HEADER_LEN][..len]).is_err());
    }
    // The header of a longer message: the body is not the header's business.
    let mut long = buf.to_vec();
    long.extend([1, 2, 3]);
    assert_eq!(Header::decode(&long), Ok(h));
    // A reply keeps the request's txid and ordinal.
    let reply = h.reply(OK);
    assert_eq!(
        (reply.txid, reply.ordinal, reply.status),
        (h.txid, h.ordinal, OK)
    );
    // `set_txid` rewrites the first four bytes.
    header::set_txid(&mut buf, 7).expect("room");
    assert_eq!(Header::decode(&buf).map(|h| h.txid), Ok(7));
    assert_eq!(header::set_txid(&mut [0u8; 3], 7), Err(BAD_MESSAGE));
    let mut rng = Rng(0x5EED_0001);
    for _ in 0..FUZZ_INPUTS {
        let len = rng.below(40);
        let _ = Header::decode(&rng.bytes(len));
    }
}

#[test]
fn status_codes() {
    assert_eq!(OK, 0);
    assert_eq!(
        [
            crate::NOT_FOUND,
            crate::NOT_DIR,
            crate::UNSUPPORTED,
            crate::UNAVAILABLE,
            crate::BAD_PATH,
            crate::IO,
            crate::BAD_MESSAGE,
            crate::BUSY,
            crate::NO_SPACE,
            crate::EXISTS,
            crate::NOT_EMPTY,
            crate::CANCELLED
        ],
        [
            -100, -101, -102, -103, -104, -105, -106, -107, -108, -109, -110, -111
        ]
    );
    assert_eq!(from_error(Error::BadSyscall), -1);
    assert_eq!(from_error(Error::NoMemory), -6);
    assert_eq!(from_error(Error::Busy), -12);
    assert_eq!(
        [kind::DIR, kind::FILE, kind::SERVICE, kind::REMOTE],
        [1, 2, 3, 4]
    );
    assert_eq!((PATH_MAX, NAME_MAX), (1024, 255));
    assert_eq!(
        [
            dir::NODE,
            dir::WRITE,
            dir::CREATE,
            dir::EXCLUSIVE,
            dir::TRUNCATE,
            dir::DIRECTORY
        ],
        [1, 2, 4, 8, 16, 32]
    );
    assert_eq!(dir::OPEN_FLAGS, 63);
    assert_eq!(crate::MODE_BITS, 0o7777);
}

/// Phase 7.6 Task 7: a server refuses (`ACCESS_DENIED`) an open that asks for a write flag it
/// does not honour, each flag alone and together; what it honours passes; `NODE` and
/// `DIRECTORY` are never refused; a bit outside `OPEN_FLAGS` stays `BAD_MESSAGE` at decode.
#[test]
fn open_flags_refused_unless_honoured() {
    use crate::{Status, from_error};
    let denied: Status = from_error(sumi_abi::Error::AccessDenied);
    let default = dir::NODE | dir::DIRECTORY;
    for flag in [dir::WRITE, dir::CREATE, dir::EXCLUSIVE, dir::TRUNCATE] {
        assert_eq!(dir::open_refused(flag, default), Some(denied), "{flag}");
        assert_eq!(dir::open_refused(flag | dir::NODE, default), Some(denied));
        assert_eq!(dir::open_refused(flag, flag), None, "honoured: {flag}");
        assert_eq!(dir::open_refused(flag, dir::OPEN_FLAGS), None);
        // Honouring another flag is not enough.
        let other = dir::WRITE_FLAGS & !flag;
        assert_eq!(dir::open_refused(flag, other), Some(denied), "{flag}");
    }
    assert_eq!(
        dir::open_refused(
            dir::WRITE | dir::CREATE | dir::EXCLUSIVE | dir::TRUNCATE,
            default
        ),
        Some(denied)
    );
    // One flag honoured, another not.
    assert_eq!(
        dir::open_refused(dir::WRITE | dir::TRUNCATE, dir::WRITE),
        Some(denied)
    );
    assert_eq!(
        dir::open_refused(dir::WRITE | dir::TRUNCATE, dir::WRITE | dir::TRUNCATE),
        None
    );
    // Nothing asked, or only what changes what is opened: never refused.
    assert_eq!(dir::open_refused(0, 0), None);
    assert_eq!(dir::open_refused(dir::NODE | dir::DIRECTORY, 0), None);
    // An unknown bit is the decoder's: `BAD_MESSAGE`, whatever the server honours.
    let mut buf = [0u8; 64];
    let n = dir::Open {
        flags: dir::NODE,
        mode: 0,
        path: "abc",
        on_behalf_of: None,
    }
    .encode(&mut buf)
    .expect("encodes");
    let mut unknown = buf[..n].to_vec();
    unknown[HEADER_LEN] |= 0x80;
    assert_eq!(dir::Open::decode(&unknown), Err(BAD_MESSAGE));
}

#[test]
fn ordinals() {
    assert_eq!(
        [
            dir::OPEN,
            dir::READ_DIR,
            dir::DERIVE,
            dir::BIND,
            dir::UNBIND,
            dir::BIND_SCOPE,
            dir::MKDIR,
            dir::UNLINK,
            dir::RENAME,
            dir::SET_MODE,
            dir::ON_OPEN
        ],
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0x100]
    );
    assert_eq!(
        [
            crate::file::STAT,
            crate::file::READ,
            crate::file::GET_VMO,
            crate::file::WRITE,
            crate::file::SET_SIZE,
            crate::file::SYNC,
            crate::file::GET_SLICE
        ],
        [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16]
    );
    assert_eq!(crate::file::WRITE_MAX, 32 << 10);
    assert_eq!(input::EVENTS, 0x200);
    assert_eq!(
        [
            block::GET_INFO,
            block::ATTACH_VMO,
            block::DETACH_VMO,
            block::READ,
            block::WRITE,
            block::FLUSH,
            block::CHECK_IDLE
        ],
        [0x300, 0x301, 0x302, 0x303, 0x304, 0x305, 0x306]
    );
    assert_eq!(DEVICE_INFO, 0x400);
    assert_eq!(
        [devices::LIST, devices::RESTART, devices::GRANT],
        [0x500, 0x501, 0x502]
    );
    assert_eq!(devices::ACTION_RESTART, 1);
    assert_eq!(crate::echo::ECHO, 0x600);
    assert_eq!(crate::rtc::GET_TIME, 0xE00);
    assert_eq!(
        [crate::keeper::KEEP, crate::keeper::HOW_MUCH],
        [0x700, 0x701]
    );
    assert_eq!([ctl::HANDLES_INTERRUPTS, ctl::INTERRUPT], [0xA00, 0xA01]);
    assert_eq!(input::MAX_EVENTS, 64);
    assert_eq!([input::KEY, input::REL, input::BUTTON], [1, 2, 3]);
    assert_eq!(block::MAX_SECTORS_PER_IO, 128);
    assert_eq!(
        [devices::RUNNING, devices::RESTARTING, devices::GAVE_UP],
        [1, 2, 3]
    );
    assert_eq!((dir::MAX_KEEP, dir::MAX_ADD), (64, 14));
}

#[test]
fn every_message_has_its_ordinal() {
    // Encodes one message and reads its header back.
    let one = |enc: &dyn Fn(&mut [u8]) -> Result<usize, Status>| {
        let mut b = vec![0u8; MSG_MAX_BYTES];
        enc(&mut b).expect("encodes");
        let h = Header::decode(&b).expect("a header");
        assert_eq!(
            (h.txid, h.flags),
            (0, 0),
            "requests and events go out with txid 0"
        );
        h.ordinal
    };
    assert_eq!(
        one(&|b| Open {
            flags: 0,
            mode: 0,
            path: "",
            on_behalf_of: None
        }
        .encode(b)),
        dir::OPEN
    );
    assert_eq!(
        one(&|b| OnOpen {
            status: OK,
            kind: kind::DIR
        }
        .encode(b)),
        dir::ON_OPEN
    );
    assert_eq!(one(&|b| ReadDir { cursor: 1 }.encode(b)), dir::READ_DIR);
    assert_eq!(
        one(&|b| ReadDirReply {
            next_cursor: 0,
            entries: vec![]
        }
        .encode(b)),
        dir::READ_DIR
    );
    assert_eq!(
        one(&|b| Derive {
            keep: vec!["/"],
            add: vec![]
        }
        .encode(b)),
        dir::DERIVE
    );
    assert_eq!(one(&|b| Bind { path: "/svc/x" }.encode(b)), dir::BIND);
    assert_eq!(one(&|b| Unbind { path: "/svc/x" }.encode(b)), dir::UNBIND);
    assert_eq!(
        one(&|b| BindScope { scope: "/svc" }.encode(b)),
        dir::BIND_SCOPE
    );
    assert_eq!(one(&|b| Stat.encode(b)), crate::file::STAT);
    assert_eq!(
        one(&|b| StatReply {
            size: 1,
            kind: kind::FILE,
            ..StatReply::default()
        }
        .encode(b)),
        crate::file::STAT
    );
    assert_eq!(
        one(&|b| Read { offset: 0, len: 1 }.encode(b)),
        crate::file::READ
    );
    assert_eq!(
        one(&|b| ReadReply { bytes: b"x" }.encode(b)),
        crate::file::READ
    );
    assert_eq!(one(&|b| GetVmo.encode(b)), crate::file::GET_VMO);
    assert_eq!(
        one(&|b| GetVmoReply { size: 1 }.encode(b)),
        crate::file::GET_VMO
    );
    assert_eq!(
        one(&|b| Events {
            events: vec![InputEvent::default()]
        }
        .encode(b)),
        input::EVENTS
    );
    assert_eq!(one(&|b| GetInfo.encode(b)), block::GET_INFO);
    assert_eq!(
        one(&|b| Info {
            sectors: 1,
            sector_size: 512,
            read_only: false,
            generation: 0,
        }
        .encode(b)),
        block::GET_INFO
    );
    assert_eq!(one(&|b| AttachVmo.encode(b)), block::ATTACH_VMO);
    assert_eq!(one(&|b| Attached { id: 1 }.encode(b)), block::ATTACH_VMO);
    assert_eq!(one(&|b| DetachVmo { id: 1 }.encode(b)), block::DETACH_VMO);
    let io = Io {
        id: 1,
        offset: 0,
        sector: 0,
        count: 1,
    };
    assert_eq!(one(&|b| io.encode(block::READ, b)), block::READ);
    assert_eq!(one(&|b| io.encode(block::WRITE, b)), block::WRITE);
    assert_eq!(one(&|b| Flush.encode(b)), block::FLUSH);
    assert_eq!(one(&|b| block::CheckIdle.encode(b)), block::CHECK_IDLE);
    assert_eq!(one(&|b| device_info_pci().encode(b)), DEVICE_INFO);
    assert_eq!(one(&|b| List.encode(b)), devices::LIST);
    assert_eq!(
        one(&|b| ListReply { entries: vec![] }.encode(b)),
        devices::LIST
    );
    assert_eq!(
        one(&|b| Restart { name: "i8042" }.encode(b)),
        devices::RESTART
    );
    assert_eq!(
        one(&|b| Grant {
            name: "i8042",
            action: devices::ACTION_RESTART,
            app: 7,
        }
        .encode(b)),
        devices::GRANT
    );
    assert_eq!(one(&|b| Echo { bytes: b"hi" }.encode(b)), crate::echo::ECHO);
    assert_eq!(
        one(&|b| Keep { bytes: b"hi" }.encode(b)),
        crate::keeper::KEEP
    );
    assert_eq!(one(&|b| HowMuch.encode(b)), crate::keeper::HOW_MUCH);
    assert_eq!(one(&|b| GetTime.encode(b)), crate::rtc::GET_TIME);
    assert_eq!(
        one(&|b| Time {
            unix_seconds: 1,
            nanos: 2
        }
        .encode(b)),
        crate::rtc::GET_TIME
    );
    assert_eq!(
        one(&|b| HowMuchReply { pages: 3 }.encode(b)),
        crate::keeper::HOW_MUCH
    );
}

#[test]
fn a_message_of_another_ordinal_is_bad() {
    let mut buf = [0u8; 64];
    let n = Stat.encode(&mut buf).expect("encodes");
    assert_eq!(GetVmo::decode(&buf[..n]), Err(BAD_MESSAGE));
    assert_eq!(Stat::decode(&buf[..n]), Ok(Stat));
    // Header flags are reserved: nonzero is a bad message.
    let mut flagged = buf;
    flagged[12] = 1;
    assert_eq!(Stat::decode(&flagged[..n]), Err(BAD_MESSAGE));
    // The status and txid are the sender's business.
    let mut replied = buf;
    header::set_txid(&mut replied, 99).expect("room");
    replied[8..12].copy_from_slice(&(-5i32).to_le_bytes());
    assert_eq!(Stat::decode(&replied[..n]), Ok(Stat));
}

#[test]
fn dir_open() {
    check_message!(
        1,
        Open,
        Open {
            flags: 0,
            mode: 0,
            path: "",
            on_behalf_of: None
        }
    );
    check_message!(
        2,
        Open,
        Open {
            flags: dir::NODE,
            mode: 0,
            path: "svc/echo",
            on_behalf_of: Some(stamp())
        }
    );
    let long = long_path(PATH_MAX);
    check_message!(
        3,
        Open,
        Open {
            flags: 0,
            mode: 0,
            path: long.as_str(),
            on_behalf_of: None
        }
    );
    let mut all_groups = stamp();
    all_groups.ngroups = MAX_GROUPS as u32;
    all_groups.groups = [7; MAX_GROUPS];
    check_message!(
        4,
        Open,
        Open {
            flags: 0,
            mode: 0,
            path: "/a",
            on_behalf_of: Some(all_groups)
        }
    );
    let mut buf = vec![0u8; 4096];
    // Unknown flag bits, a path over PATH_MAX and more groups than a stamp holds are bad.
    assert_eq!(
        Open {
            flags: 64,
            mode: 0,
            path: "a",
            on_behalf_of: None
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let too_long = long_path(PATH_MAX + 1);
    assert_eq!(
        Open {
            flags: 0,
            mode: 0,
            path: too_long.as_str(),
            on_behalf_of: None
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let mut bad = stamp();
    bad.ngroups = MAX_GROUPS as u32 + 1;
    assert_eq!(
        Open {
            flags: 0,
            mode: 0,
            path: "a",
            on_behalf_of: Some(bad)
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let n = Open {
        flags: dir::NODE,
        mode: 0,
        path: "abc",
        on_behalf_of: None,
    }
    .encode(&mut buf)
    .expect("encodes");
    // Find the flags word (the first body word) and set an unknown bit.
    let mut unknown = buf[..n].to_vec();
    unknown[HEADER_LEN] |= 0x80;
    assert_eq!(Open::decode(&unknown), Err(BAD_MESSAGE));
    // Invalid UTF-8 in the path.
    let mut invalid = buf[..n].to_vec();
    let at = n - 1;
    invalid[at] = 0xFF;
    assert_eq!(Open::decode(&invalid), Err(BAD_MESSAGE));
    assert_eq!(Open::HANDLES, 1);
}

/// `on_behalf_of` carries the client's app (hardening §4.6) beside its pid, at full width, and
/// a stamp cut anywhere, the app included, is `BAD_MESSAGE` (`check_message!` truncates every
/// message above too).
#[test]
fn dir_open_carries_the_app() {
    let mut client = stamp();
    client.app = 0xfedc_ba98_7654_3210;
    let open = Open {
        flags: 0,
        mode: 0,
        path: "svc/echo",
        on_behalf_of: Some(client),
    };
    let mut buf = vec![0u8; open.encoded_len()];
    let n = open.encode(&mut buf).expect("encodes");
    let back = Open::decode(&buf[..n]).expect("decodes");
    assert_eq!(
        back.on_behalf_of.map(|s| (s.pid, s.app)),
        Some((42, client.app))
    );
    for cut in 0..n {
        assert_eq!(Open::decode(&buf[..cut]), Err(BAD_MESSAGE), "cut at {cut}");
    }
}

/// `Open::encoded_len` is exactly what `encode` writes, for every path length a sender may use
/// (a node name up to `NAME_MAX`, a path up to `PATH_MAX`), with and without a stamp; a buffer
/// of that size always holds the message, and one byte fewer never does (Task 11 minor 6: the
/// node-pair publish sized its buffer by hand).
#[test]
fn dir_open_encoded_len() {
    let mut all_groups = stamp();
    all_groups.ngroups = MAX_GROUPS as u32;
    for len in [0, 1, 3, 5, NAME_MAX, PATH_MAX] {
        let p = long_path(len);
        for on_behalf_of in [None, Some(stamp()), Some(all_groups)] {
            for flags in [0, dir::NODE] {
                let open = Open {
                    flags,
                    mode: 0o644,
                    path: p.as_str(),
                    on_behalf_of,
                };
                let len = open.encoded_len();
                let mut buf = vec![0u8; len];
                assert_eq!(open.encode(&mut buf), Ok(len), "path of {} bytes", p.len());
                assert!(open.encode(&mut buf[..len - 1]).is_err());
            }
        }
    }
}

#[test]
fn dir_on_open() {
    check_message!(
        5,
        OnOpen,
        OnOpen {
            status: OK,
            kind: kind::SERVICE
        }
    );
    check_message!(
        6,
        OnOpen,
        OnOpen {
            status: crate::NOT_FOUND,
            kind: 0
        }
    );
    let mut buf = [0u8; 64];
    let n = OnOpen {
        status: crate::BUSY,
        kind: 0,
    }
    .encode(&mut buf)
    .expect("encodes");
    // The status travels in the header.
    assert_eq!(Header::decode(&buf[..n]).map(|h| h.status), Ok(crate::BUSY));
    assert_eq!(
        OnOpen {
            status: OK,
            kind: 9
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
}

#[test]
fn open_carries_its_mode() {
    let mut buf = [0u8; 64];
    let open = Open {
        flags: dir::CREATE,
        mode: 0o600,
        path: "a",
        on_behalf_of: None,
    };
    let n = open.encode(&mut buf).expect("encodes");
    assert_eq!(n, open.encoded_len());
    assert_eq!(Open::decode(&buf[..n]).expect("decodes").mode, 0o600);
    // A mode above `MODE_BITS` is `BAD_MESSAGE`, on encode and on decode.
    let too_big = Open {
        mode: 0o10000,
        ..open
    };
    assert_eq!(too_big.encode(&mut buf), Err(BAD_MESSAGE));
    // The mode is a `u16` after the flags: set bit 12 on the wire.
    let mut wire = buf[..n].to_vec();
    wire[HEADER_LEN + 4 + 1] |= 0x10;
    assert_eq!(Open::decode(&wire), Err(BAD_MESSAGE));
}

#[test]
fn read_dir_cursor_is_u64() {
    check_message!(70, ReadDir, ReadDir { cursor: 1 << 40 });
    check_message!(
        71,
        ReadDirReply,
        ReadDirReply {
            next_cursor: u64::MAX,
            entries: vec![]
        }
    );
}

#[test]
fn cross_device_is_its_own_status() {
    assert_eq!(crate::CROSS_DEVICE, -112);
    assert_eq!(crate::HAS_HISTORY, -113);
    assert_eq!(crate::DAMAGED, -114);
    assert_eq!(crate::INCOMPATIBLE, -115);
    assert_eq!(crate::CHANGED, -116);
    let others = [
        crate::OK,
        crate::NOT_FOUND,
        crate::NOT_DIR,
        crate::UNSUPPORTED,
        crate::UNAVAILABLE,
        crate::BAD_PATH,
        crate::IO,
        crate::BAD_MESSAGE,
        crate::BUSY,
        crate::NO_SPACE,
        crate::EXISTS,
        crate::NOT_EMPTY,
        crate::CANCELLED,
    ];
    let own = [
        crate::CROSS_DEVICE,
        crate::HAS_HISTORY,
        crate::DAMAGED,
        crate::INCOMPATIBLE,
        crate::CHANGED,
    ];
    assert!(others.iter().all(|s| !own.contains(s)));
    assert!(own.iter().enumerate().all(|(i, s)| !own[..i].contains(s)));
    assert_eq!(dir::CREATE_MODE_BITS, 0o777);
}

#[test]
fn dir_read_dir() {
    check_message!(7, ReadDir, ReadDir { cursor: 0 });
    check_message!(8, ReadDir, ReadDir { cursor: u64::MAX });
    check_message!(
        9,
        ReadDirReply,
        ReadDirReply {
            next_cursor: 0,
            entries: vec![]
        }
    );
    check_message!(
        10,
        ReadDirReply,
        ReadDirReply {
            next_cursor: 3,
            entries: vec![
                Entry {
                    kind: kind::DIR,
                    name: "bin"
                },
                Entry {
                    kind: kind::FILE,
                    name: "services.conf"
                },
                Entry {
                    kind: kind::REMOTE,
                    name: "x"
                },
            ],
        }
    );
    let max_name: String = std::iter::repeat_n('n', NAME_MAX).collect();
    check_message!(
        11,
        ReadDirReply,
        ReadDirReply {
            next_cursor: 1,
            entries: vec![Entry {
                kind: kind::SERVICE,
                name: &max_name
            }]
        }
    );
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    for bad in ["", ".", "..", "a/b", "a\0", &"n".repeat(NAME_MAX + 1)] {
        let reply = ReadDirReply {
            next_cursor: 0,
            entries: vec![Entry {
                kind: kind::FILE,
                name: bad,
            }],
        };
        assert_eq!(reply.encode(&mut buf), Err(BAD_MESSAGE), "name {bad:?}");
    }
    let reply = ReadDirReply {
        next_cursor: 0,
        entries: vec![Entry { kind: 0, name: "a" }],
    };
    assert_eq!(reply.encode(&mut buf), Err(BAD_MESSAGE));
    // At most READ_DIR_MAX bytes of entries.
    let names: Vec<String> = (0..dir::READ_DIR_MAX)
        .map(|i| std::format!("{i:04}"))
        .collect();
    let fit = dir::READ_DIR_MAX / (4 + dir::ENTRY_OVERHEAD);
    let entries = |n: usize| -> Vec<Entry<'_>> {
        names[..n]
            .iter()
            .map(|name| Entry {
                kind: kind::FILE,
                name,
            })
            .collect()
    };
    assert!(
        ReadDirReply {
            next_cursor: 0,
            entries: entries(fit)
        }
        .encode(&mut buf)
        .is_ok()
    );
    assert_eq!(
        ReadDirReply {
            next_cursor: 0,
            entries: entries(fit + 1)
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
}

#[test]
fn dir_derive() {
    check_message!(
        12,
        Derive,
        Derive {
            keep: vec![],
            add: vec![]
        }
    );
    check_message!(
        13,
        Derive,
        Derive {
            keep: vec!["/"],
            add: vec!["/svc/echo"]
        }
    );
    let keeps: Vec<String> = (0..dir::MAX_KEEP).map(|i| std::format!("/k{i}")).collect();
    let adds: Vec<String> = (0..dir::MAX_ADD).map(|i| std::format!("/a{i}")).collect();
    let keep: Vec<&str> = keeps.iter().map(String::as_str).collect();
    let add: Vec<&str> = adds.iter().map(String::as_str).collect();
    let full = Derive {
        keep: keep.clone(),
        add: add.clone(),
    };
    check_message!(14, Derive, full.clone());
    assert_eq!(full.handles(), 2 + dir::MAX_ADD);
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let mut more_keep = keep.clone();
    more_keep.push("/k");
    assert_eq!(
        Derive {
            keep: more_keep,
            add: vec![]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let mut more_add = add.clone();
    more_add.push("/a");
    assert_eq!(
        Derive {
            keep: vec![],
            add: more_add
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    // A decoder meets a count over the limit without looking further.
    let n = Derive {
        keep: vec![],
        add: vec![],
    }
    .encode(&mut buf)
    .expect("encodes");
    let mut over = buf[..n].to_vec();
    over[HEADER_LEN] = 65;
    assert_eq!(Derive::decode(&over), Err(BAD_MESSAGE));
}

#[test]
fn dir_bind_unbind_scope() {
    check_message!(15, Bind, Bind { path: "/svc/echo" });
    check_message!(16, Unbind, Unbind { path: "/dev/kbd0" });
    check_message!(17, BindScope, BindScope { scope: "/svc" });
    check_message!(18, Bind, Bind { path: "" });
    assert_eq!(
        (Bind::HANDLES, Unbind::HANDLES, BindScope::HANDLES),
        (1, 0, 1)
    );
}

#[test]
fn file_messages() {
    check_message!(20, Stat, Stat);
    check_message!(
        21,
        StatReply,
        StatReply {
            size: u64::MAX,
            kind: kind::FILE,
            uid: u32::MAX,
            gid: 1000,
            mode: 0o7777,
            mtime_ns: u64::MAX,
            file_id: 3,
            service_id: 9,
        }
    );
    check_message!(
        22,
        Read,
        Read {
            offset: 1 << 40,
            len: 32 << 10
        }
    );
    check_message!(23, ReadReply, ReadReply { bytes: b"" });
    let full = vec![0x5Au8; crate::file::READ_MAX];
    check_message!(24, ReadReply, ReadReply { bytes: &full });
    check_message!(25, GetVmo, GetVmo);
    check_message!(26, GetVmoReply, GetVmoReply { size: 8192 });
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let over = vec![0u8; crate::file::READ_MAX + 1];
    assert_eq!(
        ReadReply { bytes: &over }.encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!((GetVmo::HANDLES, GetVmoReply::HANDLES), (1, 1));
}

/// Phase 7.7 Task 3 (Review Focus 3): a stat reply ends with the file's id and its service's,
/// each a `u64`, after the time. The reply is exactly 46 bytes of body: the 30 it had before
/// are no longer a reply (every program of an image is built together).
#[test]
fn stat_reply_round_trips_ids() {
    let stat = StatReply {
        size: 20,
        kind: kind::FILE,
        uid: 1000,
        gid: 10,
        mode: 0o644,
        mtime_ns: 7,
        file_id: 0x0102_0304_0506_0708,
        service_id: 0x1112_1314_1516_1718,
    };
    check_message!(430, StatReply, stat);
    check_message!(
        431,
        StatReply,
        StatReply {
            kind: kind::DIR,
            file_id: u64::MAX,
            service_id: u64::MAX,
            ..StatReply::default()
        }
    );
    assert_eq!(StatReply::LEN, HEADER_LEN + 46);
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let n = stat.encode(&mut buf).expect("encodes");
    assert_eq!(n, StatReply::LEN);
    // The file id, then the service id, little-endian, last.
    assert_eq!(
        buf[n - 16..n - 8],
        [0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]
    );
    assert_eq!(
        buf[n - 8..n],
        [0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11]
    );
    // A reply of the old length, without the ids, is refused.
    assert_eq!(StatReply::decode(&buf[..HEADER_LEN + 30]), Err(BAD_MESSAGE));
    // Two replies that differ in one id only are different replies.
    let other = StatReply {
        file_id: stat.file_id + 1,
        ..stat
    };
    assert_ne!(StatReply::decode(&buf[..n]), Ok(other));
    assert_eq!(StatReply::decode(&buf[..n]), Ok(stat));
}

/// Phase 7.7 Task 3: `GetSlice` asks for the object behind a file, without a quota (nothing
/// is copied); its reply is the file's size and, unless the file is empty, one handle.
#[test]
fn get_slice_reply_round_trips() {
    check_message!(432, GetSlice, GetSlice);
    check_message!(433, GetSliceReply, GetSliceReply { size: u64::MAX });
    check_message!(434, GetSliceReply, GetSliceReply { size: 0 });
    check_message!(435, GetSliceReply, GetSliceReply { size: 20 });
    assert_eq!(crate::file::GET_SLICE, 0x16);
    assert_eq!((GetSlice::HANDLES, GetSliceReply::HANDLES), (0, 1));
    let mut buf = [0u8; 64];
    let n = GetSlice.encode(&mut buf).expect("encodes");
    assert_eq!(
        Header::decode(&buf[..n]).expect("a header").ordinal,
        crate::file::GET_SLICE
    );
    // Not a `GetVmo`, and a `GetVmo`'s reply is not its reply.
    assert_eq!(GetVmo::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = GetVmoReply { size: 20 }.encode(&mut buf).expect("encodes");
    assert_eq!(GetSliceReply::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = GetSliceReply { size: 20 }
        .encode(&mut buf)
        .expect("encodes");
    assert_eq!(
        Header::decode(&buf[..n]).expect("a header").ordinal,
        crate::file::GET_SLICE
    );
    assert_eq!(n, HEADER_LEN + 8);
}

/// Phase 7.8 Task 5: `GetSnapshot` asks for a frozen copy of a file, with a quota as
/// `GetVmo` (the asker pays); its reply is the file's size and, unless the file is empty, one
/// handle. It is neither of the other two requests, and no reply is another's.
#[test]
fn get_snapshot_round_trips() {
    check_message!(436, GetSnapshot, GetSnapshot);
    check_message!(437, GetSnapshotReply, GetSnapshotReply { size: 0 });
    check_message!(438, GetSnapshotReply, GetSnapshotReply { size: 20 });
    check_message!(439, GetSnapshotReply, GetSnapshotReply { size: u64::MAX });
    assert_eq!(crate::file::GET_SNAPSHOT, 0x17);
    assert_eq!((GetSnapshot::HANDLES, GetSnapshotReply::HANDLES), (1, 1));
    let mut buf = [0u8; 64];
    let n = GetSnapshot.encode(&mut buf).expect("encodes");
    assert_eq!(
        Header::decode(&buf[..n]).expect("a header").ordinal,
        crate::file::GET_SNAPSHOT
    );
    assert_eq!(GetVmo::decode(&buf[..n]), Err(BAD_MESSAGE));
    assert_eq!(GetSlice::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = GetVmo.encode(&mut buf).expect("encodes");
    assert_eq!(GetSnapshot::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = GetSlice.encode(&mut buf).expect("encodes");
    assert_eq!(GetSnapshot::decode(&buf[..n]), Err(BAD_MESSAGE));
    // The replies, each way.
    let n = GetSnapshotReply { size: 20 }
        .encode(&mut buf)
        .expect("encodes");
    assert_eq!(n, HEADER_LEN + 8);
    assert_eq!(GetVmoReply::decode(&buf[..n]), Err(BAD_MESSAGE));
    assert_eq!(GetSliceReply::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = GetVmoReply { size: 20 }.encode(&mut buf).expect("encodes");
    assert_eq!(GetSnapshotReply::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = GetSliceReply { size: 20 }
        .encode(&mut buf)
        .expect("encodes");
    assert_eq!(GetSnapshotReply::decode(&buf[..n]), Err(BAD_MESSAGE));
}

/// Phase 7.6 Task 4b: `SetTimes` sets a file's time of the last change, or asks for the
/// server's own time now (`SET_TIMES_NOW`, Linux's `UTIME_NOW`). It is a bare-status request
/// of its own ordinal, and never taken for `SetSize`, whose body is the same `u64`.
#[test]
fn set_times_round_trips() {
    check_message!(1100, SetTimes, SetTimes { mtime_ns: 0 });
    check_message!(
        1101,
        SetTimes,
        SetTimes {
            mtime_ns: 1_765_000_000_000_000_000
        }
    );
    check_message!(
        1102,
        SetTimes,
        SetTimes {
            mtime_ns: SET_TIMES_NOW
        }
    );
    assert_eq!(crate::file::SET_TIMES, 0x18);
    assert_eq!(SET_TIMES_NOW, u64::MAX);
    let mut buf = [0u8; 64];
    let n = SetTimes { mtime_ns: 7 }.encode(&mut buf).expect("encodes");
    assert_eq!(n, HEADER_LEN + 8);
    assert_eq!(
        Header::decode(&buf[..n]).expect("a header").ordinal,
        crate::file::SET_TIMES
    );
    assert_eq!(SetSize::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = SetSize { size: 7 }.encode(&mut buf).expect("encodes");
    assert_eq!(SetTimes::decode(&buf[..n]), Err(BAD_MESSAGE));
}

/// The write side (plan 7d Task 3): the open flags, the file protocol's `Write`, `SetSize` and
/// `Sync`, the directory changes, and the `Stat` reply's owner, mode and time.
#[test]
fn file_and_dir_writes() {
    use crate::dir::{Mkdir, Rename, SetMode, Unlink};
    check_message!(
        400,
        Open,
        Open {
            flags: dir::OPEN_FLAGS & !dir::NODE,
            mode: 0,
            path: "a/b",
            on_behalf_of: Some(stamp())
        }
    );
    check_message!(
        401,
        Write,
        Write {
            offset: u64::MAX,
            bytes: b"hello"
        }
    );
    let full = vec![0xA5u8; crate::file::WRITE_MAX];
    check_message!(
        402,
        Write,
        Write {
            offset: 0,
            bytes: &full
        }
    );
    check_message!(
        403,
        Write,
        Write {
            offset: 7,
            bytes: b""
        }
    );
    check_message!(404, WriteReply, WriteReply { written: 32 << 10 });
    check_message!(405, SetSize, SetSize { size: 1 << 40 });
    check_message!(406, Sync, Sync);
    check_message!(
        407,
        Mkdir,
        Mkdir {
            path: "a/b",
            mode: 0o1777
        }
    );
    let long = long_path(PATH_MAX);
    check_message!(
        408,
        Mkdir,
        Mkdir {
            path: long.as_str(),
            mode: 0
        }
    );
    check_message!(409, Unlink, Unlink { path: "a/b" });
    check_message!(
        410,
        Rename,
        Rename {
            from: "a",
            to: long.as_str()
        }
    );
    check_message!(
        411,
        SetMode,
        SetMode {
            path: "x",
            mode: 0o600
        }
    );
    check_message!(
        412,
        StatReply,
        StatReply {
            size: 0,
            kind: kind::DIR,
            ..StatReply::default()
        }
    );
    assert_eq!(
        (
            Mkdir::HANDLES,
            Unlink::HANDLES,
            Rename::HANDLES,
            SetMode::HANDLES
        ),
        (0, 0, 0, 0)
    );

    let mut buf = vec![0u8; MSG_MAX_BYTES];
    // More than WRITE_MAX bytes, a mode past 0o7777, a path past PATH_MAX, a stat of no kind
    // or a mode past 0o7777: refused both ways.
    let over = vec![0u8; crate::file::WRITE_MAX + 1];
    assert_eq!(
        Write {
            offset: 0,
            bytes: &over
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        Mkdir {
            path: "a",
            mode: 0o10000
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        SetMode {
            path: "a",
            mode: 0o10000
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let too_long = long_path(PATH_MAX + 1);
    assert_eq!(
        Rename {
            from: too_long.as_str(),
            to: "b"
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        StatReply {
            mode: 0o10000,
            kind: kind::FILE,
            ..StatReply::default()
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    // A decoded mode past 0o7777 is refused: the mode is the last two bytes of `Mkdir`.
    let n = Mkdir {
        path: "a",
        mode: 0o7777,
    }
    .encode(&mut buf)
    .expect("encodes");
    let mut bad = buf[..n].to_vec();
    bad[n - 1] = 0xFF;
    assert_eq!(Mkdir::decode(&bad), Err(BAD_MESSAGE));
    // Every open flag is known; the next bit is not.
    let n = Open {
        flags: dir::OPEN_FLAGS,
        mode: 0,
        path: "a",
        on_behalf_of: None,
    }
    .encode(&mut buf)
    .expect("encodes");
    let mut unknown = buf[..n].to_vec();
    unknown[HEADER_LEN] |= 64;
    assert_eq!(Open::decode(&unknown), Err(BAD_MESSAGE));
}

#[test]
fn input_events() {
    let event = InputEvent {
        time_ns: 123_456_789,
        kind: input::KEY,
        code: 0x04,
        value: 1,
    };
    check_message!(
        30,
        Events,
        Events {
            events: vec![event]
        }
    );
    let many: Vec<InputEvent> = (0..input::MAX_EVENTS)
        .map(|i| InputEvent {
            time_ns: i as u64,
            kind: input::REL,
            code: 1,
            value: -(i as i32),
        })
        .collect();
    check_message!(
        31,
        Events,
        Events {
            events: many.clone()
        }
    );
    let mut buf = vec![0u8; 4096];
    assert_eq!(Events { events: vec![] }.encode(&mut buf), Err(BAD_MESSAGE));
    let mut more = many;
    more.push(event);
    assert_eq!(Events { events: more }.encode(&mut buf), Err(BAD_MESSAGE));
    // Each event is 16 bytes on the wire.
    let one = Events {
        events: vec![event],
    }
    .encode(&mut buf)
    .expect("encodes");
    let two = Events {
        events: vec![event, event],
    }
    .encode(&mut buf)
    .expect("encodes");
    assert_eq!(two - one, 16);
}

#[test]
fn block_messages_keep_the_idle_probe_distinct_from_legacy_requests() {
    // All three requests have the same size. Neither legacy operation
    // can confirm a drain. The supervisor tests the older driver's
    // UNSUPPORTED reply in rescan_requires_an_exact_idle_reply_even_if_a_reader_opened.
    let mut b = [0; crate::HEADER_LEN];
    assert_eq!(block::CheckIdle.encode(&mut b), Ok(crate::HEADER_LEN));
    crate::header::set_txid(&mut b, 7).unwrap();
    assert_eq!(block::CheckIdle::decode(&b), Ok(block::CheckIdle));
    assert_eq!(GetInfo::decode(&b), Err(crate::BAD_MESSAGE));
    assert_eq!(Flush::decode(&b), Err(crate::BAD_MESSAGE));
    for ordinal in [block::GET_INFO, block::FLUSH] {
        let header = crate::Header {
            txid: 7,
            ..crate::Header::new(ordinal)
        };
        header.encode(&mut b).unwrap();
        assert_eq!(block::CheckIdle::decode(&b), Err(crate::BAD_MESSAGE));
    }
}

#[test]
fn block_messages() {
    check_message!(40, GetInfo, GetInfo);
    check_message!(
        41,
        Info,
        Info {
            sectors: 8192,
            sector_size: 512,
            read_only: true,
            generation: u64::MAX - 3,
        }
    );
    check_message!(42, AttachVmo, AttachVmo);
    check_message!(43, Attached, Attached { id: 7 });
    check_message!(44, DetachVmo, DetachVmo { id: 7 });
    check_message!(45, Flush, Flush);
    assert_eq!(AttachVmo::HANDLES, 1);
    for (seed, ordinal) in [(46, block::READ), (47, block::WRITE)] {
        let io = Io {
            id: 3,
            offset: 4096,
            sector: 1 << 33,
            count: block::MAX_SECTORS_PER_IO,
        };
        check(
            seed,
            |b| io.encode(ordinal, b),
            |b| Io::decode(b).map(|d| d == io),
        );
    }
    let io = Io {
        id: 1,
        offset: 0,
        sector: 0,
        count: 1,
    };
    let mut buf = [0u8; 64];
    assert_eq!(io.encode(block::FLUSH, &mut buf), Err(BAD_MESSAGE));
    // A boolean is 0 or 1.
    let n = Info {
        sectors: 1,
        sector_size: 512,
        read_only: true,
        generation: 9,
    }
    .encode(&mut buf)
    .expect("ok");
    let mut two = buf[..n].to_vec();
    // The boolean is the byte before the generation's eight.
    let flag = two.len() - 9;
    two[flag] = 2;
    assert_eq!(Info::decode(&two), Err(BAD_MESSAGE));
    // KuraFS 6K-1: the reply carries the generation; one without it (the old length) does
    // not decode.
    assert_eq!(Info::decode(&buf[..n - 8]), Err(BAD_MESSAGE));
    assert_eq!(Info::decode(&buf[..n]).map(|i| i.generation), Ok(9));
}

fn device_info_pci() -> DeviceInfo {
    let mut bars = [Bar::default(); 6];
    bars[1] = Bar {
        kind: BarKind::Mem32,
        size: 4096,
    };
    bars[4] = Bar {
        kind: BarKind::Mem64,
        size: 16 << 10,
    };
    bars[5] = Bar {
        kind: BarKind::Io,
        size: 32,
    };
    DeviceInfo {
        bus: Bus::Pci {
            bdf: 0x0018,
            vendor: 0x1af4,
            device: 0x1042,
            class: 0x01_00_00,
            // Every dword distinct, so a swapped or dropped one shows.
            config: core::array::from_fn(|i| 0x1042_1af4 ^ (i as u32).wrapping_mul(0x9E37_79B9)),
        },
        bars,
        msix: Some(Msix {
            bar: 1,
            offset: 0x800,
            entries: 2,
        }),
        msi: Some(MsiInfo {
            address: 0xFEE0_0000,
            data: 0x50,
            reserved: 0,
        }),
        n_mmio: 2,
        n_irq: 1,
        has_dma: true,
        n_io: 0,
    }
}

#[test]
fn device_info() {
    check_message!(50, DeviceInfo, device_info_pci());
    // The largest one fits the buffers both ends use.
    let mut big = vec![0u8; 4096];
    let n = device_info_pci().encode(&mut big).expect("encodes");
    assert!(n <= crate::device::DEVICE_INFO_MAX, "{n} bytes");
    let isa = DeviceInfo {
        bus: Bus::Isa {
            name: IsaName::new("i8042").expect("a short name"),
        },
        bars: [Bar::default(); 6],
        msix: None,
        msi: None,
        n_mmio: 0,
        n_irq: 2,
        has_dma: false,
        n_io: 2,
    };
    check_message!(51, DeviceInfo, isa);
    assert_eq!(device_info_pci().handles(), 4);
    assert_eq!(isa.handles(), 4);
    assert_eq!(
        IsaName::new("i8042").map(|n| n.as_str() == "i8042"),
        Some(true)
    );
    assert!(IsaName::new("").is_none());
    assert!(IsaName::new(&"x".repeat(crate::device::ISA_NAME_MAX + 1)).is_none());
    let mut buf = vec![0u8; 4096];
    // More handles than a message carries.
    let mut too_many = isa;
    too_many.n_io = 15;
    assert_eq!(too_many.encode(&mut buf), Err(BAD_MESSAGE));
    // An MSI-X table in a BAR that does not exist.
    let mut bad_bar = device_info_pci();
    bad_bar.msix = Some(Msix {
        bar: 6,
        offset: 0,
        entries: 1,
    });
    assert_eq!(bad_bar.encode(&mut buf), Err(BAD_MESSAGE));
}

#[test]
fn devices_control() {
    check_message!(60, List, List);
    check_message!(61, ListReply, ListReply { entries: vec![] });
    check_message!(
        62,
        ListReply,
        ListReply {
            entries: vec![
                DriverEntry {
                    name: "i8042",
                    device: "isa i8042",
                    state: devices::RUNNING,
                    restarts: 0,
                    pid: 9
                },
                DriverEntry {
                    name: "virtio-blk",
                    device: "pci 00:03.0 1af4:1042",
                    state: devices::GAVE_UP,
                    restarts: 5,
                    pid: 0
                },
            ],
        }
    );
    check_message!(63, Restart, Restart { name: "virtio-blk" });
    check_message!(
        64,
        Grant,
        Grant {
            name: "i8042",
            action: devices::ACTION_RESTART,
            app: 42,
        }
    );
    // Any action decodes: the device manager decides which it supports.
    check_message!(
        65,
        Grant,
        Grant {
            name: "virtio-blk",
            action: u32::MAX,
            app: u64::MAX,
        }
    );
    let mut buf = vec![0u8; 4096];
    let bad_state = ListReply {
        entries: vec![DriverEntry {
            name: "a",
            device: "b",
            state: 4,
            restarts: 0,
            pid: 0,
        }],
    };
    assert_eq!(bad_state.encode(&mut buf), Err(BAD_MESSAGE));
}

#[test]
fn echo_and_keeper() {
    check_message!(70, Echo, Echo { bytes: b"" });
    check_message!(
        71,
        Echo,
        Echo {
            bytes: b"hello, world"
        }
    );
    check_message!(
        72,
        Keep,
        Keep {
            bytes: &[9u8; 10_000]
        }
    );
    check_message!(73, HowMuch, HowMuch);
    check_message!(74, HowMuchReply, HowMuchReply { pages: 3 });
    assert_eq!(Keep::HANDLES, 1);
}

#[test]
fn rtc_round_trips() {
    check_message!(75, GetTime, GetTime);
    check_message!(
        76,
        Time,
        Time {
            unix_seconds: 1_796_652_189,
            nanos: 999_999_999
        }
    );
    check_message!(
        77,
        Time,
        Time {
            unix_seconds: i64::MIN,
            nanos: 0
        }
    );
    // Nanoseconds past a second: refused both ways.
    let bad = Time {
        unix_seconds: 0,
        nanos: 1_000_000_000,
    };
    let mut buf = [0u8; 64];
    assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE));
    let ok = Time {
        unix_seconds: 0,
        nanos: 0,
    };
    let n = ok.encode(&mut buf).expect("encodes");
    buf[n - 4..n].copy_from_slice(&1_000_000_000u32.to_le_bytes());
    assert_eq!(Time::decode(&buf[..n]), Err(BAD_MESSAGE));
}

#[test]
fn path_accepts() {
    let parts = |p: &str, slash: bool| -> Vec<String> {
        path::check(p, slash)
            .unwrap_or_else(|e| panic!("{p:?} refused: {e}"))
            .map(String::from)
            .collect()
    };
    assert_eq!(parts("a/b", false), ["a", "b"]);
    assert_eq!(parts("/a/b", true), ["a", "b"]);
    assert_eq!(parts("", false), Vec::<String>::new());
    assert_eq!(parts("", true), Vec::<String>::new());
    assert_eq!(parts("/", true), Vec::<String>::new());
    assert_eq!(parts("...", false), ["..."]);
    assert_eq!(parts(".a/b.", false), [".a", "b."]);
    let long = long_path(PATH_MAX);
    assert_eq!(
        path::check(&long, false).map(Iterator::count).ok(),
        Some(11)
    );
    let max_name = "n".repeat(NAME_MAX);
    assert_eq!(parts(&max_name, false), std::slice::from_ref(&max_name));
    assert_eq!(path::check_nonempty("a", false).map(Iterator::count), Ok(1));
    assert_eq!(
        path::check_bytes(b"/svc/x", true).map(Iterator::count),
        Ok(2)
    );
    assert_eq!(path::check_name("echo"), Ok(()));
}

#[test]
fn path_rejects() {
    let refused = |p: &str, slash: bool| path::check(p, slash).err();
    // The leading slash only where allowed, and only one.
    assert_eq!(refused("/a/b", false), Some(BAD_PATH));
    assert_eq!(refused("/", false), Some(BAD_PATH));
    assert_eq!(refused("//a", true), Some(BAD_PATH));
    for p in [
        "a//b", "a/", "/a/", ".", "..", "a/../b", "a/./b", "./a", "a/..", "a\0b", "\0",
    ] {
        assert_eq!(refused(p, false), Some(BAD_PATH), "{p:?}");
        assert_eq!(refused(p, true), Some(BAD_PATH), "{p:?} (slash allowed)");
    }
    assert_eq!(refused(&"n".repeat(NAME_MAX + 1), false), Some(BAD_PATH));
    assert_eq!(
        refused(&std::format!("a/{}/b", "n".repeat(256)), false),
        Some(BAD_PATH)
    );
    assert_eq!(refused(&long_path(PATH_MAX + 1), false), Some(BAD_PATH));
    // A path that must name something: not the empty path, nor the root.
    assert_eq!(path::check_nonempty("", false).err(), Some(BAD_PATH));
    assert_eq!(path::check_nonempty("", true).err(), Some(BAD_PATH));
    assert_eq!(path::check_nonempty("/", true).err(), Some(BAD_PATH));
    // Invalid UTF-8.
    assert_eq!(path::check_bytes(b"a/\xFF", false).err(), Some(BAD_PATH));
    assert_eq!(path::check_bytes(b"\xC3", false).err(), Some(BAD_PATH));
    // A name is one component.
    for name in ["", ".", "..", "a/b", "a\0"] {
        assert_eq!(path::check_name(name), Err(BAD_PATH), "{name:?}");
    }
    let mut rng = Rng(0x5EED_0002);
    let alphabet = b"ab./\0\xFF";
    for _ in 0..FUZZ_INPUTS {
        let len = rng.below(40);
        let bytes: Vec<u8> = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        let slash = rng.below(2) == 0;
        if let Ok(parts) = path::check_bytes(&bytes, slash) {
            // Whatever is accepted splits into valid names.
            for part in parts {
                assert_eq!(path::check_name(part), Ok(()));
            }
        }
    }
}

/// The start-up message of the round-trip test: `ls -l /tmp` with two variables, in
/// `/home/jeff`.
fn startup_example() -> Startup<'static> {
    Startup {
        args: vec![b"ls".as_slice(), b"-l", b"/tmp"],
        env: vec![
            (b"PATH".as_slice(), b"/bin".as_slice()),
            (b"HOME", b"/home/jeff"),
        ],
        cwd: b"/home/jeff",
        terminal: 0,
        flags: 0,
    }
}

/// `s` encoded into a buffer of a whole message.
fn startup_bytes(s: &Startup<'_>) -> Result<Vec<u8>, Status> {
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let n = s.encode(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

#[test]
fn startup_round_trips() {
    let s = startup_example();
    let bytes = startup_bytes(&s).expect("it encodes");
    // The layout, pinned: magic, version, counts, then length-prefixed fields, then the
    // terminal marks and the flags.
    let mut want: Vec<u8> = Vec::new();
    want.extend_from_slice(b"SU\x03");
    want.extend_from_slice(&3u16.to_le_bytes());
    want.extend_from_slice(&2u16.to_le_bytes());
    for arg in [b"ls".as_slice(), b"-l", b"/tmp"] {
        want.extend_from_slice(&(arg.len() as u16).to_le_bytes());
        want.extend_from_slice(arg);
    }
    for (k, v) in [
        (b"PATH".as_slice(), b"/bin".as_slice()),
        (b"HOME", b"/home/jeff"),
    ] {
        want.extend_from_slice(&(k.len() as u16).to_le_bytes());
        want.extend_from_slice(k);
        want.extend_from_slice(&(v.len() as u16).to_le_bytes());
        want.extend_from_slice(v);
    }
    want.extend_from_slice(&10u16.to_le_bytes());
    want.extend_from_slice(b"/home/jeff");
    want.push(0);
    want.push(0);
    assert_eq!(bytes, want);
    assert_eq!(s.encoded_len(), bytes.len());
    assert_eq!(Startup::decode(&bytes), Ok(s));
    // Values may be empty, and hold `=`; arguments may be empty.
    let odd = Startup {
        args: vec![b"".as_slice(), b"a=b"],
        env: vec![(b"EMPTY".as_slice(), b"".as_slice()), (b"EQ", b"x=y")],
        cwd: b"/",
        terminal: 0,
        flags: 0,
    };
    let bytes = startup_bytes(&odd).expect("it encodes");
    assert_eq!(odd.encoded_len(), bytes.len());
    assert_eq!(Startup::decode(&bytes), Ok(odd));
}

/// Review Focus 1: no start-up bytes at all is no arguments, no environment and `/`.
#[test]
fn startup_absent_is_empty() {
    let empty = Startup::decode(&[]).expect("no bytes decode");
    assert!(empty.args.is_empty());
    assert!(empty.env.is_empty());
    assert_eq!(empty.cwd, b"/");
    assert_eq!(empty, Startup::empty());
    // The empty start-up encodes to a real message, which decodes to it too.
    let bytes = startup_bytes(&Startup::empty()).expect("it encodes");
    assert_eq!(bytes, b"SU\x03\0\0\0\0\x01\0/\0\0");
    assert_eq!((empty.terminal, empty.flags), (0, 0));
    assert_eq!(Startup::decode(&bytes), Ok(Startup::empty()));
}

/// Encoding `env` with one variable `key = "v"` and decoding the bytes of such a message are
/// both `BAD_MESSAGE`.
fn refuses_key(key: &[u8]) {
    let s = Startup {
        args: vec![],
        env: vec![(key, b"v".as_slice())],
        cwd: b"/",
        terminal: 0,
        flags: 0,
    };
    assert_eq!(startup_bytes(&s), Err(BAD_MESSAGE), "encode {key:?}");
    let mut bytes: Vec<u8> = b"SU\x01\0\0\x01\0".to_vec();
    bytes.extend_from_slice(&(key.len() as u16).to_le_bytes());
    bytes.extend_from_slice(key);
    bytes.extend_from_slice(b"\x01\0v\x01\0/");
    assert_eq!(Startup::decode(&bytes), Err(BAD_MESSAGE), "decode {key:?}");
}

#[test]
fn startup_refuses_bad_keys() {
    refuses_key(b"");
    refuses_key(b"A=B");
    refuses_key(b"=");
    refuses_key(b"A\0");
    refuses_key(b"\0");
    // The same message with a good key decodes: the refusals above are the key's.
    let mut bytes: Vec<u8> = b"SU\x01\0\0\x01\0\x01\0A\x01\0v\x01\0/".to_vec();
    assert_eq!(
        Startup::decode(&bytes).map(|s| s.env),
        Ok(vec![(b"A".as_slice(), b"v".as_slice())])
    );
    bytes[9] = b'=';
    assert_eq!(Startup::decode(&bytes), Err(BAD_MESSAGE));
}

#[test]
fn startup_refuses_relative_cwd() {
    for cwd in [
        b"".as_slice(),
        b"home/jeff",
        b"//home",
        b"/home/",
        b"/home/../etc",
        b"/a/./b",
        b"/a\0b",
        b"/\xFF",
    ] {
        let s = Startup {
            args: vec![],
            env: vec![],
            cwd,
            terminal: 0,
            flags: 0,
        };
        assert_eq!(startup_bytes(&s), Err(BAD_MESSAGE), "encode {cwd:?}");
        let mut bytes: Vec<u8> = b"SU\x01\0\0\0\0".to_vec();
        bytes.extend_from_slice(&(cwd.len() as u16).to_le_bytes());
        bytes.extend_from_slice(cwd);
        assert_eq!(Startup::decode(&bytes), Err(BAD_MESSAGE), "decode {cwd:?}");
    }
    let long = format!("/{}", long_path(PATH_MAX));
    let s = Startup {
        args: vec![],
        env: vec![],
        cwd: long.as_bytes(),
        terminal: 0,
        flags: 0,
    };
    assert_eq!(startup_bytes(&s), Err(BAD_MESSAGE), "a cwd past PATH_MAX");
    for cwd in [b"/".as_slice(), b"/boot", b"/home/jeff"] {
        let s = Startup {
            args: vec![],
            env: vec![],
            cwd,
            terminal: 0,
            flags: 0,
        };
        let bytes = startup_bytes(&s).expect("an absolute cwd encodes");
        assert_eq!(Startup::decode(&bytes).map(|s| s.cwd), Ok(cwd));
    }
}

#[test]
fn split_bootstrap_finds_the_start() {
    let mut bytes = b"a\0bc\0".to_vec();
    let start = startup_bytes(&startup_example()).expect("it encodes");
    bytes.extend_from_slice(&start);
    assert_eq!(
        split_bootstrap(&bytes, 2),
        (b"a\0bc\0".as_slice(), start.as_slice())
    );
    // No start-up bytes.
    assert_eq!(
        split_bootstrap(b"a\0bc\0", 2),
        (b"a\0bc\0".as_slice(), b"".as_slice())
    );
    // No handles: everything is the start-up message.
    assert_eq!(
        split_bootstrap(&start, 0),
        (b"".as_slice(), start.as_slice())
    );
    assert_eq!(split_bootstrap(b"", 0), (b"".as_slice(), b"".as_slice()));
    // A start-up message holding NULs is split at the names' last NUL, not its own.
    assert_eq!(
        split_bootstrap(b"a\0\0\0x", 1),
        (b"a\0".as_slice(), b"\0\0x".as_slice())
    );
    // Fewer names than handles (never from the kernel, which checks them): all names.
    assert_eq!(
        split_bootstrap(b"a\0bc", 2),
        (b"a\0bc".as_slice(), b"".as_slice())
    );
}

/// Review Focus 2 (and ruling G7): malformed start-up bytes from a hostile spawner are
/// `BAD_MESSAGE`, never a panic. Every truncation of a valid encoding to 1 … len−1 bytes is
/// `BAD_MESSAGE` (to 0 bytes it is the empty start-up), as is a trailing byte; encoding into
/// any buffer too small fails without writing past it; and 10 000 seeded inputs (random
/// bytes, the right magic with a random body, and the encoding with bytes changed, cut or
/// extended) never panic, and whatever they decode to encodes back to the same bytes (a
/// version 1 message to the version 2 message that says the same).
#[test]
fn startup_random_bytes_never_panic() {
    let s = startup_example();
    let encoding = startup_bytes(&s).expect("it encodes");
    let n = encoding.len();
    assert_eq!(Startup::decode(&encoding[..0]), Ok(Startup::empty()));
    for len in 1..n {
        assert_eq!(
            Startup::decode(&encoding[..len]),
            Err(BAD_MESSAGE),
            "truncated to {len} of {n} bytes"
        );
    }
    let mut longer = encoding.clone();
    longer.push(0);
    assert_eq!(
        Startup::decode(&longer),
        Err(BAD_MESSAGE),
        "a trailing byte"
    );
    for len in 0..n {
        let mut small = vec![0xAAu8; len + 8];
        assert!(
            s.encode(&mut small[..len]).is_err(),
            "{len} bytes are too few"
        );
        assert!(small[len..].iter().all(|&b| b == 0xAA));
    }
    // Another version (versions 1 and 2 have no last byte: this one is left over), or another
    // magic.
    for (at, value) in [(0, b'X'), (1, b'X'), (2, 0), (2, 1), (2, 2), (2, 4)] {
        let mut bad = encoding.clone();
        bad[at] = value;
        assert_eq!(
            Startup::decode(&bad),
            Err(BAD_MESSAGE),
            "byte {at} = {value}"
        );
    }
    let mut rng = Rng(0x5EED_57A7);
    let mut decoded = 0;
    for i in 0..FUZZ_INPUTS {
        let input = match i % 3 {
            0 => {
                let len = rng.below(300);
                rng.bytes(len)
            }
            1 => {
                let mut input = b"SU".to_vec();
                input.push(1 + rng.below(3) as u8);
                let len = rng.below(300);
                input.extend(rng.bytes(len));
                input
            }
            _ => {
                let mut input = encoding.clone();
                for _ in 0..1 + rng.below(4) {
                    let at = rng.below(input.len());
                    input[at] = match rng.below(3) {
                        0 => 0,
                        1 => 0xFF,
                        _ => rng.next() as u8,
                    };
                }
                match rng.below(4) {
                    0 => input.truncate(rng.below(input.len() + 1)),
                    1 => {
                        let len = rng.below(16);
                        input.extend(rng.bytes(len));
                    }
                    _ => {}
                }
                input
            }
        };
        if let Ok(got) = Startup::decode(&input) {
            decoded += 1;
            if !input.is_empty() {
                // Versions 1 and 2 come back as version 3 says the same: no terminal marks
                // (version 1), no flags (both).
                let mut want = input.clone();
                if input[2] == 1 {
                    assert_eq!(got.terminal, 0);
                    want.push(0);
                }
                if input[2] != 3 {
                    assert_eq!(got.flags, 0);
                    want[2] = 3;
                    want.push(0);
                }
                assert_eq!(startup_bytes(&got).as_deref(), Ok(want.as_slice()));
            }
        }
    }
    // Some changed encodings still decode (a changed byte inside an argument): the
    // round trip above is not vacuous.
    assert!(decoded > 0);
}

/// Ruling G7: the limits, filled. 4096 arguments and 4096 variables encode and decode; 4097
/// of either is refused by `encode` and by `decode`.
#[test]
fn startup_limits_refused() {
    let keys: Vec<String> = (0..=STARTUP_COUNT_MAX).map(|i| format!("K{i}")).collect();
    let args = vec![b"a".as_slice(); STARTUP_COUNT_MAX];
    let env: Vec<(&[u8], &[u8])> = keys[..STARTUP_COUNT_MAX]
        .iter()
        .map(|k| (k.as_bytes(), b"v".as_slice()))
        .collect();
    let full = Startup {
        args: args.clone(),
        env: env.clone(),
        cwd: b"/",
        terminal: 0,
        flags: 0,
    };
    let bytes = startup_bytes(&full).expect("4096 of each fit in a message");
    assert_eq!(Startup::decode(&bytes), Ok(full));
    // One argument more.
    let mut over = args.clone();
    over.push(b"a");
    let s = Startup {
        args: over,
        env: vec![],
        cwd: b"/",
        terminal: 0,
        flags: 0,
    };
    assert_eq!(startup_bytes(&s), Err(BAD_MESSAGE));
    let mut bytes = b"SU\x01".to_vec();
    bytes.extend_from_slice(&(STARTUP_COUNT_MAX as u16 + 1).to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    for _ in 0..=STARTUP_COUNT_MAX {
        bytes.extend_from_slice(b"\x01\0a");
    }
    bytes.extend_from_slice(b"\x01\0/");
    assert_eq!(
        Startup::decode(&bytes),
        Err(BAD_MESSAGE),
        "decode 4097 arguments"
    );
    // One variable more.
    let mut over = env.clone();
    over.push((keys[STARTUP_COUNT_MAX].as_bytes(), b"v"));
    let s = Startup {
        args: vec![],
        env: over,
        cwd: b"/",
        terminal: 0,
        flags: 0,
    };
    assert_eq!(startup_bytes(&s), Err(BAD_MESSAGE));
    let mut bytes = b"SU\x01".to_vec();
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&(STARTUP_COUNT_MAX as u16 + 1).to_le_bytes());
    for k in &keys {
        bytes.extend_from_slice(&(k.len() as u16).to_le_bytes());
        bytes.extend_from_slice(k.as_bytes());
        bytes.extend_from_slice(b"\x01\0v");
    }
    bytes.extend_from_slice(b"\x01\0/");
    assert_eq!(
        Startup::decode(&bytes),
        Err(BAD_MESSAGE),
        "decode 4097 variables"
    );
    // A field longer than its two-byte length can say does not encode.
    let huge = vec![b'x'; usize::from(u16::MAX) + 1];
    let s = Startup {
        args: vec![huge.as_slice()],
        env: vec![],
        cwd: b"/",
        terminal: 0,
        flags: 0,
    };
    let mut buf = vec![0u8; 2 * MSG_MAX_BYTES];
    assert_eq!(s.encode(&mut buf), Err(BAD_MESSAGE));
}

/// Phase 7.5b: a version 1 start-up message (no terminal byte) still decodes, with no stream
/// marked a terminal; version 2 added the byte (and `encode` now writes version 3, with the
/// flags after it: `startup_v2_still_decodes`); each version is refused in the other's shape,
/// and so is any other version.
#[test]
fn startup_v1_has_no_terminal() {
    let s = startup_example();
    assert_eq!(s.terminal, 0);
    let v3 = startup_bytes(&s).expect("it encodes");
    assert_eq!(v3[2], 3, "encode writes version 3");
    // The same message as version 2 had it: its version byte, and no flags byte.
    let mut v2 = v3.clone();
    assert_eq!(v2.pop(), Some(0));
    v2[2] = 2;
    assert_eq!(Startup::decode(&v2), Ok(s.clone()));
    // And as version 1 had it: its version byte, and no terminal byte.
    let mut v1 = v2.clone();
    assert_eq!(v1.pop(), Some(0));
    v1[2] = 1;
    assert_eq!(Startup::decode(&v1), Ok(s));
    assert_eq!(Startup::decode(&v1).map(|s| s.terminal), Ok(0));
    // Version 1 with a terminal byte, and version 2 without one.
    let mut v1_marked = v1.clone();
    v1_marked.push(0b111);
    assert_eq!(Startup::decode(&v1_marked), Err(BAD_MESSAGE));
    let mut v2_short = v2.clone();
    v2_short.pop();
    assert_eq!(Startup::decode(&v2_short), Err(BAD_MESSAGE));
    for version in [0u8, 4, 255] {
        for mut bytes in [v1.clone(), v2.clone(), v3.clone()] {
            bytes[2] = version;
            assert_eq!(
                Startup::decode(&bytes),
                Err(BAD_MESSAGE),
                "version {version}"
            );
        }
    }
    // No bytes at all: no marks either.
    assert_eq!(Startup::decode(&[]).map(|s| s.terminal), Ok(0));
    assert_eq!(Startup::empty().terminal, 0);
}

/// Phase 7.5b spec §5.1: the terminal marks (bit i: `fd:i` is the console) are the byte
/// before the flags, the message's last, and every value of the three bits round-trips.
#[test]
fn terminal_marks_round_trip() {
    for terminal in 0..=0b111u8 {
        let s = Startup {
            terminal,
            ..startup_example()
        };
        let bytes = startup_bytes(&s).expect("it encodes");
        assert_eq!(bytes[bytes.len() - 2..], [terminal, 0]);
        assert_eq!(s.encoded_len(), bytes.len());
        assert_eq!(Startup::decode(&bytes), Ok(s));
    }
    let marked = Startup {
        terminal: 0b101,
        ..Startup::empty()
    };
    assert_eq!(
        startup_bytes(&marked).as_deref(),
        Ok(b"SU\x03\0\0\0\0\x01\0/\x05\0".as_slice())
    );
}

/// Bits 3–7 of the terminal marks name no stream: `BAD_MESSAGE` from `encode` and from
/// `decode`.
#[test]
fn terminal_high_bits_refused() {
    let good = startup_bytes(&Startup {
        terminal: 0b111,
        ..startup_example()
    })
    .expect("it encodes");
    let bad = (3..8)
        .flat_map(|bit| [1u8 << bit, 1 << bit | 0b001, 1 << bit | 0b111])
        .chain([0xFF]);
    for terminal in bad {
        let s = Startup {
            terminal,
            ..startup_example()
        };
        assert_eq!(startup_bytes(&s), Err(BAD_MESSAGE), "encode {terminal:#b}");
        let mut bytes = good.clone();
        let at = bytes.len() - 2;
        bytes[at] = terminal;
        assert_eq!(
            Startup::decode(&bytes),
            Err(BAD_MESSAGE),
            "decode {terminal:#b}"
        );
    }
}

/// Phase 7.7 Task 8: version 3 ends in one byte of flags after the terminal marks; bit 0 is
/// [`FLAG_SECURE`] ("the environment comes from someone with less authority"). Both values
/// round-trip, beside every value of the terminal marks, and `encode` writes version 3.
#[test]
fn startup_v3_round_trips_flags() {
    assert_eq!(FLAG_SECURE, 1);
    for flags in [0, FLAG_SECURE] {
        for terminal in [0, 0b101, 0b111] {
            let s = Startup {
                terminal,
                flags,
                ..startup_example()
            };
            let bytes = startup_bytes(&s).expect("it encodes");
            assert_eq!(bytes[2], 3, "encode writes version 3");
            assert_eq!(bytes[bytes.len() - 2..], [terminal, flags]);
            assert_eq!(s.encoded_len(), bytes.len());
            assert_eq!(Startup::decode(&bytes), Ok(s));
        }
    }
    // The layout, pinned: the mark is the message's last byte.
    let marked = Startup {
        terminal: 0b101,
        flags: FLAG_SECURE,
        ..Startup::empty()
    };
    assert_eq!(
        startup_bytes(&marked).as_deref(),
        Ok(b"SU\x03\0\0\0\0\x01\0/\x05\x01".as_slice())
    );
    // No bytes at all, and the empty start-up: unmarked.
    assert_eq!(Startup::decode(&[]).map(|s| s.flags), Ok(0));
    assert_eq!(Startup::empty().flags, 0);
    // Version 3 without its flags byte, or with a byte after it, is no message.
    let mut bytes = startup_bytes(&marked).expect("it encodes");
    bytes.pop();
    assert_eq!(Startup::decode(&bytes), Err(BAD_MESSAGE));
    bytes.extend_from_slice(&[FLAG_SECURE, 0]);
    assert_eq!(Startup::decode(&bytes), Err(BAD_MESSAGE));
}

/// Phase 7.7 Task 8: a version 2 start-up message (terminal marks, no flags byte) still
/// decodes, unmarked, and so does version 1 (neither byte). Neither version can carry the
/// mark: a byte more is left over, whatever it holds.
#[test]
fn startup_v2_still_decodes() {
    let s = Startup {
        terminal: 0b011,
        ..startup_example()
    };
    let v3 = startup_bytes(&s).expect("it encodes");
    // The same message as version 2 had it: its version byte, and no flags byte.
    let mut v2 = v3.clone();
    assert_eq!(v2.pop(), Some(0));
    v2[2] = 2;
    assert_eq!(Startup::decode(&v2), Ok(s.clone()));
    assert_eq!(Startup::decode(&v2).map(|s| s.flags), Ok(0));
    // And as version 1 had it: no terminal byte either.
    let mut v1 = v2.clone();
    assert_eq!(v1.pop(), Some(0b011));
    v1[2] = 1;
    assert_eq!(
        Startup::decode(&v1).map(|s| (s.terminal, s.flags)),
        Ok((0, 0))
    );
    // A flags byte on version 2, set or not, is a byte left over.
    for flags in [0, FLAG_SECURE] {
        let mut v2_flagged = v2.clone();
        v2_flagged.push(flags);
        assert_eq!(Startup::decode(&v2_flagged), Err(BAD_MESSAGE), "{flags}");
    }
    // Decoded and written again, each says the same as version 3: unmarked.
    for old in [&v1, &v2] {
        let back = Startup::decode(old).expect("it decodes");
        let again = startup_bytes(&back).expect("it encodes");
        assert_eq!(again[2], 3);
        assert_eq!(again.last(), Some(&0));
    }
}

/// Phase 7.7 Task 8: bits 1 to 7 of the flags mean nothing yet: `BAD_MESSAGE` from `encode`
/// and from `decode`, with bit 0 set or not.
#[test]
fn unknown_flag_bits_refused() {
    let good = startup_bytes(&Startup {
        flags: FLAG_SECURE,
        ..startup_example()
    })
    .expect("it encodes");
    let bad = (1..8)
        .flat_map(|bit| [1u8 << bit, 1 << bit | FLAG_SECURE])
        .chain([0xFF, 0xFE]);
    for flags in bad {
        let s = Startup {
            flags,
            ..startup_example()
        };
        assert_eq!(startup_bytes(&s), Err(BAD_MESSAGE), "encode {flags:#b}");
        let mut bytes = good.clone();
        *bytes.last_mut().expect("not empty") = flags;
        assert_eq!(
            Startup::decode(&bytes),
            Err(BAD_MESSAGE),
            "decode {flags:#b}"
        );
    }
}

/// Review Focus 5 (phase 7.5b): a child's stream is marked a terminal only when the child
/// inherits it and the parent's own is marked; a redirected stream is never marked, two
/// programs down either (`env ttytest streams > f`).
#[test]
fn child_terminal_marks_only_inherited() {
    assert_eq!(child_terminal(0b111, [true, false, true]), 0b101);
    assert_eq!(child_terminal(0b001, [true, false, true]), 0b001);
    for own in 0..=0b111u8 {
        for mask in 0..=0b111u8 {
            let inherited = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0];
            assert_eq!(
                child_terminal(own, inherited),
                own & mask,
                "{own:#b} {mask:#b}"
            );
        }
    }
    // Two programs down: what the first child got is all the second can get.
    let first = child_terminal(0b111, [true, false, true]);
    assert_eq!(child_terminal(first, [true, true, true]), 0b101);
    // Nothing inherited, nothing marked; bits that name no stream are never passed on.
    assert_eq!(child_terminal(0b111, [false; 3]), 0);
    assert_eq!(child_terminal(0xFF, [true; 3]), 0b111);
}

/// The `ctl` protocol (plan 7b Task 6, spec §12.4): both messages are bare headers with
/// `txid` 0, round-trip, and get [`check`]'s truncations and seeded inputs; [`ctl::Message`]
/// reads either and nothing else.
#[test]
fn ctl_round_trips() {
    check_message!(80, HandlesInterrupts, HandlesInterrupts);
    check_message!(81, Interrupt, Interrupt);
    for (msg, ordinal) in [
        (ctl::Message::HandlesInterrupts, ctl::HANDLES_INTERRUPTS),
        (ctl::Message::Interrupt, ctl::INTERRUPT),
    ] {
        let mut buf = [0u8; HEADER_LEN];
        assert_eq!(msg.encode(&mut buf), Ok(HEADER_LEN));
        assert_eq!(Header::decode(&buf), Ok(Header::new(ordinal)));
        assert_eq!(ctl::Message::decode(&buf), Ok(msg));
        assert!(msg.encode(&mut buf[..HEADER_LEN - 1]).is_err());
    }
    // Another ordinal, flags, a status, a body, a nonzero txid: not a `ctl` message.
    let mut buf = [0u8; HEADER_LEN + 1];
    ctl::Message::Interrupt.encode(&mut buf).unwrap();
    assert_eq!(ctl::Message::decode(&buf), Err(BAD_MESSAGE), "a body");
    for bad in [
        Header::new(crate::echo::ECHO),
        Header {
            flags: 1,
            ..Header::new(ctl::INTERRUPT)
        },
        Header {
            status: crate::NOT_FOUND,
            ..Header::new(ctl::INTERRUPT)
        },
        Header {
            txid: 5,
            ..Header::new(ctl::HANDLES_INTERRUPTS)
        },
    ] {
        let mut b = [0u8; HEADER_LEN];
        bad.encode(&mut b).unwrap();
        assert_eq!(ctl::Message::decode(&b), Err(BAD_MESSAGE), "{bad:?}");
    }
}

/// Invariant P1 for `ctl` (ruling G15): a starter's `ctl` messages are untrusted for the
/// child, and the child's for its starter. 10 000 seeded inputs (random bytes, a `ctl` header
/// with random bytes after it, and a valid message with bytes changed, cut or extended) never
/// panic in [`ctl::Message::decode`], and whatever decodes is exactly a valid encoding.
#[test]
fn ctl_random_bytes_never_panic() {
    let mut rng = Rng(0x5EED_0C71);
    let mut decoded = 0;
    for i in 0..FUZZ_INPUTS {
        let valid = if rng.below(2) == 0 {
            ctl::Message::HandlesInterrupts
        } else {
            ctl::Message::Interrupt
        };
        let mut encoding = vec![0u8; HEADER_LEN];
        valid.encode(&mut encoding).unwrap();
        let input = match i % 3 {
            0 => {
                let len = rng.below(40);
                rng.bytes(len)
            }
            1 => {
                let len = rng.below(40);
                encoding.extend(rng.bytes(len));
                encoding
            }
            _ => {
                for _ in 0..1 + rng.below(3) {
                    let at = rng.below(encoding.len());
                    encoding[at] = match rng.below(3) {
                        0 => 0,
                        1 => 0xFF,
                        _ => rng.next() as u8,
                    };
                }
                if rng.below(4) == 0 {
                    encoding.truncate(rng.below(HEADER_LEN + 1));
                }
                encoding
            }
        };
        if let Ok(msg) = ctl::Message::decode(&input) {
            decoded += 1;
            let mut back = [0u8; HEADER_LEN];
            assert_eq!(msg.encode(&mut back), Ok(HEADER_LEN));
            assert_eq!(input.as_slice(), &back[..]);
        }
    }
    // Some inputs (a changed byte that changed nothing, or an empty extension) decode.
    assert!(decoded > 0);
}

/// Review Focus 4: a relative path resolves lexically against the working directory, `.` is
/// dropped and `..` removes a component but never climbs above the root, so what goes on the
/// wire never holds `.` or `..`; absolute paths are taken as given (normalised the same way);
/// a component over [`NAME_MAX`] is `BAD_PATH`, and every result passes [`path::check`].
#[test]
fn join_normalises_against_cwd() {
    let join = |cwd: &str, p: &str| path::join_normalised(cwd, p);
    assert_eq!(join("/home/jeff", "../../../x").as_deref(), Ok("/x"));
    assert_eq!(join("/a", "./b/../c").as_deref(), Ok("/a/c"));
    assert_eq!(join("/a", "/b").as_deref(), Ok("/b"));
    assert_eq!(
        join("/home/jeff", "notes.txt").as_deref(),
        Ok("/home/jeff/notes.txt")
    );
    assert_eq!(join("/", "..").as_deref(), Ok("/"));
    assert_eq!(join("/a/b", ".").as_deref(), Ok("/a/b"));
    assert_eq!(join("/a/b", "..").as_deref(), Ok("/a"));
    assert_eq!(join("/a", "b//c/").as_deref(), Ok("/a/b/c"));
    assert_eq!(join("/a", "/../../b/./c/..").as_deref(), Ok("/b"));
    assert_eq!(join("/", "/").as_deref(), Ok("/"));
    let long = "n".repeat(NAME_MAX + 1);
    assert_eq!(join("/a", &long), Err(BAD_PATH));
    assert_eq!(join("/a", &std::format!("/x/{long}/..")), Err(BAD_PATH));
    assert_eq!(join("/a", "b\0c"), Err(BAD_PATH));
    assert_eq!(
        join("/a", ""),
        Err(BAD_PATH),
        "the empty path names nothing"
    );
    // A working directory that is not absolute is refused, not guessed at.
    assert_eq!(join("a", "b"), Err(BAD_PATH));
    // The result is a path `check` accepts, so its length too: one past `PATH_MAX` is refused.
    let at_max = std::format!("/{}", long_path(PATH_MAX - 1));
    assert_eq!(join("/", &at_max).map(|p| p.len()), Ok(PATH_MAX));
    let over = std::format!("/{}", long_path(PATH_MAX));
    assert_eq!(join("/", &over), Err(BAD_PATH));
    // Seeded inputs over a small alphabet: never a panic, and every result is absolute,
    // passes `check` and holds no `.` or `..` component.
    let mut rng = Rng(0x5EED_10E5);
    let alphabet = b"ab./";
    for _ in 0..FUZZ_INPUTS {
        let make = |rng: &mut Rng| -> String {
            let len = rng.below(24);
            (0..len)
                .map(|_| char::from(alphabet[rng.below(alphabet.len())]))
                .collect()
        };
        let cwd = std::format!("/{}", make(&mut rng));
        let p = make(&mut rng);
        if let Ok(out) = path::join_normalised(&cwd, &p) {
            assert!(out.starts_with('/'), "{cwd:?} + {p:?} = {out:?}");
            let parts = path::check(&out, true).unwrap_or_else(|e| panic!("{out:?}: {e}"));
            for part in parts {
                assert!(part != "." && part != "..", "{out:?}");
            }
        }
    }
}

/// A ticket whose bytes all differ, so a byte out of place shows.
fn ticket() -> crate::screen::Ticket {
    core::array::from_fn(|i| 0xA0 + i as u8)
}

/// The screen protocol (plan 7c Task 4, consoles spec §6.3): every message round-trips and
/// gets [`check`]'s truncations and 10 000 seeded inputs; requests and events go out with
/// `txid` 0; the ordinals are the plan's.
#[test]
fn screen_round_trips() {
    use crate::screen::{
        self, Attach, Attached, Back, Damage, Front, Input, Rect, ScreenInput, SetMark, SetUser,
        Shown, Unseen,
    };
    assert_eq!(
        [
            screen::ATTACH,
            screen::DAMAGE,
            screen::SHOWN,
            screen::FRONT,
            screen::BACK,
            screen::INPUT,
            screen::UNSEEN,
            screen::BORROW,
            screen::TAKE_BACK,
            screen::SET_MARK,
            screen::SET_USER
        ],
        [
            0x800, 0x801, 0x802, 0x803, 0x804, 0x805, 0x806, 0x807, 0x808, 0x820, 0x821
        ]
    );
    assert_eq!(
        (screen::MAX_RECTS, screen::MAX_INPUTS, screen::USER_MAX),
        (64, 64, 32)
    );
    assert_eq!(
        [
            screen::mods::SHIFT,
            screen::mods::CTRL,
            screen::mods::ALT,
            screen::mods::SUPER
        ],
        [1, 2, 4, 8]
    );
    assert_eq!(
        [screen::MARK_NONE, screen::MARK_LOGIN, screen::MARK_ADMIN],
        [0, 1, 2]
    );
    for (seed, n) in [(90, 1), (91, 5), (92, 12)] {
        check_message!(seed, Attach, Attach { screen: n });
    }
    check_message!(
        93,
        Attached,
        Attached {
            width: 1920,
            height: 1170,
            stride: 1920,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
            ticket: ticket(),
        }
    );
    let rect = |i: u32| Rect {
        x: i,
        y: 2 * i,
        w: 1920 - i,
        h: u32::MAX - i,
    };
    check_message!(
        94,
        Damage,
        Damage {
            rects: vec![rect(0)]
        }
    );
    let all: Vec<Rect> = (0..screen::MAX_RECTS as u32).map(rect).collect();
    check_message!(95, Damage, Damage { rects: all.clone() });
    check_message!(96, Shown, Shown);
    check_message!(97, Front, Front);
    check_message!(98, Back, Back);
    let input = |i: u64| ScreenInput {
        time_ns: 1_000 * i,
        kind: crate::input::KEY,
        code: 0x04 + i as u16,
        value: (i % 3) as i32,
        mods: (i % 16) as u16,
    };
    check_message!(
        99,
        Input,
        Input {
            events: vec![input(1)]
        }
    );
    let many: Vec<ScreenInput> = (0..screen::MAX_INPUTS as u64).map(input).collect();
    check_message!(
        100,
        Input,
        Input {
            events: many.clone()
        }
    );
    check_message!(101, Unseen, Unseen { count: 0 });
    check_message!(102, Unseen, Unseen { count: u32::MAX });
    for (seed, mark) in [(103, 0), (104, 1), (105, 2)] {
        check_message!(
            seed,
            SetMark,
            SetMark {
                ticket: ticket(),
                mark
            }
        );
    }
    check_message!(
        106,
        SetUser,
        SetUser {
            ticket: ticket(),
            name: "jeff"
        }
    );
    check_message!(
        107,
        SetUser,
        SetUser {
            ticket: ticket(),
            name: ""
        }
    );
    let long = "x".repeat(screen::USER_MAX);
    check_message!(
        108,
        SetUser,
        SetUser {
            ticket: ticket(),
            name: &long
        }
    );

    // Requests and events go out with `txid` 0 and their own ordinal.
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    type Encoder<'a> = &'a dyn Fn(&mut [u8]) -> Result<usize, Status>;
    let encoders: [(Encoder<'_>, u32); 4] = [
        (&|b| Attach { screen: 1 }.encode(b), screen::ATTACH),
        (
            &|b| {
                Damage {
                    rects: vec![rect(1)],
                }
                .encode(b)
            },
            screen::DAMAGE,
        ),
        (&|b| Shown.encode(b), screen::SHOWN),
        (&|b| Unseen { count: 3 }.encode(b), screen::UNSEEN),
    ];
    for (encode, ordinal) in encoders {
        let n = encode(&mut buf).unwrap();
        assert!(n >= HEADER_LEN);
        assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(ordinal)));
    }
    // Sizes: 16-byte rects, 18-byte inputs (the input event's 16 and the modifiers).
    let one = Damage {
        rects: vec![rect(1)],
    }
    .encode(&mut buf)
    .unwrap();
    let two = Damage {
        rects: vec![rect(1), rect(2)],
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(two - one, 16);
    let one = Input {
        events: vec![input(1)],
    }
    .encode(&mut buf)
    .unwrap();
    let two = Input {
        events: vec![input(1), input(2)],
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(two - one, 18);
    assert_eq!(Attached::HANDLES, 1);
}

/// What the screen protocol refuses, both ways: screens other than 1–5 and 12; no rectangles
/// or more than 64; no inputs or more than 64, or modifier bits past Super; marks past admin;
/// a user name over 32 bytes or with a control character; a screen whose stride is narrower
/// than its width, that is empty, or whose channel shifts are not 0, 8, 16 or 24 and distinct.
#[test]
fn screen_refuses_what_it_must() {
    use crate::screen::{Attach, Attached, Damage, Input, Rect, ScreenInput, SetMark, SetUser};
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    // Encoding refused, and the same bytes (written with a valid value, then changed) refused
    // by the decoder.
    for screen in [0u8, 6, 11, 13, 255] {
        assert_eq!(Attach { screen }.encode(&mut buf), Err(BAD_MESSAGE));
        let n = Attach { screen: 1 }.encode(&mut buf).unwrap();
        buf[n - 1] = screen;
        assert_eq!(
            Attach::decode(&buf[..n]),
            Err(BAD_MESSAGE),
            "screen {screen}"
        );
    }
    assert_eq!(Damage { rects: vec![] }.encode(&mut buf), Err(BAD_MESSAGE));
    let rect = Rect {
        x: 0,
        y: 0,
        w: 1,
        h: 1,
    };
    assert_eq!(
        Damage {
            rects: vec![rect; 65]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let n = Damage { rects: vec![rect] }.encode(&mut buf).unwrap();
    for count in [0u8, 65, 255] {
        buf[HEADER_LEN] = count;
        assert_eq!(Damage::decode(&buf[..n]), Err(BAD_MESSAGE), "{count} rects");
    }
    let event = ScreenInput {
        time_ns: 1,
        kind: crate::input::KEY,
        code: 0x04,
        value: 1,
        mods: 0,
    };
    assert_eq!(Input { events: vec![] }.encode(&mut buf), Err(BAD_MESSAGE));
    assert_eq!(
        Input {
            events: vec![event; 65]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let bad_mods = ScreenInput { mods: 16, ..event };
    assert_eq!(
        Input {
            events: vec![bad_mods]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let n = Input {
        events: vec![event],
    }
    .encode(&mut buf)
    .unwrap();
    buf[n - 2..n].copy_from_slice(&16u16.to_le_bytes());
    assert_eq!(Input::decode(&buf[..n]), Err(BAD_MESSAGE), "modifier bit 4");
    assert_eq!(
        SetMark {
            ticket: ticket(),
            mark: 3
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let n = SetMark {
        ticket: ticket(),
        mark: 2,
    }
    .encode(&mut buf)
    .unwrap();
    buf[n - 1] = 3;
    assert_eq!(SetMark::decode(&buf[..n]), Err(BAD_MESSAGE), "mark 3");
    let long = "x".repeat(33);
    for name in [long.as_str(), "je\nff", "\u{1b}[31m", "a\u{7f}"] {
        assert_eq!(
            SetUser {
                ticket: ticket(),
                name
            }
            .encode(&mut buf),
            Err(BAD_MESSAGE),
            "{name:?}"
        );
    }
    let n = SetUser {
        ticket: ticket(),
        name: "jeff",
    }
    .encode(&mut buf)
    .unwrap();
    buf[n - 1] = b'\n';
    assert_eq!(SetUser::decode(&buf[..n]), Err(BAD_MESSAGE), "a newline");
    let good = Attached {
        width: 1280,
        height: 770,
        stride: 1280,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
        ticket: ticket(),
    };
    for bad in [
        Attached {
            stride: 1279,
            ..good
        },
        Attached { width: 0, ..good },
        Attached { height: 0, ..good },
        Attached {
            red_shift: 8,
            ..good
        },
        Attached {
            blue_shift: 4,
            ..good
        },
        Attached {
            green_shift: 32,
            ..good
        },
    ] {
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "{bad:?}");
        // The good encoding with the bad fields written in.
        let n = good.encode(&mut buf).unwrap();
        buf[HEADER_LEN..HEADER_LEN + 4].copy_from_slice(&bad.width.to_le_bytes());
        buf[HEADER_LEN + 4..HEADER_LEN + 8].copy_from_slice(&bad.height.to_le_bytes());
        buf[HEADER_LEN + 8..HEADER_LEN + 12].copy_from_slice(&bad.stride.to_le_bytes());
        buf[HEADER_LEN + 12] = bad.red_shift;
        buf[HEADER_LEN + 13] = bad.green_shift;
        buf[HEADER_LEN + 14] = bad.blue_shift;
        assert_eq!(Attached::decode(&buf[..n]), Err(BAD_MESSAGE), "{bad:?}");
    }
    // A reply that is a bare status header is not an `Attached`.
    let mut b = [0u8; HEADER_LEN];
    Header::new(crate::screen::ATTACH)
        .reply(crate::BUSY)
        .encode(&mut b)
        .unwrap();
    assert_eq!(Attached::decode(&b), Err(BAD_MESSAGE));
}

/// The terminal protocol (plan 7c Task 5, consoles spec §12.2): every message round-trips and
/// gets [`check`]'s truncations and 10 000 seeded inputs; the ordinals are the plan's;
/// requests and events go out with `txid` 0.
#[test]
fn term_round_trips() {
    use crate::term::{
        self, AttachConsole, CurrentModes, Event, GetModes, GetSize, JobOpened, Modes, OpenInput,
        OpenJob, Resized, SetForeground, SetModes, Size,
    };
    assert_eq!(
        [
            term::OPEN_JOB,
            term::SET_FOREGROUND,
            term::GET_SIZE,
            term::RESIZED,
            term::EVENT,
            term::SET_MODES,
            term::GET_MODES,
            term::OPEN_INPUT,
            term::BORROW,
            term::CONNECT_AGAIN,
            term::OPEN_SUBSESSION,
            term::ATTACH_CONSOLE
        ],
        [
            0x900, 0x901, 0x902, 0x903, 0x904, 0x910, 0x911, 0x912, 0x913, 0x914, 0x915, 0x920
        ]
    );
    assert_eq!(
        [term::EVENT_INTERRUPT, term::EVENT_SUSPEND, term::EVENT_QUIT],
        [1, 2, 3]
    );
    for (seed, console) in [(110, 1), (111, 5)] {
        check_message!(
            seed,
            AttachConsole,
            AttachConsole {
                console,
                ticket: ticket()
            }
        );
    }
    check_message!(112, OpenJob, OpenJob);
    check_message!(113, JobOpened, JobOpened { job: 1 });
    check_message!(114, JobOpened, JobOpened { job: u32::MAX });
    check_message!(115, SetForeground, SetForeground { job: 0 });
    check_message!(116, SetForeground, SetForeground { job: 7 });
    check_message!(117, GetSize, GetSize);
    let size = Size {
        cols: 211,
        rows: 66,
        width: 1899,
        height: 1122,
    };
    check_message!(118, Size, size);
    check_message!(119, Resized, Resized(size));
    for (seed, kind) in [(120, 1), (121, 2), (122, 3)] {
        check_message!(seed, Event, Event { kind });
    }
    for (seed, modes) in [
        (123, Modes::COOKED),
        (124, Modes::RAW),
        (
            125,
            Modes {
                canonical: true,
                echo: false,
                keys_as_events: false,
                map_newline: true,
            },
        ),
    ] {
        check_message!(seed, SetModes, SetModes { modes });
        check_message!(seed + 10, CurrentModes, CurrentModes { modes });
    }
    check_message!(140, GetModes, GetModes);
    check_message!(141, OpenInput, OpenInput);
    assert_eq!(AttachConsole::HANDLES, 1);
    assert_eq!(JobOpened::HANDLES, 4);
    assert_eq!(OpenInput::REPLY_HANDLES, 1);

    let mut buf = vec![0u8; MSG_MAX_BYTES];
    type Encoder<'a> = &'a dyn Fn(&mut [u8]) -> Result<usize, Status>;
    let encoders: [(Encoder<'_>, u32); 7] = [
        (&|b| OpenJob.encode(b), term::OPEN_JOB),
        (
            &|b| SetForeground { job: 2 }.encode(b),
            term::SET_FOREGROUND,
        ),
        (&|b| GetSize.encode(b), term::GET_SIZE),
        (&|b| Resized(size).encode(b), term::RESIZED),
        (&|b| Event { kind: 1 }.encode(b), term::EVENT),
        (
            &|b| SetModes { modes: Modes::RAW }.encode(b),
            term::SET_MODES,
        ),
        (
            &|b| {
                AttachConsole {
                    console: 2,
                    ticket: ticket(),
                }
                .encode(b)
            },
            term::ATTACH_CONSOLE,
        ),
    ];
    for (encode, ordinal) in encoders {
        let n = encode(&mut buf).unwrap();
        assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(ordinal)));
    }
    // Sizes: the modes are four bytes, the size twelve.
    assert_eq!(
        SetModes { modes: Modes::RAW }.encode(&mut buf),
        Ok(HEADER_LEN + 4)
    );
    assert_eq!(size.encode(&mut buf), Ok(HEADER_LEN + 12));
}

/// `ConnectJob` (plan 7e Task 3): another connection to a job the session has, so that every
/// program of a pipeline holds its own (a channel end cannot be duplicated). It round-trips,
/// gets [`check`]'s truncations and 10 000 seeded inputs, is ordinal 0x905, and refuses job 0
/// both ways; its reply is a bare status header with one handle.
#[test]
fn term_connect_job() {
    use crate::term::{self, ConnectJob};
    assert_eq!(term::CONNECT_JOB, 0x905);
    check_message!(142, ConnectJob, ConnectJob { job: 1 });
    check_message!(143, ConnectJob, ConnectJob { job: u32::MAX });
    assert_eq!(ConnectJob::REPLY_HANDLES, 1);
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    assert_eq!(ConnectJob { job: 0 }.encode(&mut buf), Err(BAD_MESSAGE));
    let n = ConnectJob { job: 3 }.encode(&mut buf).unwrap();
    assert_eq!(n, HEADER_LEN + 4);
    assert_eq!(
        Header::decode(&buf[..n]),
        Ok(Header::new(term::CONNECT_JOB))
    );
    buf[HEADER_LEN..n].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(ConnectJob::decode(&buf[..n]), Err(BAD_MESSAGE));
}

/// `ConnectAgain` (phase 7.5b spec §5.1): another connection to the job its connection is to,
/// for a child whose stream is the console's. A bare header of ordinal 0x914 that round-trips
/// and gets [`check`]'s truncations and 10 000 seeded inputs; its reply is a bare status header
/// with one handle.
#[test]
fn connect_again_round_trips() {
    use crate::term::{self, ConnectAgain};
    assert_eq!(term::CONNECT_AGAIN, 0x914);
    check_message!(144, ConnectAgain, ConnectAgain);
    assert_eq!(ConnectAgain::REPLY_HANDLES, 1);
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    assert_eq!(ConnectAgain.encode(&mut buf), Ok(HEADER_LEN));
    assert_eq!(
        Header::decode(&buf[..HEADER_LEN]),
        Ok(Header::new(term::CONNECT_AGAIN))
    );
    // No body: a byte more is refused, and so is another request's header.
    assert_eq!(
        ConnectAgain::decode(&buf[..HEADER_LEN + 1]),
        Err(BAD_MESSAGE)
    );
    let n = crate::term::OpenSubsession.encode(&mut buf).unwrap();
    assert_eq!(ConnectAgain::decode(&buf[..n]), Err(BAD_MESSAGE));
}

/// `OpenSubsession` (phase 7.5b spec §5.5): a sub-session of the job its connection is to, for
/// a shell inside a shell. A bare header of ordinal 0x915 that round-trips and gets
/// [`check`]'s truncations and 10 000 seeded inputs; its reply is a bare status header with
/// one handle, the sub-session's session connection.
#[test]
fn open_subsession_round_trips() {
    use crate::term::{self, OpenSubsession};
    assert_eq!(term::OPEN_SUBSESSION, 0x915);
    check_message!(145, OpenSubsession, OpenSubsession);
    assert_eq!(OpenSubsession::REPLY_HANDLES, 1);
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    assert_eq!(OpenSubsession.encode(&mut buf), Ok(HEADER_LEN));
    assert_eq!(
        Header::decode(&buf[..HEADER_LEN]),
        Ok(Header::new(term::OPEN_SUBSESSION))
    );
    assert_eq!(
        OpenSubsession::decode(&buf[..HEADER_LEN + 1]),
        Err(BAD_MESSAGE)
    );
    let n = crate::term::ConnectAgain.encode(&mut buf).unwrap();
    assert_eq!(OpenSubsession::decode(&buf[..n]), Err(BAD_MESSAGE));
}

/// `TakeInput` (phase 7.6 spec §5.5.1, ruling 76-D28): the job's current key-input stream, the
/// new one Ctrl+D made if one waits. A bare header of ordinal 0x916 that round-trips and gets
/// [`check`]'s truncations and 10 000 seeded inputs; its reply is a bare status header with
/// one handle, the stream's read end.
#[test]
fn take_input_round_trips() {
    use crate::term::{self, TakeInput};
    assert_eq!(term::TAKE_INPUT, 0x916);
    check_message!(146, TakeInput, TakeInput);
    assert_eq!(TakeInput::REPLY_HANDLES, 1);
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    assert_eq!(TakeInput.encode(&mut buf), Ok(HEADER_LEN));
    assert_eq!(
        Header::decode(&buf[..HEADER_LEN]),
        Ok(Header::new(term::TAKE_INPUT))
    );
    assert_eq!(TakeInput::decode(&buf[..HEADER_LEN + 1]), Err(BAD_MESSAGE));
    let n = crate::term::OpenInput.encode(&mut buf).unwrap();
    assert_eq!(TakeInput::decode(&buf[..n]), Err(BAD_MESSAGE));
}

/// What the terminal protocol refuses, both ways: consoles other than 1–5 (the log screen
/// hands no session over), job 0 in `JobOpened`, event kinds other than 1–3, and booleans
/// other than 0 and 1.
#[test]
fn term_refuses_what_it_must() {
    use crate::term::{AttachConsole, Event, JobOpened, Modes, SetModes};
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    for console in [0u8, 6, 12, 255] {
        let bad = AttachConsole {
            console,
            ticket: ticket(),
        };
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "console {console}");
        let n = AttachConsole {
            console: 1,
            ticket: ticket(),
        }
        .encode(&mut buf)
        .unwrap();
        buf[HEADER_LEN] = console;
        assert_eq!(
            AttachConsole::decode(&buf[..n]),
            Err(BAD_MESSAGE),
            "console {console}"
        );
    }
    assert_eq!(JobOpened { job: 0 }.encode(&mut buf), Err(BAD_MESSAGE));
    let n = JobOpened { job: 1 }.encode(&mut buf).unwrap();
    buf[HEADER_LEN] = 0;
    assert_eq!(JobOpened::decode(&buf[..n]), Err(BAD_MESSAGE), "job 0");
    for kind in [0u8, 4, 255] {
        assert_eq!(Event { kind }.encode(&mut buf), Err(BAD_MESSAGE));
        let n = Event { kind: 1 }.encode(&mut buf).unwrap();
        buf[n - 1] = kind;
        assert_eq!(Event::decode(&buf[..n]), Err(BAD_MESSAGE), "kind {kind}");
    }
    let n = SetModes {
        modes: Modes::COOKED,
    }
    .encode(&mut buf)
    .unwrap();
    for at in HEADER_LEN..n {
        let mut bad = buf[..n].to_vec();
        bad[at] = 2;
        assert_eq!(SetModes::decode(&bad), Err(BAD_MESSAGE), "byte {at}");
    }
}

/// The log protocol (plan 7c Task 6): `READ` and `PANIC_REPORT` and their replies get
/// [`check`]'s truncations and 10 000 seeded inputs; the ordinals are the plan's.
#[test]
fn log_round_trips() {
    use crate::log::{self, PanicReport, PanicReportReply, Read, ReadReply};
    use sumi_abi::{LOG_INFO, LOG_WARN, LogRecordView};
    assert_eq!([log::READ, log::PANIC_REPORT], [0xF00, 0xF01]);
    assert_eq!(log::RECORDS_MAX, 60 * 1024);
    for (seed, from_seq, max_bytes) in [(150, 0, 0), (151, 17, 4096), (152, u64::MAX, u32::MAX)] {
        check_message!(
            seed,
            Read,
            Read {
                from_seq,
                max_bytes
            }
        );
    }
    // Records as the kernel writes them: whole, in order.
    let mut records = vec![0u8; 4096];
    let mut at = 0;
    for (seq, level, tag, text) in [(7, LOG_INFO, "devd", "ready"), (8, LOG_WARN, "apps", "x")] {
        at += LogRecordView {
            seq,
            time_ns: 843_002_000_000,
            pid: 4,
            app: 1,
            level,
            tag,
            text,
        }
        .encode(&mut records[at..])
        .unwrap();
    }
    records.truncate(at);
    check_message!(
        153,
        ReadReply,
        ReadReply {
            next_seq: 9,
            records: &records
        }
    );
    check_message!(
        154,
        ReadReply,
        ReadReply {
            next_seq: 3,
            records: b""
        }
    );
    check_message!(155, PanicReport, PanicReport);
    check_message!(156, PanicReportReply, PanicReportReply { text: "" });
    check_message!(
        157,
        PanicReportReply,
        PanicReportReply {
            text: "PANIC at kernel\nline two\n"
        }
    );
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    // What the encoders and decoders refuse: bytes that are not whole records, records over
    // the limit, a report over the kernel's longest, text that is not UTF-8.
    assert_eq!(
        ReadReply {
            next_seq: 1,
            records: &records[..records.len() - 8]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let big = vec![0u8; log::RECORDS_MAX + 8];
    assert_eq!(
        ReadReply {
            next_seq: 1,
            records: &big
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let long = "x".repeat(sumi_abi::PANIC_REPORT_MAX + 1);
    assert_eq!(
        PanicReportReply { text: &long }.encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let n = PanicReportReply { text: "ab" }.encode(&mut buf).unwrap();
    buf[n - 1] = 0xFF;
    assert_eq!(PanicReportReply::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = ReadReply {
        next_seq: 9,
        records: &records,
    }
    .encode(&mut buf)
    .unwrap();
    // The first record's text length wrong: the records no longer parse whole.
    let mut bad = buf[..n].to_vec();
    bad[HEADER_LEN + 8 + 4 + 34] ^= 0x7F;
    assert_eq!(ReadReply::decode(&bad), Err(BAD_MESSAGE));
}

/// Borrowing the whole screen (plan 7c Task 7, consoles spec §9): `BORROW` on a job connection
/// and on a screen connection, `TAKE_BACK`, and the control channel's messages round-trip and
/// get [`check`]'s truncations and 10 000 seeded inputs; the ordinals are the plan's (the
/// control channel's as ruling H3 places them).
#[test]
fn borrow_round_trips() {
    use crate::screen::{
        self, Borrow, Borrowed, Lost, Present, Presented, Rect, Regained, SetPalette, TakeBack,
    };
    use crate::term::{self, Borrow as TermBorrow, Borrowed as TermBorrowed};
    assert_eq!(
        [
            screen::PRESENT,
            screen::PRESENTED,
            screen::LOST,
            screen::REGAINED,
            screen::SET_PALETTE
        ],
        [0x830, 0x831, 0x832, 0x833, 0x834]
    );
    assert_eq!(
        (
            screen::FORMAT_32,
            screen::FORMAT_8,
            screen::ASPECT_SQUARE,
            screen::ASPECT_4_3
        ),
        (32, 8, 0, 1)
    );
    assert_eq!((screen::PALETTE_BYTES, screen::BUFFERS), (768, 2));
    let small = Borrow {
        width: 320,
        height: 200,
        format: screen::FORMAT_32,
        aspect: screen::ASPECT_SQUARE,
    };
    let native = Borrow {
        width: 0,
        height: 0,
        format: screen::FORMAT_8,
        aspect: screen::ASPECT_4_3,
    };
    check_message!(160, Borrow, small);
    check_message!(161, Borrow, native);
    let got = Borrowed {
        width: 320,
        height: 200,
        stride: 320,
        scale_x: 6,
        scale_y: 6,
    };
    check_message!(162, Borrowed, got);
    check_message!(163, TakeBack, TakeBack);
    check_message!(164, TermBorrow, TermBorrow(small));
    check_message!(165, TermBorrowed, TermBorrowed(got));
    check_message!(
        166,
        Present,
        Present {
            buffer: 0,
            rects: vec![]
        }
    );
    let rects: Vec<Rect> = (0..screen::MAX_RECTS as u32)
        .map(|i| Rect {
            x: i,
            y: i,
            w: 320 - i,
            h: 1,
        })
        .collect();
    check_message!(167, Present, Present { buffer: 1, rects });
    check_message!(168, Presented, Presented);
    check_message!(169, Lost, Lost);
    check_message!(170, Regained, Regained);
    let rgb: [u8; screen::PALETTE_BYTES] = core::array::from_fn(|i| (i * 7) as u8);
    check_message!(171, SetPalette, SetPalette { rgb });
    assert_eq!(
        (Borrow::HANDLES, Borrowed::HANDLES),
        (1, 4),
        "a quota; buffers A and B, the input and control channels"
    );
    // Each kind of message goes out with its own ordinal.
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    type Encoder<'a> = &'a dyn Fn(&mut [u8]) -> Result<usize, Status>;
    let encoders: [(Encoder<'_>, u32); 8] = [
        (&|b| small.encode(b), screen::BORROW),
        (&|b| term::Borrow(small).encode(b), term::BORROW),
        (&|b| TakeBack.encode(b), screen::TAKE_BACK),
        (
            &|b| {
                Present {
                    buffer: 0,
                    rects: vec![],
                }
                .encode(b)
            },
            screen::PRESENT,
        ),
        (&|b| Presented.encode(b), screen::PRESENTED),
        (&|b| Lost.encode(b), screen::LOST),
        (&|b| Regained.encode(b), screen::REGAINED),
        (&|b| SetPalette { rgb }.encode(b), screen::SET_PALETTE),
    ];
    for (encode, ordinal) in encoders {
        let n = encode(&mut buf).unwrap();
        assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(ordinal)));
    }
    // The body: two sizes and two bytes; the reply five sizes; the palette 768 bytes.
    assert_eq!(small.encode(&mut buf), Ok(HEADER_LEN + 10));
    assert_eq!(got.encode(&mut buf), Ok(HEADER_LEN + 20));
    assert_eq!(SetPalette { rgb }.encode(&mut buf), Ok(HEADER_LEN + 768));
}

/// What borrowing refuses, both ways: a format other than 32 or 8, an aspect other than square
/// or 4:3, one of the sizes 0 and not the other; a reply with an empty picture, a stride
/// narrower than its width or a scale of 0; a buffer other than A (0) or B (1), more than 64
/// rectangles.
#[test]
fn borrow_refuses_what_it_must() {
    use crate::screen::{Borrow, Borrowed, Present, Rect};
    use crate::term;
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let good = Borrow {
        width: 320,
        height: 200,
        format: 32,
        aspect: 0,
    };
    for bad in [
        Borrow { format: 24, ..good },
        Borrow { format: 0, ..good },
        Borrow { aspect: 2, ..good },
        Borrow { width: 0, ..good },
        Borrow { height: 0, ..good },
    ] {
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "{bad:?}");
        assert_eq!(
            term::Borrow(bad).encode(&mut buf),
            Err(BAD_MESSAGE),
            "{bad:?}"
        );
        for n in [
            good.encode(&mut buf).unwrap(),
            term::Borrow(good).encode(&mut buf).unwrap(),
        ] {
            buf[HEADER_LEN..HEADER_LEN + 4].copy_from_slice(&bad.width.to_le_bytes());
            buf[HEADER_LEN + 4..HEADER_LEN + 8].copy_from_slice(&bad.height.to_le_bytes());
            buf[HEADER_LEN + 8] = bad.format;
            buf[HEADER_LEN + 9] = bad.aspect;
            assert_eq!(Borrow::decode(&buf[..n]).ok(), None, "{bad:?}");
            assert_eq!(term::Borrow::decode(&buf[..n]).ok(), None, "{bad:?}");
        }
    }
    let got = Borrowed {
        width: 320,
        height: 200,
        stride: 320,
        scale_x: 6,
        scale_y: 6,
    };
    for bad in [
        Borrowed { width: 0, ..got },
        Borrowed { height: 0, ..got },
        Borrowed { stride: 319, ..got },
        Borrowed { scale_x: 0, ..got },
        Borrowed { scale_y: 0, ..got },
    ] {
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "{bad:?}");
        let n = got.encode(&mut buf).unwrap();
        for (i, v) in [bad.width, bad.height, bad.stride, bad.scale_x, bad.scale_y]
            .into_iter()
            .enumerate()
        {
            buf[HEADER_LEN + 4 * i..HEADER_LEN + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        assert_eq!(Borrowed::decode(&buf[..n]), Err(BAD_MESSAGE), "{bad:?}");
    }
    let rect = Rect {
        x: 0,
        y: 0,
        w: 1,
        h: 1,
    };
    assert_eq!(
        Present {
            buffer: 2,
            rects: vec![]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        Present {
            buffer: 0,
            rects: vec![rect; 65]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let n = Present {
        buffer: 0,
        rects: vec![rect],
    }
    .encode(&mut buf)
    .unwrap();
    let mut bad = buf[..n].to_vec();
    bad[HEADER_LEN] = 2;
    assert_eq!(Present::decode(&bad), Err(BAD_MESSAGE), "buffer 2");
    for count in [2u8, 65, 255] {
        let mut bad = buf[..n].to_vec();
        bad[HEADER_LEN + 1] = count;
        assert_eq!(Present::decode(&bad), Err(BAD_MESSAGE), "{count} rects");
    }
}

/// Task 2 review M1: the messages that carry a password never show it through `Debug` (a
/// `{:?}` in a log line would leak it).
#[test]
fn accounts_debug_hides_passwords() {
    use crate::accounts::{ChangeOwn, SetPassword, Verify};
    let secret = b"sumi-test-password";
    let shown = [
        format!(
            "{:?}",
            Verify {
                name: "test",
                password: secret
            }
        ),
        format!(
            "{:?}",
            ChangeOwn {
                old: secret,
                new: secret
            }
        ),
        format!(
            "{:?}",
            SetPassword {
                name: "test",
                new: secret
            }
        ),
    ];
    let bytes = format!("{:?}", &secret[..]);
    for s in shown {
        assert!(
            !s.contains("sumi-test-password") && !s.contains(&bytes),
            "{s}"
        );
    }
}

/// Phase 7.6 (ruling 76-C8, K1): `ADD_USER` is answered by the `UserReply` of the user as
/// `accountd` stored it (the uid and gid it picked), so the tool can print the uid. No other
/// admin request is answered by a user.
#[test]
fn add_user_answers_a_user_reply() {
    use crate::accounts::*;
    let user = User {
        name: "bob",
        uid: 1003,
        gid: 1003,
        full_name: "Bob",
        home: "/home/bob",
        shell: "/bin/fude",
    };
    check(
        320,
        |b| UserReply { user }.encode(ADD_USER, b),
        |b| UserReply::decode(b).map(|r| r.user == user),
    );
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let n = UserReply { user }.encode(ADD_USER, &mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]).unwrap().ordinal, ADD_USER);
    for ordinal in [REMOVE_USER, SET_GROUPS, SET_PASSWORD, VERIFY, CHANGE_OWN] {
        assert_eq!(
            UserReply { user }.encode(ordinal, &mut buf),
            Err(BAD_MESSAGE),
            "{ordinal:#x}"
        );
    }
}

/// The accounts protocol (plan 7d Task 2): every message round-trips, refuses every
/// truncation and a trailing byte, and survives 10 000 random inputs; the ordinals are the
/// plan's.
#[test]
fn accounts_messages() {
    use crate::accounts::*;
    assert_eq!(
        [LOOKUP_NAME, LOOKUP_UID, GROUPS_OF, GROUP, ME],
        [0xB00, 0xB01, 0xB02, 0xB03, 0xB04]
    );
    assert_eq!([VERIFY, CHANGE_OWN], [0xB10, 0xB11]);
    assert_eq!(
        [ADD_USER, REMOVE_USER, SET_GROUPS, SET_PASSWORD],
        [0xB20, 0xB21, 0xB22, 0xB23]
    );
    let user = User {
        name: "test",
        uid: 1000,
        gid: 1000,
        full_name: "Test User",
        home: "/home/test",
        shell: "/bin/fude",
    };
    check_message!(300, LookupName, LookupName { name: "test" });
    check_message!(301, LookupUid, LookupUid { uid: u32::MAX });
    check_message!(302, Me, Me);
    for (seed, ordinal) in [(303, LOOKUP_NAME), (304, LOOKUP_UID), (305, ME)] {
        check(
            seed,
            |b| UserReply { user }.encode(ordinal, b),
            |b| UserReply::decode(b).map(|r| r.user == user),
        );
    }
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    assert_eq!(
        UserReply { user }.encode(GROUP, &mut buf),
        Err(BAD_MESSAGE),
        "not a user's reply"
    );
    check_message!(306, GroupsOf, GroupsOf { uid: 1000 });
    check_message!(
        307,
        GroupsReply,
        GroupsReply {
            gids: vec![1000, 10]
        }
    );
    check_message!(
        308,
        GroupsReply,
        GroupsReply {
            gids: vec![7; MAX_GROUPS]
        }
    );
    check_message!(
        309,
        GetGroup,
        GetGroup {
            key: GroupKey::Gid(10)
        }
    );
    check_message!(
        310,
        GetGroup,
        GetGroup {
            key: GroupKey::Name("admin")
        }
    );
    check_message!(
        311,
        GroupReply,
        GroupReply {
            name: "admin",
            gid: 10,
            members: vec!["test", "jeff"],
        }
    );
    check_message!(
        312,
        Verify,
        Verify {
            name: "test",
            password: b"sumi-test-password",
        }
    );
    // A password of any bytes, at its longest.
    let any = [0xFFu8; PASSWORD_MAX];
    check_message!(
        313,
        Verify,
        Verify {
            name: "test",
            password: &any,
        }
    );
    check_message!(
        314,
        VerifyReply,
        VerifyReply {
            user,
            groups: vec![1000, 10],
        }
    );
    check_message!(
        315,
        ChangeOwn,
        ChangeOwn {
            old: b"old",
            new: &any,
        }
    );
    check_message!(316, AddUser, AddUser { user });
    check_message!(317, RemoveUser, RemoveUser { name: "guest" });
    check_message!(
        318,
        SetGroups,
        SetGroups {
            name: "guest",
            groups: vec!["admin", "guest"],
        }
    );
    check_message!(
        319,
        SetPassword,
        SetPassword {
            name: "root",
            new: b"",
        }
    );
    // What the decoders refuse, the encoders refuse.
    let long = [0u8; PASSWORD_MAX + 1];
    assert_eq!(
        Verify {
            name: "test",
            password: &long
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let name = "n".repeat(NAME_LEN_MAX + 1);
    assert_eq!(
        LookupName { name: &name }.encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        GroupsReply {
            gids: vec![0; MAX_GROUPS + 1]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        SetGroups {
            name: "a",
            groups: vec!["g"; MAX_GROUPS + 1]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        GroupReply {
            name: "g",
            gid: 1,
            members: vec!["m"; MEMBERS_MAX + 1]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    // A group key of another kind, and a count past the limit, do not decode.
    let n = GetGroup {
        key: GroupKey::Gid(1),
    }
    .encode(&mut buf)
    .unwrap();
    let mut bad = buf[..n].to_vec();
    bad[HEADER_LEN] = 2;
    assert_eq!(GetGroup::decode(&bad), Err(BAD_MESSAGE));
    let n = GroupsReply { gids: vec![] }.encode(&mut buf).unwrap();
    let mut bad = buf[..n].to_vec();
    bad[HEADER_LEN] = (MAX_GROUPS + 1) as u8;
    bad.extend(std::iter::repeat_n(0u8, 4 * (MAX_GROUPS + 1)));
    assert_eq!(GroupsReply::decode(&bad), Err(BAD_MESSAGE));
}

/// The sessions protocol (plan 7d Task 4): `SESSION_OF` and its reply round-trip with
/// [`check`]'s truncations and 10 000 seeded inputs; a reply names a console 1–5 and a session
/// numbered from 1, and anything else is refused both ways.
#[test]
fn sessions_messages() {
    use crate::sessions::{SESSION_OF, SessionOf, SessionReply};
    assert_eq!(SESSION_OF, 0xD00);
    check_message!(900, SessionOf, SessionOf { app: 0 });
    check_message!(901, SessionOf, SessionOf { app: u64::MAX });
    for (seed, console, session) in [(902, 1, 1), (903, 5, u32::MAX), (904, 6, 9)] {
        check_message!(
            seed,
            SessionReply,
            SessionReply {
                console,
                ticket: ticket(),
                uid: 1000,
                session,
            }
        );
    }
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let good = SessionReply {
        console: 2,
        ticket: ticket(),
        uid: 1000,
        session: 1,
    };
    let unbound = SessionReply {
        console: 6,
        ticket: [0; 16],
        ..good
    };
    assert_eq!(unbound.encode(&mut buf), Err(BAD_MESSAGE));
    for console in [0u8, 7, 12, 255] {
        let bad = SessionReply { console, ..good };
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "console {console}");
        let n = good.encode(&mut buf).unwrap();
        buf[HEADER_LEN] = console;
        assert_eq!(
            SessionReply::decode(&buf[..n]),
            Err(BAD_MESSAGE),
            "console {console}"
        );
    }
    let bad = SessionReply { session: 0, ..good };
    assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "session 0");
    // Both go out as `SESSION_OF`, `txid` 0.
    let n = SessionOf { app: 7 }.encode(&mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(SESSION_OF)));
    assert_eq!(n, HEADER_LEN + 8);
    let n = good.encode(&mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(SESSION_OF)));
    assert_eq!(n, HEADER_LEN + 1 + 16 + 4 + 4);
}

/// `SESSIONS_OF_UID` (phase 7.6 spec §5.2 step 3): `privd` asks how many sessions a user has
/// before it removes the user; both messages round-trip as `SESSIONS_OF_UID`.
#[test]
fn sessions_of_uid_round_trips() {
    use crate::sessions::{SESSIONS_OF_UID, SessionsCount, SessionsOfUid};
    assert_eq!(SESSIONS_OF_UID, 0xD01);
    check_message!(904, SessionsOfUid, SessionsOfUid { uid: 1003 });
    check_message!(905, SessionsOfUid, SessionsOfUid { uid: u32::MAX });
    check_message!(906, SessionsCount, SessionsCount { count: 0 });
    check_message!(907, SessionsCount, SessionsCount { count: 5 });
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let n = SessionsOfUid { uid: 1003 }.encode(&mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(SESSIONS_OF_UID)));
    assert_eq!(n, HEADER_LEN + 4);
    let n = SessionsCount { count: 2 }.encode(&mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(SESSIONS_OF_UID)));
    assert_eq!(
        SessionsCount::decode(&buf[..n]),
        Ok(SessionsCount { count: 2 })
    );
}

/// Fix round 1 of phase 7.6 Task 2b (review I3): `END_SESSIONS_OF_UID`, which `privd` sends
/// after removing a user, round-trips and is a message of its own.
#[test]
fn end_sessions_of_uid_round_trips() {
    use crate::sessions::{END_SESSIONS_OF_UID, EndSessionsOfUid, SESSIONS_OF_UID, SessionsOfUid};
    assert_eq!(END_SESSIONS_OF_UID, 0xD02);
    check_message!(908, EndSessionsOfUid, EndSessionsOfUid { uid: 1003 });
    check_message!(909, EndSessionsOfUid, EndSessionsOfUid { uid: u32::MAX });
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let n = EndSessionsOfUid { uid: 1003 }.encode(&mut buf).unwrap();
    assert_eq!(
        Header::decode(&buf[..n]),
        Ok(Header::new(END_SESSIONS_OF_UID))
    );
    assert_eq!(n, HEADER_LEN + 4);
    // Not the count's: the two are never taken for each other.
    assert!(SessionsOfUid::decode(&buf[..n]).is_err());
    let n = SessionsOfUid { uid: 1003 }.encode(&mut buf).unwrap();
    assert!(EndSessionsOfUid::decode(&buf[..n]).is_err());
    assert_ne!(END_SESSIONS_OF_UID, SESSIONS_OF_UID);
}

/// The installation state on `accountd`'s storage connection (KuraFS 6M-3): the ordinals
/// follow `RECONCILE`, every state round-trips both ways with the reply's fixed length, and
/// any other state byte, a non-boolean or a trailing byte is refused.
#[test]
fn install_state_round_trips() {
    use crate::homes::{INSTALL_STATE, InstallState, Installation, PROVISION, RECONCILE};
    assert_eq!(
        (RECONCILE, INSTALL_STATE, PROVISION),
        (0x1002, 0x1003, 0x1004)
    );
    let mut seed = 930;
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    for installation in [
        Installation::Fresh,
        Installation::Unprovisioned,
        Installation::Provisioned,
    ] {
        for writable in [false, true] {
            let m = InstallState {
                installation,
                writable,
            };
            check_message!(seed, InstallState, m);
            seed += 1;
            assert_eq!(m.encode(&mut buf), Ok(InstallState::LEN));
        }
    }
    let n = InstallState {
        installation: Installation::Fresh,
        writable: true,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(&buf[HEADER_LEN..n], &[1, 1]);
    for (at, value) in [(HEADER_LEN, 0), (HEADER_LEN, 4), (HEADER_LEN + 1, 2)] {
        let mut bad = buf[..n].to_vec();
        bad[at] = value;
        assert_eq!(InstallState::decode(&bad), Err(BAD_MESSAGE), "{at} {value}");
    }
    let mut long = buf[..n].to_vec();
    long.push(0);
    assert!(InstallState::decode(&long).is_err());
    assert!(InstallState::decode(&buf[..n - 1]).is_err());
}

/// KuraFS 6M-3b's setup connection: `SETUP_STATE` and its three answers and
/// `CREATE_FIRST_ADMIN` round-trip; another state byte, a trailing byte, a long name or
/// password is refused both ways, and `Debug` never shows the password.
#[test]
fn setup_round_trips() {
    use crate::accounts::{
        CREATE_FIRST_ADMIN, CreateFirstAdmin, NAME_LEN_MAX, PASSWORD_MAX, SET_PASSWORD,
        SETUP_STATE, Setup, SetupReply, SetupState,
    };
    assert_eq!(
        (SET_PASSWORD, SETUP_STATE, CREATE_FIRST_ADMIN),
        (0xB23, 0xB30, 0xB31)
    );
    check_message!(940, SetupState, SetupState);
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    for (seed, setup) in [
        (941, Setup::Needed),
        (942, Setup::Creating),
        (943, Setup::Established),
    ] {
        check_message!(seed, SetupReply, SetupReply { setup });
    }
    let n = SetupReply {
        setup: Setup::Needed,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!((n, buf[HEADER_LEN]), (HEADER_LEN + 1, 1));
    for value in [0, 4] {
        let mut bad = buf[..n].to_vec();
        bad[HEADER_LEN] = value;
        assert_eq!(SetupReply::decode(&bad), Err(BAD_MESSAGE), "{value}");
    }
    let mut long = buf[..n].to_vec();
    long.push(0);
    assert!(SetupReply::decode(&long).is_err());
    let m = CreateFirstAdmin {
        name: "carol",
        full_name: "Carol Example",
        password: b"a secret",
    };
    check_message!(944, CreateFirstAdmin, m);
    assert!(!format!("{m:?}").contains("secret"));
    let too_long = [0u8; PASSWORD_MAX + 1];
    let name = "n".repeat(NAME_LEN_MAX + 1);
    for bad in [
        CreateFirstAdmin {
            password: &too_long,
            ..m
        },
        CreateFirstAdmin { name: &name, ..m },
    ] {
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE));
    }
    // The decoder refuses them too: the longest fields encoded, then one byte more in each
    // (its length bumped to match).
    let longest_name = "n".repeat(NAME_LEN_MAX);
    let longest = [7u8; PASSWORD_MAX];
    let edge = CreateFirstAdmin {
        name: &longest_name,
        full_name: "",
        password: &longest,
    };
    let n = edge.encode(&mut buf).unwrap();
    assert_eq!(CreateFirstAdmin::decode(&buf[..n]), Ok(edge));
    let mut long_name = buf[..n].to_vec();
    long_name[HEADER_LEN] += 1;
    long_name.insert(HEADER_LEN + 1, b'n');
    assert_eq!(CreateFirstAdmin::decode(&long_name), Err(BAD_MESSAGE));
    let at = HEADER_LEN + 1 + NAME_LEN_MAX + 1;
    let mut long_password = buf[..n].to_vec();
    long_password[at..at + 4].copy_from_slice(&(PASSWORD_MAX as u32 + 1).to_le_bytes());
    long_password.push(7);
    assert_eq!(CreateFirstAdmin::decode(&long_password), Err(BAD_MESSAGE));
}

/// The homes protocol (phase 7.6 spec §5.2, `/admin/homes`): both messages round-trip with
/// `again` and `recursive` both ways; a name that is no single component (`/` in it, `.`,
/// `..`, empty, too long, a control character) is refused both ways.
#[test]
fn homes_round_trip() {
    use crate::homes::{self, MAKE_HOME, MakeHome, REMOVE_HOME, RemoveHome};
    assert_eq!((MAKE_HOME, REMOVE_HOME), (0x1000, 0x1001));
    let mut seed = 910;
    for again in [false, true] {
        let m = MakeHome {
            name: "bob",
            uid: 1003,
            gid: 1003,
            again,
        };
        check_message!(seed, MakeHome, m);
        seed += 1;
    }
    for recursive in [false, true] {
        let m = RemoveHome {
            name: "bob",
            uid: 1003,
            recursive,
        };
        check_message!(seed, RemoveHome, m);
        seed += 1;
    }
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let longest = "b".repeat(homes::NAME_MAX);
    let n = MakeHome {
        name: &longest,
        uid: 1,
        gid: 1,
        again: false,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(MakeHome::decode(&buf[..n]).unwrap().name, longest);
    let too_long = "b".repeat(homes::NAME_MAX + 1);
    for bad in [
        "../root", "a/b", "/bob", "bob/", ".", "..", "", "b\x1bb", &too_long,
    ] {
        let make = MakeHome {
            name: bad,
            uid: 1003,
            gid: 1003,
            again: false,
        };
        assert_eq!(make.encode(&mut buf), Err(BAD_MESSAGE), "{bad:?}");
        let remove = RemoveHome {
            name: bad,
            uid: 1003,
            recursive: true,
        };
        assert_eq!(remove.encode(&mut buf), Err(BAD_MESSAGE), "{bad:?}");
    }
    // Decoded too: `a/b` put in place of `bob` by hand (same length).
    let n = RemoveHome {
        name: "bob",
        uid: 1003,
        recursive: false,
    }
    .encode(&mut buf)
    .unwrap();
    buf[HEADER_LEN + 1..HEADER_LEN + 4].copy_from_slice(b"a/b");
    assert_eq!(RemoveHome::decode(&buf[..n]), Err(BAD_MESSAGE));
    // A boolean is 0 or 1.
    let n = MakeHome {
        name: "bob",
        uid: 1003,
        gid: 1003,
        again: true,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(buf[n - 1], 1);
    buf[n - 1] = 2;
    assert_eq!(MakeHome::decode(&buf[..n]), Err(BAD_MESSAGE));
    // Both are bare-status requests of their own ordinals.
    let n = RemoveHome {
        name: "bob",
        uid: 1003,
        recursive: true,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(REMOVE_HOME)));
}

/// `term::Reticket` (ruling K20): a console attached again tells `/admin/login` its old and new
/// screen tickets; consoles other than 1–5 are refused both ways.
#[test]
fn reticket_messages() {
    use crate::term::{self, Reticket};
    assert_eq!(term::RETICKET, 0x921);
    let mut new = ticket();
    new[0] ^= 0xFF;
    for (seed, console) in [(904, 1), (905, 5)] {
        check_message!(
            seed,
            Reticket,
            Reticket {
                console,
                old: ticket(),
                new,
            }
        );
    }
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let good = Reticket {
        console: 3,
        old: ticket(),
        new,
    };
    for console in [0u8, 6, 12, 255] {
        let bad = Reticket { console, ..good };
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "console {console}");
        let n = good.encode(&mut buf).unwrap();
        buf[HEADER_LEN] = console;
        assert_eq!(
            Reticket::decode(&buf[..n]),
            Err(BAD_MESSAGE),
            "console {console}"
        );
    }
    let n = good.encode(&mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(term::RETICKET)));
    assert_eq!(n, HEADER_LEN + 1 + 32);
}

/// The privilege protocol (plan 7d Task 5, consoles spec §16.5): `REQUEST` and `RUN_AS_ROOT`
/// and the latter's reply round-trip and get [`check`]'s truncations and 10 000 seeded inputs;
/// what the decoder refuses the encoder refuses too.
#[test]
fn privilege_messages() {
    use crate::privilege::{
        ACTION_MAX, REQUEST, RUN_AS_ROOT, Request, RunAsRoot, RunAsRootReply, STARTUP_MAX,
        TARGET_MAX,
    };
    assert_eq!((REQUEST, RUN_AS_ROOT), (0xC00, 0xC01));
    assert_eq!((ACTION_MAX, TARGET_MAX), (64, 256));
    assert_eq!(RunAsRoot::HANDLES, 6);
    assert_eq!(RunAsRootReply::HANDLES, 2);
    let long_target = "t".repeat(TARGET_MAX);
    let long_action = "a".repeat(ACTION_MAX);
    for (seed, action, target) in [
        (1000, "devices.restart", "i8042"),
        (1001, "accounts.change", ""),
        (1002, long_action.as_str(), long_target.as_str()),
    ] {
        check_message!(seed, Request, Request { action, target });
    }
    let startup = startup_bytes(&startup_example()).unwrap();
    check_message!(
        1003,
        RunAsRoot,
        RunAsRoot {
            path: "devctl",
            startup: &startup,
        }
    );
    check_message!(
        1004,
        RunAsRoot,
        RunAsRoot {
            path: "/bin/devctl",
            startup: &[],
        }
    );
    check_message!(1005, RunAsRootReply, RunAsRootReply { pid: 77 });
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    // Refused both ways: an empty or bad action, a target too long or with a control
    // character, an empty path or one with a NUL, start-up bytes past their bound.
    let too_long = "a".repeat(ACTION_MAX + 1);
    for action in ["", "Devices", "a b", "a/b", too_long.as_str()] {
        let bad = Request { action, target: "" };
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "{action:?}");
    }
    let target_too_long = "t".repeat(TARGET_MAX + 1);
    for target in [target_too_long.as_str(), "a\nb", "\u{7f}"] {
        let bad = Request {
            action: "x",
            target,
        };
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "{target:?}");
    }
    let n = Request {
        action: "devices.restart",
        target: "i8042",
    }
    .encode(&mut buf)
    .unwrap();
    // The action's first byte, made upper case.
    buf[HEADER_LEN + 1] = b'D';
    assert_eq!(Request::decode(&buf[..n]), Err(BAD_MESSAGE));
    let big = vec![0u8; STARTUP_MAX + 1];
    for (path, startup) in [("", &[][..]), ("a\0b", &[][..]), ("x", &big[..])] {
        let bad = RunAsRoot { path, startup };
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "{path:?}");
    }
    let n = RunAsRoot {
        path: "devctl",
        startup: &[],
    }
    .encode(&mut buf)
    .unwrap();
    // An empty path, written over the length.
    buf[HEADER_LEN..HEADER_LEN + 2].copy_from_slice(&0u16.to_le_bytes());
    assert!(RunAsRoot::decode(&buf[..n]).is_err());
    // Requests go out as their ordinal, `txid` 0.
    let n = RunAsRootReply { pid: 1 }.encode(&mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(RUN_AS_ROOT)));
    assert_eq!(n, HEADER_LEN + 8);
}

/// `net.sockets` (phase 11 milestone 4, plan decision 5): a valid action name, asked with an
/// empty target like `processes.list`; its `REQUEST` round-trips.
#[test]
fn net_sockets_is_an_action() {
    use crate::privilege::{NET_SOCKETS, REQUEST, Request, valid_action};
    assert_eq!(NET_SOCKETS, "net.sockets");
    assert!(valid_action(NET_SOCKETS));
    let mut buf = [0u8; 128];
    let req = Request {
        action: NET_SOCKETS,
        target: "",
    };
    let n = req.encode(&mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(REQUEST)));
    assert_eq!(Request::decode(&buf[..n]), Ok(req));
}

/// `processes.list`'s answer (phase 7.6 Task 4c, spec §5.4): `ProcessesPart` round-trips with
/// no entries and with two (`ProcessInfo` images back to back, ordinal `PROCESSES`, 0xC02);
/// a part whose bytes are not a whole number of entries, or more than one message holds, is
/// `BAD_MESSAGE` both ways; the entries read back as the values written.
#[test]
fn processes_part_round_trips() {
    use crate::privilege::{PROCESSES, PROCESSES_LIST, PROCESSES_PER_PART, ProcessesPart};
    use sumi_abi::ProcessInfo;
    assert_eq!(PROCESSES, 0xC02);
    assert_eq!(PROCESSES_LIST, "processes.list");
    const SIZE: usize = size_of::<ProcessInfo>();
    let mut a = ProcessInfo::EMPTY;
    a.pid = 2;
    a.cpu_ns = 110_000_000;
    a.resident_pages = 256;
    a.name_len = 4;
    a.name[..4].copy_from_slice(b"init");
    let mut b = ProcessInfo::EMPTY;
    b.pid = 41;
    b.uid = 1000;
    b.gid = 1000;
    b.threads = 3;
    b.name_len = 4;
    b.name[..4].copy_from_slice(b"fude");
    b.cmdline_len = 4;
    b.cmdline[..4].copy_from_slice(b"fude");
    let two: Vec<u8> = [a, b].iter().flat_map(ProcessInfo::to_bytes).collect();
    check_message!(
        1100,
        ProcessesPart,
        ProcessesPart {
            last: true,
            entries: &[],
        }
    );
    check_message!(
        1101,
        ProcessesPart,
        ProcessesPart {
            last: false,
            entries: &two,
        }
    );
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let n = ProcessesPart {
        last: true,
        entries: &two,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(PROCESSES)));
    let part = ProcessesPart::decode(&buf[..n]).unwrap();
    assert_eq!(part.infos().collect::<Vec<_>>(), [a, b]);
    // As many entries as one message holds, and not one more.
    let full = vec![0u8; PROCESSES_PER_PART * SIZE];
    let n = ProcessesPart {
        last: true,
        entries: &full,
    }
    .encode(&mut buf)
    .unwrap();
    assert!(n <= MSG_MAX_BYTES);
    let over = vec![0u8; (PROCESSES_PER_PART + 1) * SIZE];
    let mut big = vec![0u8; 2 * MSG_MAX_BYTES];
    for entries in [&two[..SIZE + 1], &two[..SIZE - 1], &over[..]] {
        let bad = ProcessesPart {
            last: true,
            entries,
        };
        assert_eq!(bad.encode(&mut big), Err(BAD_MESSAGE), "{}", entries.len());
    }
    // A part one byte short of whole entries, written over the length, is refused read.
    let n = ProcessesPart {
        last: true,
        entries: &two,
    }
    .encode(&mut buf)
    .unwrap();
    let short = u32::try_from(two.len() - 1).unwrap();
    buf[HEADER_LEN + 1..HEADER_LEN + 5].copy_from_slice(&short.to_le_bytes());
    assert_eq!(ProcessesPart::decode(&buf[..n - 1]), Err(BAD_MESSAGE));
}

/// The admin box's prompt (plan 7d Task 5, ruling K6: `PROMPT` at 0x838, inside the screen
/// protocol's range, past the borrow control channel's 0x830–0x834): the request and its
/// answer round-trip with [`check`]; what the box draws has no control characters; a
/// cancelled answer carries no password.
#[test]
fn prompt_messages() {
    use crate::screen::{
        ANSWER_CANCELLED, ANSWER_PASSWORD, PROGRAM_MAX, PROMPT, PROMPT_ACTION_MAX, Prompt,
        PromptReply, USER_MAX,
    };
    assert_eq!(PROMPT, 0x838);
    assert_eq!((ANSWER_CANCELLED, ANSWER_PASSWORD), (0, 1));
    assert_eq!((PROGRAM_MAX, USER_MAX, PROMPT_ACTION_MAX), (64, 32, 672));
    let program = "p".repeat(PROGRAM_MAX);
    let action = "a".repeat(PROMPT_ACTION_MAX);
    let user = "u".repeat(USER_MAX);
    for (seed, t, program, user, action) in [
        (
            1010,
            ticket(),
            "session 1",
            "test",
            "restart the driver i8042",
        ),
        (
            1011,
            [0u8; 16],
            program.as_str(),
            user.as_str(),
            action.as_str(),
        ),
        (1012, ticket(), "", "", ""),
    ] {
        check_message!(
            seed,
            Prompt,
            Prompt {
                ticket: t,
                program,
                user,
                action,
            }
        );
    }
    let password = vec![0xFFu8; crate::accounts::PASSWORD_MAX];
    for (seed, answer, password) in [
        (1013, ANSWER_PASSWORD, &b"sumi"[..]),
        (1014, ANSWER_PASSWORD, &password[..]),
        (1015, ANSWER_PASSWORD, &[][..]),
        (1016, ANSWER_CANCELLED, &[][..]),
    ] {
        check_message!(seed, PromptReply, PromptReply { answer, password });
    }
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let good = Prompt {
        ticket: ticket(),
        program: "session 1",
        user: "test",
        action: "run devctl as root",
    };
    let long_program = "p".repeat(PROGRAM_MAX + 1);
    for bad in [
        Prompt {
            program: &long_program,
            ..good
        },
        Prompt {
            user: "a\u{1b}[2J",
            ..good
        },
        Prompt {
            action: "x\ny",
            ..good
        },
    ] {
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "{bad:?}");
    }
    let too_long = vec![0u8; crate::accounts::PASSWORD_MAX + 1];
    for bad in [
        PromptReply {
            answer: 2,
            password: &[],
        },
        PromptReply {
            answer: ANSWER_CANCELLED,
            password: b"x",
        },
        PromptReply {
            answer: ANSWER_PASSWORD,
            password: &too_long,
        },
    ] {
        assert_eq!(bad.encode(&mut buf), Err(BAD_MESSAGE), "{bad:?}");
    }
    let n = PromptReply {
        answer: ANSWER_PASSWORD,
        password: b"",
    }
    .encode(&mut buf)
    .unwrap();
    buf[HEADER_LEN] = 7;
    assert_eq!(PromptReply::decode(&buf[..n]), Err(BAD_MESSAGE));
    let n = good.encode(&mut buf).unwrap();
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(PROMPT)));
    // A password's `Debug` shows only its length.
    let shown = format!(
        "{:?}",
        PromptReply {
            answer: ANSWER_PASSWORD,
            password: b"secret"
        }
    );
    assert!(!shown.contains("secret") && shown.contains('6'), "{shown}");
}

/// The storage protocol (phase 10 stage 3, Task 11): `OpenStorage { name }` round-trips for
/// names of `[a-z0-9-]{1,32}`, carries one handle (the new node connection's server end), and
/// is a bare-status request of its own ordinal. Any other name (`/` in it, upper case, a dot,
/// empty, too long) is `BAD_MESSAGE` both ways.
#[test]
fn open_storage_round_trips() {
    use crate::storage::{self, OPEN_STORAGE, OpenStorage};
    assert_eq!(OPEN_STORAGE, 0x1100);
    assert_eq!(OpenStorage::HANDLES, 1);
    let longest = "a".repeat(storage::NAME_MAX);
    for (seed, name) in [
        (1200, "accountd"),
        (1201, "x"),
        (1202, "a-0"),
        (1203, &*longest),
    ] {
        check_message!(seed, OpenStorage, OpenStorage { name });
    }
    assert_eq!(storage::NAME_MAX, 32);
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let too_long = "a".repeat(storage::NAME_MAX + 1);
    for bad in [
        "a/b", "/a", "a/", "Acc", "a.b", ".", "..", "", "a b", "a_b", &too_long,
    ] {
        assert_eq!(
            OpenStorage { name: bad }.encode(&mut buf),
            Err(BAD_MESSAGE),
            "{bad:?}"
        );
    }
    // Decoded too: `a/b` put in place of `abc` by hand (same length).
    let n = OpenStorage { name: "abc" }.encode(&mut buf).unwrap();
    assert_eq!(n, HEADER_LEN + 1 + 3);
    assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(OPEN_STORAGE)));
    buf[HEADER_LEN + 1..n].copy_from_slice(b"a/b");
    assert_eq!(OpenStorage::decode(&buf[..n]), Err(BAD_MESSAGE));
    buf[HEADER_LEN + 1..n].copy_from_slice(b"aBc");
    assert_eq!(OpenStorage::decode(&buf[..n]), Err(BAD_MESSAGE));
}

/// The shutdown wire formats (shutdown phase Task 3): `power::{Schedule, Cancel}`,
/// `lifecycle::Stop`, `screen::{Notice, Broadcast}` round-trip; a message over its limit, not
/// UTF-8, or with an unknown `Stop`/`Notice` action or kind is `BAD_MESSAGE` (`Schedule` takes any action and delay).
#[test]
fn shutdown_messages_round_trip() {
    use crate::lifecycle::{self, Stop};
    use crate::power::{self, Cancel, Schedule};
    use crate::screen::{self, Broadcast, Notice};
    assert_eq!(power::SCHEDULE, 0x1900);
    assert_eq!(power::CANCEL, 0x1901);
    assert_eq!(lifecycle::STOP, 0x1910);
    assert_eq!(screen::NOTICE, 0x860);
    assert_eq!(screen::BROADCAST, 0x861);
    assert_eq!(power::MESSAGE_MAX, 200);
    assert_eq!(power::DELAY_MAX_S, 604_800);
    let long = "a".repeat(power::MESSAGE_MAX);
    for (seed, action, delay_s, message) in [
        (1300, power::ACTION_POWER_OFF, 0, ""),
        (1301, power::ACTION_REBOOT, 900, "maintenance"),
        (1302, power::ACTION_POWER_OFF, power::DELAY_MAX_S, &*long),
    ] {
        check_message!(
            seed,
            Schedule,
            Schedule {
                action,
                delay_s,
                message
            }
        );
    }
    check_message!(1303, Cancel, Cancel { message: "oops" });
    check_message!(1304, Cancel, Cancel { message: "" });
    for (seed, reason) in [
        (1305, power::ACTION_POWER_OFF),
        (1306, power::ACTION_REBOOT),
    ] {
        check_message!(seed, Stop, Stop { reason });
    }
    for (seed, kind) in [
        (1307, screen::NOTICE_SCHEDULED),
        (1308, screen::NOTICE_REMINDER),
        (1309, screen::NOTICE_CANCELLED),
        (1310, screen::NOTICE_GOING_DOWN),
    ] {
        check_message!(
            seed,
            Notice,
            Notice {
                kind,
                action: power::ACTION_REBOOT,
                deadline_ns: 900_000_000_000,
                message: "bye"
            }
        );
    }
    let text = "x".repeat(screen::BROADCAST_MAX);
    check_message!(1311, Broadcast, Broadcast { text: &text });
    check_message!(1312, Broadcast, Broadcast { text: "" });

    let mut buf = vec![0u8; MSG_MAX_BYTES];
    // Over the limit: refused both ways.
    let over = "a".repeat(power::MESSAGE_MAX + 1);
    assert_eq!(
        Schedule {
            action: 1,
            delay_s: 1,
            message: &over
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(Cancel { message: &over }.encode(&mut buf), Err(BAD_MESSAGE));
    let over = "a".repeat(screen::BROADCAST_MAX + 1);
    assert_eq!(Broadcast { text: &over }.encode(&mut buf), Err(BAD_MESSAGE));
    // A hand-built over-limit Schedule: 201 bytes in a one-byte length.
    let n = Schedule {
        action: 1,
        delay_s: 1,
        message: &long,
    }
    .encode(&mut buf)
    .unwrap();
    let mut wire = buf[..n].to_vec();
    wire[HEADER_LEN + 5] = 201;
    wire.push(b'a');
    assert_eq!(Schedule::decode(&wire), Err(BAD_MESSAGE));
    // A Broadcast of 513 bytes by hand.
    let n = Broadcast { text: "x" }.encode(&mut buf).unwrap();
    let mut wire = buf[..HEADER_LEN].to_vec();
    wire.extend_from_slice(&513u16.to_le_bytes());
    wire.extend(core::iter::repeat_n(b'x', 513));
    assert!(n > HEADER_LEN);
    assert_eq!(Broadcast::decode(&wire), Err(BAD_MESSAGE));
    // Not UTF-8.
    let n = Schedule {
        action: 1,
        delay_s: 1,
        message: "ab",
    }
    .encode(&mut buf)
    .unwrap();
    buf[n - 1] = 0xff;
    assert_eq!(Schedule::decode(&buf[..n]), Err(BAD_MESSAGE));
    // Any action byte and any delay round-trip: the receiver refuses them as Invalid.
    for (seed, action, delay_s) in [
        (1313, 0, 1),
        (1314, 3, 1),
        (1315, 1, power::DELAY_MAX_S + 1),
    ] {
        check_message!(
            seed,
            Schedule,
            Schedule {
                action,
                delay_s,
                message: ""
            }
        );
    }
    assert_eq!(Stop { reason: 0 }.encode(&mut buf), Err(BAD_MESSAGE));
    for kind in [0, 5] {
        assert_eq!(
            Notice {
                kind,
                action: 1,
                deadline_ns: 0,
                message: ""
            }
            .encode(&mut buf),
            Err(BAD_MESSAGE)
        );
    }
}

/// Phase 11 milestone 1: the frame protocol on `/dev/net0`.
#[test]
fn netdev_messages_round_trip() {
    use crate::netdev::{
        self, AttachPool, Frame, GetInfo, Info, Link, MAX_BATCH, PostRx, Received, Sent, Transmit,
    };
    assert_eq!(
        [
            netdev::GET_INFO,
            netdev::ATTACH_POOL,
            netdev::POST_RX,
            netdev::TRANSMIT,
            netdev::RECEIVED,
            netdev::SENT,
            netdev::LINK
        ],
        [0x1600, 0x1601, 0x1602, 0x1603, 0x1610, 0x1611, 0x1612]
    );
    assert_eq!(MAX_BATCH, 64);
    assert_eq!(netdev::NODE, "net");
    check_message!(1600, GetInfo, GetInfo);
    check_message!(
        1601,
        Info,
        Info {
            mac: [0x52, 0x54, 0, 0x12, 0x34, 0x56],
            mtu: 1500,
            link_up: true,
            rx_frames: 7,
            tx_frames: u64::MAX,
            rx_dropped: 1,
        }
    );
    check_message!(
        1602,
        AttachPool,
        AttachPool {
            slot_size: 2048,
            slots: 16
        }
    );
    assert_eq!(AttachPool::HANDLES, 1);
    let slots: Vec<u32> = (0..MAX_BATCH as u32).collect();
    let frames: Vec<Frame> = (0..MAX_BATCH as u32)
        .map(|slot| Frame {
            slot,
            len: 60 + slot as u16,
        })
        .collect();
    for (seed, n) in [(1603, 1), (1604, MAX_BATCH)] {
        check_message!(
            seed,
            PostRx,
            PostRx {
                slots: slots[..n].to_vec()
            }
        );
        check_message!(
            seed + 10,
            Transmit,
            Transmit {
                frames: frames[..n].to_vec()
            }
        );
        check_message!(
            seed + 20,
            Received,
            Received {
                frames: frames[..n].to_vec()
            }
        );
        check_message!(
            seed + 30,
            Sent,
            Sent {
                slots: slots[..n].to_vec()
            }
        );
    }
    check_message!(1640, Link, Link { up: false });
    check_message!(1641, Link, Link { up: true });
}

/// A list is 1 to `MAX_BATCH` entries: an empty or longer one is refused by the encoder, and a
/// count outside that range by the decoder; a frame's length is not range-checked here (the
/// driver checks it against its slot).
#[test]
fn netdev_lists_are_bounded() {
    use crate::netdev::{Frame, MAX_BATCH, PostRx, Received, Sent, Transmit};
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let slots: Vec<u32> = (0..=MAX_BATCH as u32).collect();
    let frames: Vec<Frame> = slots.iter().map(|&slot| Frame { slot, len: 0 }).collect();
    assert_eq!(PostRx { slots: vec![] }.encode(&mut buf), Err(BAD_MESSAGE));
    assert_eq!(
        PostRx {
            slots: slots.clone()
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(Sent { slots: vec![] }.encode(&mut buf), Err(BAD_MESSAGE));
    assert_eq!(
        Transmit { frames: vec![] }.encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        Received {
            frames: frames.clone()
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    // A hand-made PostRx claiming 65 slots (and carrying them) is refused by the decoder, as
    // is one claiming 0.
    let n = PostRx {
        slots: slots[..MAX_BATCH].to_vec(),
    }
    .encode(&mut buf)
    .unwrap();
    let mut long = buf[..n].to_vec();
    long[HEADER_LEN] = (MAX_BATCH + 1) as u8;
    long.extend_from_slice(&64u32.to_le_bytes());
    assert_eq!(PostRx::decode(&long), Err(BAD_MESSAGE));
    let mut zero = buf[..HEADER_LEN + 1].to_vec();
    zero[HEADER_LEN] = 0;
    assert_eq!(PostRx::decode(&zero), Err(BAD_MESSAGE));
    // The same for every list message, encoders and decoders alike: 0 and 65 entries refused.
    let encodings: [(&str, Vec<u8>, usize); 4] = [
        ("PostRx", {
            let n = PostRx { slots: slots[..MAX_BATCH].to_vec() }.encode(&mut buf).unwrap();
            buf[..n].to_vec()
        }, 4),
        ("Sent", {
            let n = Sent { slots: slots[..MAX_BATCH].to_vec() }.encode(&mut buf).unwrap();
            buf[..n].to_vec()
        }, 4),
        ("Transmit", {
            let n = Transmit { frames: frames[..MAX_BATCH].to_vec() }.encode(&mut buf).unwrap();
            buf[..n].to_vec()
        }, 6),
        ("Received", {
            let n = Received { frames: frames[..MAX_BATCH].to_vec() }.encode(&mut buf).unwrap();
            buf[..n].to_vec()
        }, 6),
    ];
    for (name, full, entry) in encodings {
        let decode = |bytes: &[u8]| match name {
            "PostRx" => PostRx::decode(bytes).map(|_| ()),
            "Sent" => Sent::decode(bytes).map(|_| ()),
            "Transmit" => Transmit::decode(bytes).map(|_| ()),
            _ => Received::decode(bytes).map(|_| ()),
        };
        assert_eq!(decode(&full), Ok(()), "{name}");
        let mut long = full.clone();
        long[HEADER_LEN] = (MAX_BATCH + 1) as u8;
        long.extend(std::iter::repeat_n(0u8, entry));
        assert_eq!(decode(&long), Err(BAD_MESSAGE), "{name}: 65");
        let mut zero = full[..HEADER_LEN + 1].to_vec();
        zero[HEADER_LEN] = 0;
        assert_eq!(decode(&zero), Err(BAD_MESSAGE), "{name}: 0");
    }
    assert_eq!(Sent { slots: slots.clone() }.encode(&mut buf), Err(BAD_MESSAGE));
    assert_eq!(PostRx { slots: vec![] }.encode(&mut buf), Err(BAD_MESSAGE));
    assert_eq!(Received { frames: vec![] }.encode(&mut buf), Err(BAD_MESSAGE));
    assert_eq!(Transmit { frames: frames.clone() }.encode(&mut buf), Err(BAD_MESSAGE));
    // Any length round-trips.
    let n = Transmit {
        frames: vec![Frame {
            slot: 3,
            len: u16::MAX,
        }],
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(
        Transmit::decode(&buf[..n]).unwrap().frames,
        vec![Frame {
            slot: 3,
            len: u16::MAX
        }]
    );
}

/// Phase 11 milestone 2: the socket protocol on `/svc/net` and `/admin/net`.
#[test]
fn net_round_trips() {
    use crate::net::{
        self, Accept, Accepted, Action, Bind, Configure, Connect, Connected, Echo, EchoReply,
        ErrKind, Error, GetStatus, Grant, Iface, Kind, Listen, LocalAddr, LocalAddrReply, Opt,
        PeerAddr, PeerAddrReply, Proto, Received, SendTo, SetOption, Setting, Shutdown, Socket,
        SocketList, SocketRow, Sockets, StatusReply,
    };
    use crate::net::FileState;
    assert_eq!(net::NODE, "net");
    assert_eq!(net::ADMIN_NODE, "admin");
    assert_eq!(
        [
            net::SOCKET,
            net::STATUS,
            net::CONNECT,
            net::BIND,
            net::LISTEN,
            net::ACCEPT,
            net::SEND_TO,
            net::ECHO,
            net::LOCAL_ADDR,
            net::PEER_ADDR,
            net::SET_OPTION,
            net::SHUTDOWN,
        ],
        [
            0x1700, 0x1701, 0x1710, 0x1711, 0x1712, 0x1713, 0x1714, 0x1715, 0x1716, 0x1717, 0x1718,
            0x1719
        ]
    );
    assert_eq!(
        [
            net::RECEIVED,
            net::ECHO_REPLY,
            net::ERROR,
            net::CONNECTED,
            net::GRANT,
            net::CONFIGURE,
            net::SOCKETS
        ],
        [0x1740, 0x1741, 0x1742, 0x1743, 0x1780, 0x1781, 0x1782]
    );
    assert_eq!(
        (
            net::MAX_IFACES,
            net::IFACE_NAME_MAX,
            net::MAX_DNS,
            net::MAX_PREFIX,
            net::MAX_BACKLOG,
            net::MAX_DATAGRAM,
            net::MAX_ECHO_PAYLOAD,
            net::MAX_SOCKETS
        ),
        (4, 15, 3, 32, 32, 65507, 1472, 512)
    );
    assert_eq!((net::SHUT_READ, net::SHUT_WRITE, net::SHUT_BOTH), (1, 2, 3));
    assert_eq!(
        (
            Socket::HANDLES,
            Connect::HANDLES_TCP,
            Bind::MAX_HANDLES,
            Bind::REPLY_HANDLES,
            Accept::HANDLES,
            Grant::REPLY_HANDLES
        ),
        (1, 2, 1, 1, 3, 1)
    );
    let addr = [10, 0, 2, 15];
    for (seed, kind) in [
        (1700, Kind::TcpStream),
        (1701, Kind::TcpListener),
        (1702, Kind::Udp),
        (1703, Kind::Echo),
    ] {
        check_message!(seed, Socket, Socket { kind });
    }
    check_message!(1704, GetStatus, GetStatus);
    let full = Iface {
        name: "n".repeat(net::IFACE_NAME_MAX),
        mac: [0x52, 0x54, 0, 0x12, 0x34, 0x56],
        up: true,
        addr: Some((addr, 32)),
        gateway: Some([10, 0, 2, 2]),
        dns: vec![[10, 0, 2, 3], [1, 1, 1, 1], [8, 8, 8, 8]],
        dhcp: true,
        lease_s: 86_400,
        rx_frames: u64::MAX,
        tx_frames: 7,
        rx_dropped: 1,
        driver_restarts: u32::MAX,
    };
    let bare = Iface {
        name: "lo".into(),
        mac: [0; 6],
        up: false,
        addr: None,
        gateway: None,
        dns: vec![],
        dhcp: false,
        lease_s: 0,
        rx_frames: 0,
        tx_frames: 0,
        rx_dropped: 0,
        driver_restarts: 0,
    };
    check_message!(
        1705,
        StatusReply,
        StatusReply {
            interfaces: vec![],
            file: FileState::Same,
            answer_ping: true
        }
    );
    check_message!(
        1706,
        StatusReply,
        StatusReply {
            interfaces: vec![bare.clone()],
            file: FileState::Differs,
            answer_ping: false
        }
    );
    check_message!(
        1707,
        StatusReply,
        StatusReply {
            interfaces: vec![bare.clone(), full.clone(), full.clone(), full.clone()],
            file: FileState::Missing,
            answer_ping: true
        }
    );
    check_message!(
        1708,
        StatusReply,
        StatusReply {
            interfaces: vec![Iface {
                addr: Some(([127, 0, 0, 1], 8)),
                gateway: None,
                dns: vec![[9, 9, 9, 9]],
                ..bare.clone()
            }],
            file: FileState::Refused { line: 7 },
            answer_ping: true
        }
    );
    check_message!(1710, Connect, Connect { addr, port: 80 });
    check_message!(
        1711,
        Bind,
        Bind {
            addr: [0; 4],
            port: u16::MAX
        }
    );
    check_message!(1712, Listen, Listen { backlog: 1 });
    check_message!(
        1713,
        Listen,
        Listen {
            backlog: net::MAX_BACKLOG
        }
    );
    check_message!(1714, Accept, Accept);
    check_message!(1715, Accepted, Accepted { addr, port: 49152 });
    check_message!(
        1716,
        SendTo,
        SendTo {
            addr,
            port: 53,
            bytes: vec![]
        }
    );
    check_message!(
        1717,
        SendTo,
        SendTo {
            addr,
            port: 53,
            bytes: vec![0x5A; net::MAX_DATAGRAM]
        }
    );
    check_message!(
        1718,
        Echo,
        Echo {
            addr,
            id: 1,
            seq: 2,
            payload: vec![]
        }
    );
    check_message!(
        1719,
        Echo,
        Echo {
            addr,
            id: u16::MAX,
            seq: 0,
            payload: vec![7; net::MAX_ECHO_PAYLOAD]
        }
    );
    check_message!(1720, LocalAddr, LocalAddr);
    check_message!(1721, PeerAddr, PeerAddr);
    check_message!(1722, LocalAddrReply, LocalAddrReply { addr, port: 1 });
    check_message!(1723, PeerAddrReply, PeerAddrReply { addr, port: 2 });
    for (seed, option) in [
        (1724, Opt::NoDelay),
        (1725, Opt::KeepAliveS),
        (1726, Opt::Ttl),
        (1727, Opt::RecvBuffer),
        (1728, Opt::SendBuffer),
    ] {
        check_message!(
            seed,
            SetOption,
            SetOption {
                option,
                value: u32::MAX
            }
        );
    }
    for how in [net::SHUT_READ, net::SHUT_WRITE, net::SHUT_BOTH] {
        check_message!(1729 + u64::from(how), Shutdown, Shutdown { how });
    }
    check_message!(
        1740,
        Received,
        Received {
            addr,
            port: 53,
            bytes: vec![]
        }
    );
    check_message!(
        1741,
        Received,
        Received {
            addr,
            port: 53,
            bytes: vec![0xA5; net::MAX_DATAGRAM]
        }
    );
    check_message!(
        1742,
        EchoReply,
        EchoReply {
            addr,
            id: 1,
            seq: 2,
            payload: vec![],
            rtt_us: 0
        }
    );
    check_message!(
        1743,
        EchoReply,
        EchoReply {
            addr,
            id: 1,
            seq: 2,
            payload: vec![3; net::MAX_ECHO_PAYLOAD],
            rtt_us: u32::MAX
        }
    );
    for (seed, kind) in [
        (1744, ErrKind::Reset),
        (1745, ErrKind::Refused),
        (1746, ErrKind::TimedOut),
        (1747, ErrKind::Unreachable),
    ] {
        check_message!(seed, Error, Error { kind });
    }
    check_message!(1748, Connected, Connected);
    for (seed, action) in [
        (
            1780,
            Action::Listen {
                proto: Proto::Tcp,
                port: 8080,
            },
        ),
        (
            1781,
            Action::Listen {
                proto: Proto::Udp,
                port: 53,
            },
        ),
        (
            1782,
            Action::Configure {
                iface: "net0".into(),
            },
        ),
        (
            1783,
            Action::Configure {
                iface: "n".repeat(net::IFACE_NAME_MAX),
            },
        ),
    ] {
        check_message!(
            seed,
            Grant,
            Grant {
                action,
                app: u64::MAX
            }
        );
    }
    for (seed, setting) in [
        (1784, Setting::Dhcp),
        (1785, Setting::Up),
        (1786, Setting::Down),
        (
            1787,
            Setting::Static {
                addr,
                prefix: 24,
                gateway: None,
                dns: vec![],
            },
        ),
        (
            1788,
            Setting::Static {
                addr,
                prefix: net::MAX_PREFIX,
                gateway: Some([10, 0, 2, 2]),
                dns: vec![[10, 0, 2, 3], [1, 1, 1, 1], [8, 8, 8, 8]],
            },
        ),
    ] {
        check_message!(
            seed,
            Configure,
            Configure {
                iface: "net0".into(),
                setting
            }
        );
    }
    check_message!(1789, Sockets, Sockets);
    check_message!(1790, SocketList, SocketList { sockets: vec![] });
    let rows: Vec<SocketRow> = (0..net::MAX_SOCKETS)
        .map(|i| SocketRow {
            app: i as u64,
            kind: [Kind::TcpStream, Kind::TcpListener, Kind::Udp, Kind::Echo][i % 4],
            local: ([127, 0, 0, 1], i as u16),
            peer: if i % 2 == 0 { None } else { Some((addr, 80)) },
            state: i as u8,
        })
        .collect();
    check_message!(
        1791,
        SocketList,
        SocketList {
            sockets: rows[..3].to_vec()
        }
    );
    check_message!(1792, SocketList, SocketList { sockets: rows });
}

/// A message of `ordinal` with `body` after its header, made by hand.
fn net_raw(ordinal: u32, body: &[u8]) -> Vec<u8> {
    let mut msg = vec![0u8; HEADER_LEN];
    Header::new(ordinal).encode(&mut msg).unwrap();
    msg.extend_from_slice(body);
    msg
}

/// `enc` with the one-byte-length string at `at` replaced by `new`.
fn net_set_str8(enc: &[u8], at: usize, new: &[u8]) -> Vec<u8> {
    let old = usize::from(enc[at]);
    let mut out = enc[..at].to_vec();
    out.push(new.len() as u8);
    out.extend_from_slice(new);
    out.extend_from_slice(&enc[at + 1 + old..]);
    out
}

/// `enc` with the one-byte count at `at` raised by one and `extra` bytes inserted after it.
fn net_grow_count(enc: &[u8], at: usize, expect: u8, extra: usize) -> Vec<u8> {
    assert_eq!(enc[at], expect, "the count is where the test expects it");
    let mut out = enc[..=at].to_vec();
    out[at] += 1;
    out.extend(std::iter::repeat_n(1u8, extra));
    out.extend_from_slice(&enc[at + 1..]);
    out
}

/// `enc` with the four-byte length at `at` raised by one and a byte inserted after it.
fn net_grow_blob(enc: &[u8], at: usize, expect: usize) -> Vec<u8> {
    let len = u32::from_le_bytes(enc[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!(len, expect, "the length is where the test expects it");
    let mut out = enc[..at].to_vec();
    out.extend_from_slice(&(len as u32 + 1).to_le_bytes());
    out.push(0);
    out.extend_from_slice(&enc[at + 4..]);
    out
}

/// `std::net` shows `netd` the start handles of these names alone.
#[test]
fn listen_grant_names_are_told_from_others() {
    use crate::net::is_listen_grant_name;
    for name in [
        "net_listen",
        "net_listen:1",
        "net_listen:7",
        "net_listen:12",
    ] {
        assert!(is_listen_grant_name(name.as_bytes()), "{name}");
    }
    for name in [
        "",
        "net",
        "net_liste",
        "net_listen:",
        "net_listen:x",
        "net_listen:1x",
        "net_listen: 1",
        "net_listen:-1",
        "net_listen:1:2",
        "net_listener",
        "net_listen1",
        "NET_LISTEN",
        "my:net_listen",
        "net_configure",
        "ns",
        "job",
    ] {
        assert!(!is_listen_grant_name(name.as_bytes()), "{name}");
    }
}

/// Every bound and every closed set of values is refused by the decoder and, where a value of
/// the Rust type can break it, by the encoder: what encodes decodes.
#[test]
fn net_bounds_are_enforced() {
    use crate::net::{
        self, Action, Configure, Echo, EchoReply, Error, Grant, Iface, Kind, Listen, Received,
        SendTo, SetOption, Setting, Shutdown, Socket, SocketList, SocketRow, StatusReply,
    };
    let mut buf = vec![0u8; MSG_MAX_BYTES];
    let h = HEADER_LEN;
    let enc = |n: Result<usize, Status>, buf: &[u8]| buf[..n.unwrap()].to_vec();
    let addr = [10, 0, 2, 15];
    let iface = Iface {
        name: "net0".into(),
        mac: [1, 2, 3, 4, 5, 6],
        up: true,
        addr: None,
        gateway: None,
        dns: vec![[1, 1, 1, 1]; net::MAX_DNS],
        dhcp: true,
        lease_s: 1,
        rx_frames: 2,
        tx_frames: 3,
        rx_dropped: 4,
        driver_restarts: 5,
    };
    let reply = |i: Iface| StatusReply {
        interfaces: vec![i],
        file: crate::net::FileState::Same,
        answer_ping: true,
    };

    // Interface names: 1 to 15 bytes.
    for name in ["n".repeat(16), String::new()] {
        assert_eq!(
            reply(Iface {
                name: name.clone(),
                ..iface.clone()
            })
            .encode(&mut buf),
            Err(BAD_MESSAGE)
        );
        assert_eq!(
            Grant {
                action: Action::Configure {
                    iface: name.clone()
                },
                app: 1
            }
            .encode(&mut buf),
            Err(BAD_MESSAGE)
        );
        assert_eq!(
            Configure {
                iface: name.clone(),
                setting: Setting::Up
            }
            .encode(&mut buf),
            Err(BAD_MESSAGE)
        );
    }
    let status = enc(reply(iface.clone()).encode(&mut buf), &buf);
    let grant = enc(
        Grant {
            action: Action::Configure {
                iface: "net0".into(),
            },
            app: 1,
        }
        .encode(&mut buf),
        &buf,
    );
    let configure = enc(
        Configure {
            iface: "net0".into(),
            setting: Setting::Up,
        }
        .encode(&mut buf),
        &buf,
    );
    for (new, ok) in [
        (&b"n"[..], true),
        (&[b'n'; 15][..], true),
        (&[b'n'; 16][..], false),
        (&b""[..], false),
    ] {
        let expect = |r: Result<(), Status>| assert_eq!(r.is_ok(), ok, "{new:?}");
        expect(StatusReply::decode(&net_set_str8(&status, h + 1, new)).map(|_| ()));
        expect(Grant::decode(&net_set_str8(&grant, h + 1, new)).map(|_| ()));
        expect(Configure::decode(&net_set_str8(&configure, h, new)).map(|_| ()));
    }

    // At most 3 DNS servers, in an interface and in a static setting.
    let four = vec![[8, 8, 8, 8]; net::MAX_DNS + 1];
    assert_eq!(
        reply(Iface {
            dns: four.clone(),
            ..iface.clone()
        })
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let fixed = |prefix: u8, dns: Vec<[u8; 4]>| Configure {
        iface: "net0".into(),
        setting: Setting::Static {
            addr,
            prefix,
            gateway: None,
            dns,
        },
    };
    assert_eq!(fixed(24, four.clone()).encode(&mut buf), Err(BAD_MESSAGE));
    // count, name (1 + 4), mac, up, addr None, gateway None: then the DNS count.
    let at = h + 1 + 5 + 6 + 1 + 1 + 1;
    assert_eq!(
        StatusReply::decode(&net_grow_count(&status, at, 3, 4)),
        Err(BAD_MESSAGE)
    );
    let fixed3 = enc(fixed(24, vec![[1, 1, 1, 1]; 3]).encode(&mut buf), &buf);
    // name (1 + 4), tag, addr, prefix, gateway None: then the DNS count.
    let at = h + 5 + 1 + 4 + 1 + 1;
    assert_eq!(
        Configure::decode(&net_grow_count(&fixed3, at, 3, 4)),
        Err(BAD_MESSAGE)
    );

    // A prefix of at most 32, in an interface and in a static setting.
    assert_eq!(fixed(33, vec![]).encode(&mut buf), Err(BAD_MESSAGE));
    assert_eq!(
        reply(Iface {
            addr: Some((addr, 33)),
            ..iface.clone()
        })
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let prefix_at = h + 5 + 1 + 4;
    assert_eq!(fixed3[prefix_at], 24);
    for (prefix, ok) in [(0u8, true), (32, true), (33, false), (255, false)] {
        let mut m = fixed3.clone();
        m[prefix_at] = prefix;
        assert_eq!(Configure::decode(&m).is_ok(), ok, "{prefix}");
    }
    let with_addr = enc(
        reply(Iface {
            addr: Some((addr, 24)),
            ..iface.clone()
        })
        .encode(&mut buf),
        &buf,
    );
    let prefix_at = h + 1 + 5 + 6 + 1 + 1 + 4;
    assert_eq!(with_addr[prefix_at], 24);
    for (prefix, ok) in [(32u8, true), (33, false)] {
        let mut m = with_addr.clone();
        m[prefix_at] = prefix;
        assert_eq!(StatusReply::decode(&m).is_ok(), ok, "{prefix}");
    }

    // At most 4 interfaces and 512 socket rows.
    assert_eq!(
        StatusReply {
            interfaces: vec![iface.clone(); net::MAX_IFACES + 1],
            file: crate::net::FileState::Same,
            answer_ping: true,
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let four_ifaces = enc(
        StatusReply {
            interfaces: vec![iface.clone(); net::MAX_IFACES],
            file: crate::net::FileState::Same,
            answer_ping: true,
        }
        .encode(&mut buf),
        &buf,
    );
    let one = status.len() - h - 1;
    let mut five = net_grow_count(&four_ifaces, h, 4, 0);
    five.extend_from_slice(&status[h + 1..h + 1 + one]);
    assert_eq!(StatusReply::decode(&five), Err(BAD_MESSAGE));
    let row = SocketRow {
        app: 1,
        kind: Kind::Udp,
        local: (addr, 53),
        peer: None,
        state: 0,
    };
    assert_eq!(
        SocketList {
            sockets: vec![row; net::MAX_SOCKETS + 1]
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let rows = enc(
        SocketList {
            sockets: vec![row; net::MAX_SOCKETS],
        }
        .encode(&mut buf),
        &buf,
    );
    let row_len = (rows.len() - h - 2) / net::MAX_SOCKETS;
    let mut over = rows.clone();
    over[h..h + 2].copy_from_slice(&(net::MAX_SOCKETS as u16 + 1).to_le_bytes());
    over.extend_from_slice(&rows[h + 2..h + 2 + row_len]);
    assert_eq!(SocketList::decode(&over), Err(BAD_MESSAGE));

    // Datagrams of at most 65 507 bytes; the largest message fits in one channel message.
    let big = vec![0u8; net::MAX_DATAGRAM + 1];
    assert_eq!(
        SendTo {
            addr,
            port: 1,
            bytes: big.clone()
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        Received {
            addr,
            port: 1,
            bytes: big.clone()
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let send = enc(
        SendTo {
            addr,
            port: 1,
            bytes: big[1..].to_vec(),
        }
        .encode(&mut buf),
        &buf,
    );
    assert!(send.len() <= MSG_MAX_BYTES);
    let over = net_grow_blob(&send, h + 6, net::MAX_DATAGRAM);
    assert!(over.len() <= MSG_MAX_BYTES);
    assert_eq!(SendTo::decode(&over), Err(BAD_MESSAGE));
    let recv = enc(
        Received {
            addr,
            port: 1,
            bytes: big[1..].to_vec(),
        }
        .encode(&mut buf),
        &buf,
    );
    assert_eq!(
        Received::decode(&net_grow_blob(&recv, h + 6, net::MAX_DATAGRAM)),
        Err(BAD_MESSAGE)
    );

    // Echo payloads of at most 1472 bytes.
    let payload = vec![0u8; net::MAX_ECHO_PAYLOAD + 1];
    assert_eq!(
        Echo {
            addr,
            id: 1,
            seq: 1,
            payload: payload.clone()
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        EchoReply {
            addr,
            id: 1,
            seq: 1,
            payload: payload.clone(),
            rtt_us: 1
        }
        .encode(&mut buf),
        Err(BAD_MESSAGE)
    );
    let echo = enc(
        Echo {
            addr,
            id: 1,
            seq: 1,
            payload: payload[1..].to_vec(),
        }
        .encode(&mut buf),
        &buf,
    );
    assert_eq!(
        Echo::decode(&net_grow_blob(&echo, h + 8, net::MAX_ECHO_PAYLOAD)),
        Err(BAD_MESSAGE)
    );
    let echo_reply = enc(
        EchoReply {
            addr,
            id: 1,
            seq: 1,
            payload: payload[1..].to_vec(),
            rtt_us: 1,
        }
        .encode(&mut buf),
        &buf,
    );
    assert_eq!(
        EchoReply::decode(&net_grow_blob(&echo_reply, h + 8, net::MAX_ECHO_PAYLOAD)),
        Err(BAD_MESSAGE)
    );

    // A backlog of 1 to 32.
    for (backlog, ok) in [
        (0u16, false),
        (1, true),
        (32, true),
        (33, false),
        (u16::MAX, false),
    ] {
        assert_eq!(Listen { backlog }.encode(&mut buf).is_ok(), ok, "{backlog}");
        assert_eq!(
            Listen::decode(&net_raw(net::LISTEN, &backlog.to_le_bytes())).is_ok(),
            ok,
            "{backlog}"
        );
    }

    // Shutdown's `how`: 1, 2 or 3.
    for (how, ok) in [
        (0u8, false),
        (1, true),
        (2, true),
        (3, true),
        (4, false),
        (255, false),
    ] {
        assert_eq!(Shutdown { how }.encode(&mut buf).is_ok(), ok, "{how}");
        assert_eq!(
            Shutdown::decode(&net_raw(net::SHUTDOWN, &[how])).is_ok(),
            ok,
            "{how}"
        );
    }

    // Closed sets: an unknown tag is refused (the known ones decode, so the refusal is the
    // tag's).
    for k in 0..=255u8 {
        let ok = (1..=4).contains(&k);
        assert_eq!(
            Socket::decode(&net_raw(net::SOCKET, &[k])).is_ok(),
            ok,
            "Kind {k}"
        );
        let mut row = 1u16.to_le_bytes().to_vec();
        row.extend_from_slice(&9u64.to_le_bytes());
        row.push(k);
        // local 127.0.0.1:80, no peer, state 0.
        row.extend_from_slice(&[127, 0, 0, 1, 80, 0, 0, 0]);
        assert_eq!(
            SocketList::decode(&net_raw(net::SOCKETS, &row)).is_ok(),
            ok,
            "row Kind {k}"
        );
    }
    for o in [0u8, 1, 5, 6, 255] {
        let mut body = vec![o];
        body.extend_from_slice(&5u32.to_le_bytes());
        assert_eq!(
            SetOption::decode(&net_raw(net::SET_OPTION, &body)).is_ok(),
            (1..=5).contains(&o),
            "Opt {o}"
        );
    }
    for e in [0u8, 1, 4, 5, 255] {
        assert_eq!(
            Error::decode(&net_raw(net::ERROR, &[e])).is_ok(),
            (1..=4).contains(&e),
            "ErrKind {e}"
        );
    }
    let app = 3u64.to_le_bytes();
    for p in [0u8, 1, 2, 3, 255] {
        let mut body = vec![1, p, 0x90, 0x1F];
        body.extend_from_slice(&app);
        assert_eq!(
            Grant::decode(&net_raw(net::GRANT, &body)).is_ok(),
            (1..=2).contains(&p),
            "Proto {p}"
        );
    }
    let listen = {
        let mut b = vec![1, 1, 0x90, 0x1F];
        b.extend_from_slice(&app);
        b
    };
    let configure_net0 = {
        let mut b = vec![2, 4];
        b.extend_from_slice(b"net0");
        b.extend_from_slice(&app);
        b
    };
    assert!(Grant::decode(&net_raw(net::GRANT, &listen)).is_ok());
    assert!(Grant::decode(&net_raw(net::GRANT, &configure_net0)).is_ok());
    for tag in [0u8, 3, 255] {
        for body in [&listen, &configure_net0] {
            let mut b = body.clone();
            b[0] = tag;
            assert_eq!(
                Grant::decode(&net_raw(net::GRANT, &b)),
                Err(BAD_MESSAGE),
                "Action tag {tag}"
            );
        }
    }
    for tag in 0..=255u8 {
        let mut body = vec![4];
        body.extend_from_slice(b"net0");
        body.push(tag);
        // Dhcp, Up and Down end here.
        assert_eq!(
            Configure::decode(&net_raw(net::CONFIGURE, &body)).is_ok(),
            matches!(tag, 1 | 3 | 4),
            "Setting tag {tag}"
        );
    }
    let mut stat = vec![4];
    stat.extend_from_slice(b"net0");
    stat.extend_from_slice(&[2, 10, 0, 2, 15, 24, 0, 0]);
    assert!(Configure::decode(&net_raw(net::CONFIGURE, &stat)).is_ok());
    // A bool that is neither 0 nor 1 (an option's presence byte) is refused.
    let mut bad_bool = stat.clone();
    bad_bool[11] = 2;
    assert_eq!(
        Configure::decode(&net_raw(net::CONFIGURE, &bad_bool)),
        Err(BAD_MESSAGE)
    );
}

/// The net ordinals are distinct and all in the 0x17xx block, and no other module's ordinal is
/// in that block: a representative ordinal of every module, and every hex literal in the
/// crate's other sources (every literal ordinal is one, whatever the macro that takes it).
#[test]
fn net_ordinals_are_unique() {
    use crate::net;
    let ours = [
        net::SOCKET,
        net::STATUS,
        net::CONNECT,
        net::BIND,
        net::LISTEN,
        net::ACCEPT,
        net::SEND_TO,
        net::ECHO,
        net::LOCAL_ADDR,
        net::PEER_ADDR,
        net::SET_OPTION,
        net::SHUTDOWN,
        net::RECEIVED,
        net::ECHO_REPLY,
        net::ERROR,
        net::CONNECTED,
        net::GRANT,
        net::CONFIGURE,
        net::SOCKETS,
        net::SAVE,
        net::RENEW,
        net::GRANTS,
    ];
    let block = 0x1700..0x1800;
    for (i, a) in ours.iter().enumerate() {
        assert!(block.contains(a), "{a:#x}");
        for b in &ours[i + 1..] {
            assert_ne!(a, b);
        }
    }
    let others = [
        crate::accounts::LOOKUP_NAME,
        crate::accounts::CREATE_FIRST_ADMIN,
        crate::app::CONTEXT,
        crate::app::COMPLETE,
        crate::block::GET_INFO,
        crate::block::FLUSH,
        crate::block::CHECK_IDLE,
        crate::ctl::INTERRUPT,
        crate::device::DEVICE_INFO,
        crate::devices::GRANT,
        crate::dir::OPEN,
        crate::dir::ON_OPEN,
        crate::echo::ECHO,
        crate::file::SET_TIMES,
        crate::homes::MAKE_HOME,
        crate::homes::PROVISION,
        crate::input::EVENTS,
        crate::keeper::HOW_MUCH,
        crate::kura::MANAGE,
        crate::kura::VERSIONS,
        crate::kura::rescue::STATUS,
        crate::kura::rescue::REWIND,
        crate::kura::rescue::EXPORT,
        crate::kura::rescue::ACTION,
        crate::lifecycle::STOP,
        crate::log::PANIC_REPORT,
        crate::netdev::GET_INFO,
        crate::netdev::LINK,
        crate::power::SCHEDULE,
        crate::privilege::PROCESSES,
        crate::rescue::BOOT,
        crate::rescue::CONTROL,
        crate::rescue::BEGIN_READ,
        crate::rescue::VERIFY_READ,
        crate::rescue::VERDICT,
        crate::rescue::VERIFY_OWNER,
        crate::rescue::OWNER_VERDICT,
        crate::rtc::GET_TIME,
        crate::scanout::SET_MODE,
        crate::scanout::DISABLE,
        crate::screen::ATTACH,
        crate::screen::NOTICE,
        crate::sessions::END_SESSIONS_OF_UID,
        crate::storage::OPEN_STORAGE,
        crate::storage::OPEN_LIMITED,
        crate::term::OPEN_JOB,
        crate::term::RETICKET,
        crate::dns::RESOLVE,
        crate::llm::LIST,
    ];
    for o in others {
        assert!(!block.contains(&o), "{o:#x}");
    }
    fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs")
                || path.ends_with("src/net.rs")
                || path.ends_with("src/tests.rs")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for line in text.lines() {
                let mut rest = line;
                while let Some(i) = rest.find("0x") {
                    let hex: String = rest[i + 2..]
                        .chars()
                        .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                        .filter(|c| *c != '_')
                        .collect();
                    if u64::from_str_radix(&hex, 16).is_ok_and(|v| (0x1700..0x1800).contains(&v)) {
                        found.push(format!("{}: {line}", path.display()));
                    }
                    rest = &rest[i + 2..];
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(found.is_empty(), "{found:?}");
}

/// The name service's ordinals live in 0x1800..0x1810, and no other file of the crate
/// names a number in that block.
#[test]
fn dns_ordinals_are_unique() {
    let block = 0x1800..0x1810;
    assert!(block.contains(&crate::dns::RESOLVE));
    fn walk(dir: &std::path::Path, block: &core::ops::Range<u64>, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, block, found);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs")
                || path.ends_with("src/dns.rs")
                || path.ends_with("src/tests.rs")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for line in text.lines() {
                let mut rest = line;
                while let Some(i) = rest.find("0x") {
                    let hex: String = rest[i + 2..]
                        .chars()
                        .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                        .filter(|c| *c != '_')
                        .collect();
                    if u64::from_str_radix(&hex, 16).is_ok_and(|v| block.contains(&v)) {
                        found.push(format!("{}: {line}", path.display()));
                    }
                    rest = &rest[i + 2..];
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &(u64::from(block.start)..u64::from(block.end)),
        &mut found,
    );
    assert!(found.is_empty(), "{found:?}");
}

/// The model service's ordinals live in 0x1a00..0x1a10, and no other file of the crate
/// names a number in that block.
#[test]
fn model_ordinals_are_unique() {
    let block = 0x1a00..0x1a10;
    for ordinal in [
        crate::llm::LIST,
        crate::llm::TURN,
        crate::llm::ASK,
        crate::llm::NEXT,
    ] {
        assert!(block.contains(&ordinal), "{ordinal:#x}");
    }
    fn walk(dir: &std::path::Path, block: &core::ops::Range<u64>, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, block, found);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs")
                || path.ends_with("src/llm.rs")
                || path.ends_with("src/tests.rs")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for line in text.lines() {
                let mut rest = line;
                while let Some(i) = rest.find("0x") {
                    let hex: String = rest[i + 2..]
                        .chars()
                        .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                        .filter(|c| *c != '_')
                        .collect();
                    if u64::from_str_radix(&hex, 16).is_ok_and(|v| block.contains(&v)) {
                        found.push(format!("{}: {line}", path.display()));
                    }
                    rest = &rest[i + 2..];
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &(u64::from(block.start)..u64::from(block.end)),
        &mut found,
    );
    assert!(found.is_empty(), "{found:?}");
}

/// Fixed bytes, so that a reordering both sides would agree on is still caught: an
/// interface's counters follow `lease_s` as `rx_frames`, `tx_frames`, `rx_dropped`,
/// `driver_restarts`, and an echo reply ends with `rtt_us`; every number little-endian.
#[test]
fn net_fixed_bytes() {
    use crate::net::{EchoReply, Iface, StatusReply};
    let reply = StatusReply {
        interfaces: vec![Iface {
            name: "lo".into(),
            mac: [2, 0, 0, 0, 0, 1],
            up: true,
            addr: None,
            gateway: None,
            dns: vec![],
            dhcp: false,
            lease_s: 0x0a0b_0c0d,
            rx_frames: 0x11,
            tx_frames: 0x22,
            rx_dropped: 0x33,
            driver_restarts: 0x0102_0304,
        }],
        file: crate::net::FileState::Refused { line: 0x0506 },
        answer_ping: true,
    };
    let mut buf = vec![0u8; 512];
    let n = reply.encode(&mut buf).unwrap();
    // One interface; "lo"; its MAC; up; no address, gateway or DNS; not DHCP.
    let mut want = vec![1u8, 2, b'l', b'o', 2, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0];
    want.extend(0x0a0b_0c0d_u32.to_le_bytes());
    want.extend(0x11_u64.to_le_bytes());
    want.extend(0x22_u64.to_le_bytes());
    want.extend(0x33_u64.to_le_bytes());
    want.extend(0x0102_0304_u32.to_le_bytes());
    // Then the file state (3, `Refused`, and its line, little-endian) and `answer_ping`.
    want.extend([3, 0x06, 0x05, 1]);
    assert_eq!(&buf[HEADER_LEN..n], &want[..]);

    let echo = EchoReply {
        addr: [10, 0, 2, 2],
        id: 0x0102,
        seq: 0x0304,
        payload: vec![0xee],
        rtt_us: 0x0506_0708,
    };
    let n = echo.encode(&mut buf).unwrap();
    let mut want = vec![10u8, 0, 2, 2, 0x02, 0x01, 0x04, 0x03];
    want.extend(1u32.to_le_bytes());
    want.push(0xee);
    want.extend(0x0506_0708_u32.to_le_bytes());
    assert_eq!(&buf[HEADER_LEN..n], &want[..]);
}

/// Phase 11 milestone 4: `Save`, `Renew`, `Grants` and the settings file state.
#[test]
fn save_and_renew_round_trip() {
    use crate::net::{self, Renew, Save};
    assert_eq!((net::SAVE, net::RENEW, net::GRANTS), (0x1783, 0x1784, 0x1702));
    check_message!(1790, Save, Save);
    check_message!(
        1791,
        Renew,
        Renew {
            iface: "net0".into()
        }
    );
    check_message!(
        1792,
        Renew,
        Renew {
            iface: "n".repeat(net::IFACE_NAME_MAX)
        }
    );
    let mut buf = vec![0u8; 256];
    for iface in [String::new(), "n".repeat(net::IFACE_NAME_MAX + 1)] {
        assert_eq!(Renew { iface }.encode(&mut buf), Err(BAD_MESSAGE));
    }
    // A decoder refuses the same two names.
    let good = Renew {
        iface: "net0".into(),
    };
    let n = good.encode(&mut buf).unwrap();
    let mut empty = buf[..n].to_vec();
    empty.truncate(HEADER_LEN + 1);
    empty[HEADER_LEN] = 0;
    assert_eq!(Renew::decode(&empty), Err(BAD_MESSAGE));
    let mut long = buf[..HEADER_LEN].to_vec();
    long.push(16);
    long.extend([b'n'; 16]);
    assert_eq!(Renew::decode(&long), Err(BAD_MESSAGE));
}

#[test]
fn status_carries_file_state() {
    use crate::net::{FileState, StatusReply};
    let mut buf = vec![0u8; 256];
    for (seed, file) in [
        (1793, FileState::Same),
        (1794, FileState::Differs),
        (1795, FileState::Missing),
        (1796, FileState::Refused { line: 0 }),
        (1797, FileState::Refused { line: 65535 }),
    ] {
        for answer_ping in [true, false] {
            let reply = StatusReply {
                interfaces: vec![],
                file,
                answer_ping,
            };
            let n = reply.encode(&mut buf).unwrap();
            assert_eq!(StatusReply::decode(&buf[..n]), Ok(reply), "{seed}");
        }
    }
    // Only `Refused` carries a line; an unknown state or ping byte is refused.
    let n = StatusReply {
        interfaces: vec![],
        file: FileState::Same,
        answer_ping: false,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(n, HEADER_LEN + 3);
    let mut bad = buf[..n].to_vec();
    bad[HEADER_LEN + 1] = 4;
    assert_eq!(StatusReply::decode(&bad), Err(BAD_MESSAGE));
    let mut bad = buf[..n].to_vec();
    bad[HEADER_LEN + 2] = 2;
    assert_eq!(StatusReply::decode(&bad), Err(BAD_MESSAGE));
}

#[test]
fn grants_round_trip() {
    use crate::net::{self, GrantList, Grants, Proto};
    check_message!(1798, Grants, Grants);
    check_message!(1799, GrantList, GrantList { grants: vec![] });
    check_message!(
        1800,
        GrantList,
        GrantList {
            grants: vec![(Proto::Tcp, 22), (Proto::Udp, 53), (Proto::Tcp, u16::MAX)]
        }
    );
    let mut buf = vec![0u8; 4096];
    let full = GrantList {
        grants: vec![(Proto::Tcp, 1); net::MAX_GRANTS],
    };
    let n = full.encode(&mut buf).unwrap();
    assert_eq!(GrantList::decode(&buf[..n]), Ok(full));
    let over = GrantList {
        grants: vec![(Proto::Tcp, 1); net::MAX_GRANTS + 1],
    };
    assert_eq!(over.encode(&mut buf), Err(BAD_MESSAGE));
    // A count past the limit is refused, and so is an unknown protocol.
    let mut m = buf[..HEADER_LEN].to_vec();
    m.extend((net::MAX_GRANTS as u16 + 1).to_le_bytes());
    assert_eq!(GrantList::decode(&m), Err(BAD_MESSAGE));
    let mut m = buf[..HEADER_LEN].to_vec();
    m.extend(1u16.to_le_bytes());
    m.extend([9, 1, 0]);
    assert_eq!(GrantList::decode(&m), Err(BAD_MESSAGE));
}

#[test]
fn failed_reason_bounded() {
    use crate::net::{self, Failed};
    use crate::{OK, UNAVAILABLE};
    assert_eq!(net::FAILED_REASON_MAX, 96);
    let mut buf = vec![0u8; 256];
    for (ordinal, reason) in [
        (net::SAVE, String::from("read-only")),
        (net::CONFIGURE, String::new()),
        (net::SAVE, "r".repeat(net::FAILED_REASON_MAX)),
    ] {
        let failed = Failed { reason };
        let n = failed.encode(ordinal, UNAVAILABLE, &mut buf).unwrap();
        assert_eq!(Failed::decode(&buf[..n]), Ok(failed));
        // The refusal's header: the request's ordinal and the status.
        let h = Header::decode(&buf[..n]).unwrap();
        assert_eq!((h.ordinal, h.status), (ordinal, UNAVAILABLE));
    }
    // 97 bytes is refused to write and to read.
    let long = Failed {
        reason: "r".repeat(97),
    };
    assert_eq!(
        long.encode(net::SAVE, UNAVAILABLE, &mut buf),
        Err(BAD_MESSAGE)
    );
    let ok = Failed { reason: "x".into() };
    let n = ok.encode(net::SAVE, UNAVAILABLE, &mut buf).unwrap();
    let mut m = buf[..HEADER_LEN].to_vec();
    m.push(97);
    m.extend([b'r'; 97]);
    assert_eq!(Failed::decode(&m), Err(BAD_MESSAGE));
    // It needs a refusal status and one of the two requests' ordinals.
    assert_eq!(ok.encode(net::SAVE, OK, &mut buf), Err(BAD_MESSAGE));
    assert_eq!(
        ok.encode(net::RENEW, UNAVAILABLE, &mut buf),
        Err(BAD_MESSAGE)
    );
    let mut with_ok = buf[..n].to_vec();
    with_ok[8..12].copy_from_slice(&OK.to_le_bytes());
    assert_eq!(Failed::decode(&with_ok), Err(BAD_MESSAGE));
}

/// `Failed` gets every check a message does, truncation and random input included, though its
/// header is the refused request's.
#[test]
fn failed_truncated_or_random_is_refused() {
    use crate::UNAVAILABLE;
    use crate::net::{self, Failed};
    for (seed, ordinal, reason) in [
        (0x5EED_FA11, net::SAVE, "refused at boot (line 2)"),
        (0x5EED_FA12, net::CONFIGURE, ""),
    ] {
        let failed = Failed {
            reason: reason.into(),
        };
        check(
            seed,
            |buf| failed.encode(ordinal, UNAVAILABLE, buf),
            |buf| Failed::decode(buf).map(|f| f == failed),
        );
    }
}

/// A gateway is another machine on the interface's own network: not the interface's address
/// itself, one outside the network (so any with a /32), or the network's own or broadcast
/// address, which a /31 has none of. No prefix is out of range for it.
#[test]
fn gateway_is_another_machine_on_the_network() {
    use crate::net::gateway_on_network;
    for (addr, prefix, gateway, ok) in [
        ([10, 0, 2, 15], 24, [10, 0, 2, 2], true),
        ([10, 0, 2, 15], 24, [10, 0, 2, 254], true),
        ([10, 0, 2, 15], 24, [10, 0, 3, 1], false),
        ([10, 0, 2, 15], 24, [192, 168, 1, 1], false),
        ([10, 0, 2, 15], 24, [10, 0, 2, 15], false),
        ([10, 0, 2, 15], 24, [10, 0, 2, 0], false),
        ([10, 0, 2, 15], 24, [10, 0, 2, 255], false),
        ([10, 0, 2, 15], 16, [10, 0, 3, 0], true),
        ([10, 0, 2, 15], 8, [10, 9, 9, 9], true),
        ([10, 0, 2, 5], 30, [10, 0, 2, 6], true),
        ([10, 0, 2, 5], 30, [10, 0, 2, 7], false),
        ([10, 0, 2, 4], 31, [10, 0, 2, 5], true),
        ([10, 0, 2, 5], 31, [10, 0, 2, 4], true),
        ([10, 0, 2, 5], 31, [10, 0, 2, 6], false),
        ([10, 0, 2, 4], 32, [10, 0, 2, 5], false),
        ([10, 0, 2, 4], 32, [10, 0, 2, 4], false),
        ([10, 0, 2, 4], u8::MAX, [10, 0, 2, 5], false),
        ([10, 0, 2, 15], 0, [192, 168, 1, 1], true),
    ] {
        assert_eq!(
            gateway_on_network(addr, prefix, gateway),
            ok,
            "{addr:?}/{prefix} {gateway:?}"
        );
    }
}
