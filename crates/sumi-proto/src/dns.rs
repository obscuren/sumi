//! The name service's protocol (phase 11 networking spec §5.5), served by `dnsd` on
//! `/svc/dns` ([`PATH`]).
//!
//! A client opens [`PATH`] and sends [`Resolve`]; `dnsd` answers with [`Resolved`] on `OK`, or a
//! bare status header otherwise:
//! - `NOT_FOUND`: the name has no IPv4 address (a name error, or an answer with no A record);
//! - `TIMED_OUT` (`from_error(Error::TimedOut)`): no server answered in time;
//! - `UNAVAILABLE`: there is no server to ask (or `netd` is gone);
//! - `BUSY`: the asking app, or all apps together, have too many queries outstanding;
//! - `INVALID` (`from_error(Error::Invalid)`): the name breaks the name rules.
//!
//! The codec checks only the form (lengths and counts); the name rules (labels, characters)
//! are `dnsd`'s. Reverse lookup is left out (spec §5.5).

use alloc::string::String;
use alloc::vec::Vec;

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::net::Ipv4;
use crate::{BAD_MESSAGE, Status};

/// The path a client opens through its view.
pub const PATH: &str = "/svc/dns";

/// [`Resolve`] and its reply [`Resolved`].
pub const RESOLVE: u32 = 0x1800;

/// The longest name, in bytes (a final `.` included).
pub const NAME_MAX: usize = 253;
/// The most addresses in a [`Resolved`].
pub const ADDRS_MAX: usize = 16;
/// The longest [`Resolve::timeout_ms`].
pub const TIMEOUT_MAX_MS: u32 = 30_000;
/// The time `dnsd` gives a [`Resolve`] whose `timeout_ms` is 0.
pub const TIMEOUT_DEFAULT_MS: u32 = 12_000;

/// Asks for the IPv4 addresses of `name`. Carries no handles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolve {
    /// At most [`NAME_MAX`] bytes.
    pub name: String,
    /// How long the client waits, at most [`TIMEOUT_MAX_MS`]; 0 means [`TIMEOUT_DEFAULT_MS`].
    pub timeout_ms: u32,
}

impl<'a> Body<'a> for Resolve {
    const ORDINAL: u32 = RESOLVE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.timeout_ms > TIMEOUT_MAX_MS {
            return Err(BAD_MESSAGE);
        }
        w.str8(&self.name, NAME_MAX)?;
        w.u32(self.timeout_ms)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let name = r.str8(NAME_MAX)?.into();
        let timeout_ms = r.u32()?;
        if timeout_ms > TIMEOUT_MAX_MS {
            return Err(BAD_MESSAGE);
        }
        Ok(Resolve { name, timeout_ms })
    }
}

codec!(Resolve);

/// The reply to [`Resolve`] on `OK`: 1 to [`ADDRS_MAX`] addresses and how long they may be
/// kept. Carries no handles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// Seconds the answer may be kept.
    pub ttl_s: u32,
    /// 1 to [`ADDRS_MAX`].
    pub addrs: Vec<Ipv4>,
}

impl<'a> Body<'a> for Resolved {
    const ORDINAL: u32 = RESOLVE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.addrs.is_empty() || self.addrs.len() > ADDRS_MAX {
            return Err(BAD_MESSAGE);
        }
        w.u32(self.ttl_s)?;
        // 1 to 16: fits.
        w.u8(self.addrs.len() as u8)?;
        self.addrs.iter().try_for_each(|a| w.bytes(a))
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let ttl_s = r.u32()?;
        let n = usize::from(r.u8()?);
        if n == 0 || n > ADDRS_MAX {
            return Err(BAD_MESSAGE);
        }
        let addrs = (0..n)
            .map(|_| {
                let mut a = [0; 4];
                a.copy_from_slice(r.take(4)?);
                Ok(a)
            })
            .collect::<Result<_, Status>>()?;
        Ok(Resolved { ttl_s, addrs })
    }
}

codec!(Resolved);

#[cfg(test)]
mod tests {
    //! Round trips, refusals, the pinned layout of [`Resolved`], and 10 000 seeded random
    //! inputs per decoder (the pattern of the crate's `tests.rs`).

    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    use sumi_abi::MSG_MAX_BYTES;

    use super::*;
    use crate::header::Header;
    use crate::{BAD_MESSAGE, HEADER_LEN};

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

    /// The checks of the crate's `tests.rs` `check`: the message encodes and decodes to
    /// itself; every truncation and a trailing byte are `BAD_MESSAGE`; a buffer too small
    /// fails without writing past it; seeded random inputs never panic.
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

    fn longest_name() -> String {
        // Labels of 63 bytes and dots, 253 bytes in all.
        let mut name = String::new();
        while name.len() < NAME_MAX {
            if !name.is_empty() {
                name.push('.');
            }
            let room = (NAME_MAX - name.len()).min(63);
            name.extend(core::iter::repeat_n('a', room));
        }
        assert_eq!(name.len(), NAME_MAX);
        name
    }

    #[test]
    fn dns_round_trips() {
        assert_eq!((PATH, RESOLVE), ("/svc/dns", 0x1800));
        assert_eq!(
            (NAME_MAX, ADDRS_MAX, TIMEOUT_MAX_MS, TIMEOUT_DEFAULT_MS),
            (253, 16, 30_000, 12_000)
        );
        for (seed, name, timeout_ms) in [
            (7001, String::from("example.org"), 0),
            (7002, String::from("a"), 1),
            (7003, longest_name(), TIMEOUT_MAX_MS),
            (7004, String::new(), 5_000),
        ] {
            let msg = Resolve { name, timeout_ms };
            check(
                seed,
                |b| msg.encode(b),
                |b| Resolve::decode(b).map(|d| d == msg),
            );
        }
        for (seed, n) in [(7011, 1), (7012, 2), (7013, ADDRS_MAX)] {
            let msg = Resolved {
                ttl_s: 300,
                addrs: (0..n).map(|i| [10, 0, 2, i as u8]).collect(),
            };
            check(
                seed,
                |b| msg.encode(b),
                |b| Resolved::decode(b).map(|d| d == msg),
            );
        }
        // Each goes out as `RESOLVE`, txid 0, no flags.
        let mut buf = vec![0u8; 512];
        let n = Resolve {
            name: "x".into(),
            timeout_ms: 0,
        }
        .encode(&mut buf)
        .unwrap();
        assert_eq!(Header::decode(&buf[..n]), Ok(Header::new(RESOLVE)));
    }

    #[test]
    fn dns_refuses_oversize() {
        let mut buf = vec![0u8; 1024];
        let long = Resolve {
            name: "a".repeat(NAME_MAX + 1),
            timeout_ms: 0,
        };
        assert_eq!(long.encode(&mut buf), Err(BAD_MESSAGE));
        let slow = Resolve {
            name: "a".into(),
            timeout_ms: TIMEOUT_MAX_MS + 1,
        };
        assert_eq!(slow.encode(&mut buf), Err(BAD_MESSAGE));
        let many = Resolved {
            ttl_s: 1,
            addrs: vec![[1, 2, 3, 4]; ADDRS_MAX + 1],
        };
        assert_eq!(many.encode(&mut buf), Err(BAD_MESSAGE));
        let none = Resolved {
            ttl_s: 1,
            addrs: vec![],
        };
        assert_eq!(none.encode(&mut buf), Err(BAD_MESSAGE));

        // Made by hand, the decoders refuse them too.
        let raw = |body: &[u8]| {
            let mut m = vec![0u8; HEADER_LEN];
            Header::new(RESOLVE).encode(&mut m).unwrap();
            m.extend_from_slice(body);
            m
        };
        let mut body = vec![(NAME_MAX + 1) as u8];
        body.extend(core::iter::repeat_n(b'a', NAME_MAX + 1));
        body.extend(0u32.to_le_bytes());
        assert_eq!(Resolve::decode(&raw(&body)), Err(BAD_MESSAGE));
        let mut body = vec![1, b'a'];
        body.extend((TIMEOUT_MAX_MS + 1).to_le_bytes());
        assert_eq!(Resolve::decode(&raw(&body)), Err(BAD_MESSAGE));
        let mut body = 1u32.to_le_bytes().to_vec();
        body.push((ADDRS_MAX + 1) as u8);
        body.extend(core::iter::repeat_n(1u8, 4 * (ADDRS_MAX + 1)));
        assert_eq!(Resolved::decode(&raw(&body)), Err(BAD_MESSAGE));
        let mut body = 1u32.to_le_bytes().to_vec();
        body.push(0);
        assert_eq!(Resolved::decode(&raw(&body)), Err(BAD_MESSAGE));
        // A name that is not UTF-8.
        let mut body = vec![2, 0xFF, 0xFE];
        body.extend(0u32.to_le_bytes());
        assert_eq!(Resolve::decode(&raw(&body)), Err(BAD_MESSAGE));
    }

    /// `Resolved`'s layout, pinned: the header, the TTL (u32, little-endian), the count (u8),
    /// then each address's four bytes in network order. `Resolve`'s likewise: a one-byte
    /// length, the name, the timeout (u32, little-endian).
    #[test]
    fn dns_fixed_bytes() {
        let mut buf = vec![0u8; 64];
        let n = Resolved {
            ttl_s: 0x0102_0304,
            addrs: vec![[10, 0, 2, 15], [127, 0, 0, 1]],
        }
        .encode(&mut buf)
        .unwrap();
        assert_eq!(
            &buf[..n],
            &[
                0, 0, 0, 0, // txid
                0x00, 0x18, 0, 0, // ordinal 0x1800
                0, 0, 0, 0, // status OK
                0, 0, 0, 0, // flags
                4, 3, 2, 1, // ttl_s
                2, // count
                10, 0, 2, 15, 127, 0, 0, 1,
            ][..]
        );
        let n = Resolve {
            name: "ab".into(),
            timeout_ms: 1000,
        }
        .encode(&mut buf)
        .unwrap();
        assert_eq!(&buf[HEADER_LEN..n], &[2, b'a', b'b', 0xE8, 0x03, 0, 0][..]);
    }

    /// Bare random bytes, and random bodies after each message's header, never panic either
    /// decoder.
    #[test]
    fn dns_random_bytes_never_panic() {
        let mut rng = Rng(7100);
        for _ in 0..FUZZ_INPUTS {
            let mut input = vec![0u8; HEADER_LEN];
            Header::new(RESOLVE).encode(&mut input).unwrap();
            let len = rng.below(300);
            input.extend(rng.bytes(len));
            let _ = Resolve::decode(&input);
            let _ = Resolved::decode(&input);
            let len = rng.below(64);
            let bare = rng.bytes(len);
            let _ = Resolve::decode(&bare);
            let _ = Resolved::decode(&bare);
        }
    }
}
