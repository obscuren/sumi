//! Replace a file's whole contents in one step, on the file's own connection. The caller
//! sends the version it last read and the new bytes. If the file still has that version, it
//! has the new contents afterwards; otherwise nothing changes. It keeps its identity, name,
//! owner and mode. An app that holds only a file can save with this and nothing else
//! ([`Access::Replace`](crate::dir::Access::Replace)).
use crate::dir::publish::{self, LIMIT, Prior};
use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, OK, Status};

/// [`Replace`] and its reply [`ReplaceReply`].
pub const REPLACE: u32 = 0x1A;
/// The most bytes a [`Replace`] takes: both versions at [`LIMIT`] fit.
pub const MAX_REQUEST: usize = publish::MAX_REQUEST;
const _: () = assert!(crate::HEADER_LEN + 3 * 8 + 2 * (4 + LIMIT) <= MAX_REQUEST);

/// Replaces the file's contents by `bytes` if it still has the version `prior`, each at most
/// [`LIMIT`] bytes. Carries no handle.
///
/// A request over `MSG_MAX_BYTES` travels as [`Part`](publish::Part)s. Each but the last is
/// answered by a bare status header. The last is answered as the whole request is: by
/// [`ReplaceReply`], which has this request's ordinal and not the part's, or by a bare header
/// with the reason.
///
/// Refusals: `BUSY` if the file has another version, `NOT_FOUND` if it was deleted (also when
/// another file has its name now), `ACCESS_DENIED` on a connection that was not opened with
/// `dir::WRITE` or is limited to less, `NO_SPACE`, and `UNSUPPORTED` from a server without this
/// request. After any of these the contents are the old ones. After `IO` they can be either:
/// read the file before saying whether it was saved, and do not repeat the request blindly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Replace<'a> {
    pub prior: Prior<'a>,
    pub bytes: &'a [u8],
}

impl<'a> Body<'a> for Replace<'a> {
    const ORDINAL: u32 = REPLACE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.prior.write(w)?;
        w.blob(self.bytes, LIMIT)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        Ok(Replace {
            prior: Prior::read(r)?,
            bytes: r.blob(LIMIT)?,
        })
    }
}

codec!(Replace<'a>);

/// The reply to [`Replace`]: the time of the new version. With the bytes sent and the same two
/// ids it is the `prior` of the next save, so no `Stat` is needed in between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplaceReply {
    pub mtime_ns: u64,
}

impl<'a> Body<'a> for ReplaceReply {
    const ORDINAL: u32 = REPLACE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.mtime_ns)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(ReplaceReply { mtime_ns: r.u64()? })
    }
}

codec!(ReplaceReply);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HEADER_LEN;
    use crate::dir::publish::{Assembly, CHUNK, Part, Publish};
    use crate::{dir, file, homes, kura};
    use alloc::{vec, vec::Vec};

    /// Where the fields of a request start, and the bytes it takes besides both contents.
    const SERVICE: usize = HEADER_LEN;
    const FILE: usize = SERVICE + 8;
    const TIME: usize = FILE + 8;
    const PRIOR: usize = TIME + 8;
    const FIXED: usize = PRIOR + 4 + 4;

    fn request<'a>(prior: &'a [u8], bytes: &'a [u8]) -> Replace<'a> {
        Replace {
            prior: Prior {
                service: 3,
                file: 4,
                mtime_ns: 5,
                bytes: prior,
            },
            bytes,
        }
    }
    fn encoded(q: Replace<'_>) -> Vec<u8> {
        let mut b = vec![0xAA; MAX_REQUEST];
        let n = q.encode(&mut b).unwrap();
        b.truncate(n);
        b
    }

    #[test]
    fn a_request_carries_both_versions_up_to_the_limit() {
        let (old, new) = (vec![7; LIMIT], vec![8; LIMIT]);
        for prior in [0, 1, LIMIT] {
            for bytes in [0, 1, LIMIT] {
                let q = request(&old[..prior], &new[..bytes]);
                let b = encoded(q);
                assert_eq!(b.len(), FIXED + prior + bytes);
                assert_eq!(Replace::decode(&b), Ok(q));
                assert_eq!(Header::decode(&b), Ok(Header::new(REPLACE)));
            }
        }
        // A file whose time is unknown (0) can be replaced too.
        let mut q = request(b"old", b"new");
        q.prior.mtime_ns = 0;
        assert_eq!(Replace::decode(&encoded(q)), Ok(q));
    }

    /// Both sides could agree on a wrong order: the bytes themselves.
    #[test]
    fn the_bytes_of_a_request_are_fixed() {
        let mut expected = vec![0, 0, 0, 0, 0x1A, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        for n in [3u64, 4, 5] {
            expected.extend(n.to_le_bytes());
        }
        expected.extend([2, 0, 0, 0, b'a', b'b', 1, 0, 0, 0, b'c']);
        assert_eq!(encoded(request(b"ab", b"c")), expected);
    }

    #[test]
    fn a_cut_or_longer_request_is_refused() {
        let (old, new) = (vec![7; LIMIT], vec![8; LIMIT]);
        for q in [
            request(b"", b""),
            request(b"old", b"new one"),
            request(&old, &new),
        ] {
            let mut b = encoded(q);
            for len in 0..b.len() {
                assert_eq!(Replace::decode(&b[..len]), Err(BAD_MESSAGE), "{len}");
            }
            b.push(0);
            assert_eq!(Replace::decode(&b), Err(BAD_MESSAGE));
        }
        let q = request(b"old", b"new one");
        for len in 0..encoded(q).len() {
            assert!(q.encode(&mut vec![0; len]).is_err(), "{len}");
        }
    }

    #[test]
    fn neither_version_is_over_the_limit() {
        let big = vec![9; LIMIT + 1];
        let mut b = vec![0; MAX_REQUEST];
        for q in [request(&big, b""), request(b"", &big)] {
            assert_eq!(q.encode(&mut b), Err(BAD_MESSAGE));
        }
        // The same said to the decoder, with all the bytes there.
        for (prior, bytes) in [(LIMIT + 1, 0), (0, LIMIT + 1)] {
            let mut b = encoded(request(b"", b""));
            b.truncate(PRIOR);
            for len in [prior, bytes] {
                b.extend((len as u32).to_le_bytes());
                b.extend(&big[..len]);
            }
            assert_eq!(Replace::decode(&b), Err(BAD_MESSAGE));
        }
        // A length that the message does not have.
        for at in [PRIOR, PRIOR + 4] {
            for len in [1, LIMIT as u32, u32::MAX] {
                let mut b = encoded(request(b"", b""));
                b[at..at + 4].copy_from_slice(&len.to_le_bytes());
                assert_eq!(Replace::decode(&b), Err(BAD_MESSAGE));
            }
        }
    }

    #[test]
    fn a_request_names_its_file_and_is_a_request() {
        let good = request(b"old", b"new");
        let mut b = vec![0; MAX_REQUEST];
        for (service, file) in [(0, 4), (3, 0), (0, 0)] {
            let mut q = good;
            (q.prior.service, q.prior.file) = (service, file);
            assert_eq!(q.encode(&mut b), Err(BAD_MESSAGE));
        }
        for at in [SERVICE, FILE] {
            let mut b = encoded(good);
            b[at..at + 8].fill(0);
            assert_eq!(Replace::decode(&b), Err(BAD_MESSAGE));
        }
        // Another request, a status and flags.
        for at in [4, 8, 12] {
            let mut b = encoded(good);
            b[at] ^= 1;
            assert_eq!(Replace::decode(&b), Err(BAD_MESSAGE));
        }
    }

    /// What decodes is within the limits, whatever the bytes were.
    #[test]
    fn random_bytes_never_panic() {
        let good = encoded(request(&[7; 40], &[8; 60]));
        let mut x = 0x5EED_u64;
        let mut next = |below: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % below as u64) as usize
        };
        let mut decoded = 0;
        for _ in 0..20_000 {
            let mut b = good.clone();
            for _ in 0..1 + next(3) {
                let at = next(b.len());
                b[at] = [0, 0xFF, next(256) as u8][next(3)];
            }
            if next(4) == 0 {
                b.truncate(next(b.len() + 1));
            }
            if let Ok(q) = Replace::decode(&b) {
                decoded += 1;
                assert!(q.prior.service != 0 && q.prior.file != 0);
                assert_eq!(encoded(q)[4..], b[4..]);
            }
            let _ = ReplaceReply::decode(&b);
        }
        assert!(decoded > 0);
    }

    #[test]
    fn the_largest_request_travels_in_parts() {
        let (old, new) = (vec![7; LIMIT], vec![8; LIMIT]);
        let q = request(&old, &new);
        let whole = encoded(q);
        assert!(whole.len() > sumi_abi::MSG_MAX_BYTES);
        let mut a = Assembly::default();
        let mut got = None;
        for (i, data) in whole.chunks(CHUNK).enumerate() {
            assert_eq!(got, None);
            let part = Part {
                token: 1,
                offset: (i * CHUNK) as u32,
                total: whole.len() as u32,
                data,
            };
            let mut b = vec![0; sumi_abi::MSG_MAX_BYTES];
            let n = part.encode(&mut b).unwrap();
            got = a.push(Part::decode(&b[..n]).unwrap()).unwrap();
        }
        let got = got.unwrap();
        assert_eq!(Replace::decode(&got), Ok(q));
        assert_eq!(Publish::decode(&got), Err(BAD_MESSAGE));
    }

    #[test]
    fn the_answer_is_the_new_time() {
        let mut b = [0; 64];
        for mtime_ns in [0, 1_765_000_000_000_000_000, u64::MAX] {
            let r = ReplaceReply { mtime_ns };
            let n = r.encode(&mut b).unwrap();
            assert_eq!(n, HEADER_LEN + 8);
            assert_eq!(Header::decode(&b[..n]).unwrap().ordinal, REPLACE);
            assert_eq!(ReplaceReply::decode(&b[..n]), Ok(r));
            for len in (0..n).chain([n + 1]) {
                assert_eq!(ReplaceReply::decode(&b[..len]), Err(BAD_MESSAGE));
            }
        }
        // `SetTimes` has the same body. Neither is taken for the other.
        let n = ReplaceReply { mtime_ns: 1 }.encode(&mut b).unwrap();
        assert_eq!(file::SetTimes::decode(&b[..n]), Err(BAD_MESSAGE));
    }

    /// Every other number that a file or folder connection answers to.
    #[test]
    fn the_number_belongs_to_no_other_request() {
        assert_eq!(REPLACE, 0x1A);
        for other in [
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
            dir::CONFINE,
            dir::publish::PUBLISH,
            dir::publish::STAGE,
            dir::cloning::CLONE,
            dir::cloning::CLONE_SOURCE,
            dir::watch::WATCH,
            dir::ON_OPEN,
            file::STAT,
            file::READ,
            file::GET_VMO,
            file::WRITE,
            file::SET_SIZE,
            file::SYNC,
            file::GET_SLICE,
            file::GET_SNAPSHOT,
            file::SET_TIMES,
            homes::REMOVE_HOME,
            homes::RECONCILE,
            homes::INSTALL_STATE,
            homes::PROVISION,
            kura::MANAGE,
            kura::VERSIONS,
            kura::NOTICE,
            kura::ALERT,
            kura::integrity::INTEGRITY,
            kura::recovery::BROWSE,
            kura::recovery::TRANSACT,
        ] {
            assert_ne!(other, REPLACE);
        }
    }
}
