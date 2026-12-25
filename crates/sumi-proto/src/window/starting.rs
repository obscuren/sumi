//! How the session broker times a program that is still starting. A bound lease
//! asks on its own admission connection. Both requests are its
//! [`Binding`](super::admission::Binding) alone, 52 bytes.
use super::require;
use crate::header::{Reader, Writer};
use crate::{HEADER_LEN, Header, OK, Status};

/// How long the desktop was on the screen since the lease was reserved. The
/// answer is a [`Shown`].
pub const SHOWN: u32 = 0x132b;
/// Like [`EXIT`](super::admission::EXIT), for a program whose time is over. The
/// log then says so.
pub const LATE: u32 = 0x132c;
/// The answer to [`SHOWN`].
pub const SIZE: usize = HEADER_LEN + 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    /// Without the time in which the screen was locked, another console was in
    /// front or a question of the system was open.
    pub time_ns: u64,
    /// Whether the desktop is on the screen at this moment.
    pub now: bool,
}

pub fn encode(h: &Header, s: Shown) -> Result<[u8; SIZE], Status> {
    require(h.ordinal == SHOWN && h.status == OK && h.flags == 0)?;
    let mut out = [0; SIZE];
    let mut w = Writer::new(&mut out);
    w.header(h)?;
    w.u64(s.time_ns)?;
    w.bool(s.now)?;
    Ok(out)
}

/// What a whole answer says, or the status of a refusal.
pub fn decode(b: &[u8]) -> Result<Shown, Status> {
    let mut r = Reader::new(b);
    let h = r.header()?;
    require(h.ordinal == SHOWN && h.flags == 0)?;
    if h.status != OK {
        r.end()?;
        return Err(h.status);
    }
    let s = Shown {
        time_ns: r.u64()?,
        now: r.bool()?,
    };
    r.end()?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::{admission::*, direct, listing, placement};
    use crate::{BAD_MESSAGE, NOT_FOUND};

    #[test]
    fn the_time_on_the_screen_decodes_back() {
        let h = Header {
            txid: 7,
            ..Header::new(SHOWN)
        };
        for s in [(0, false), (8_000_000_000, true), (u64::MAX, false)] {
            let s = Shown {
                time_ns: s.0,
                now: s.1,
            };
            let mut b = encode(&h, s).unwrap().to_vec();
            assert_eq!(Header::decode(&b), Ok(h));
            assert_eq!(decode(&b), Ok(s));
            for n in 0..b.len() {
                assert_eq!(decode(&b[..n]), Err(BAD_MESSAGE));
            }
            b.push(0);
            assert_eq!(decode(&b), Err(BAD_MESSAGE));
            b.pop();
            *b.last_mut().unwrap() = 2;
            assert_eq!(decode(&b), Err(BAD_MESSAGE));
        }
        let mut b = [0; HEADER_LEN];
        h.reply(NOT_FOUND).encode(&mut b).unwrap();
        assert_eq!(decode(&b), Err(NOT_FOUND));
        // A refusal has nothing after its header.
        let long = [&b[..], &[0]].concat();
        assert_eq!(decode(&long), Err(BAD_MESSAGE));
        // The answer to another request is no answer.
        let s = Shown {
            time_ns: 1,
            now: true,
        };
        assert_eq!(encode(&Header::new(LATE), s), Err(BAD_MESSAGE));
        assert_eq!(encode(&h.reply(NOT_FOUND), s), Err(BAD_MESSAGE));
        let mut b = encode(&h, s).unwrap();
        // No flag has a meaning.
        let flagged = Header { flags: 1, ..h };
        assert_eq!(encode(&flagged, s), Err(BAD_MESSAGE));
        let mut other = b;
        flagged.encode(&mut other[..HEADER_LEN]).unwrap();
        assert_eq!(decode(&other), Err(BAD_MESSAGE));
        b[..HEADER_LEN].copy_from_slice(&{
            let mut other = [0; HEADER_LEN];
            Header::new(listing::LIST).encode(&mut other).unwrap();
            other
        });
        assert_eq!(decode(&b), Err(BAD_MESSAGE));
    }

    #[test]
    fn no_other_message_of_a_broker_has_these_numbers() {
        for op in [SHOWN, LATE] {
            assert_eq!(Component::from_op(op), None);
            for other in [
                JOIN,
                TAKE,
                TAKE_SHEET,
                BIND,
                EXIT,
                SCOPE,
                PROVE,
                CONFIRM,
                EXCHANGE,
                APPEARANCE,
                listing::LIST,
                direct::OFFER,
                direct::OPEN,
                direct::BIND_DIRECT,
                placement::READ,
                placement::RESTORE,
                placement::REOPEN,
            ] {
                assert_ne!(op, other);
            }
        }
        assert_eq!([SHOWN, LATE], [0x132b, 0x132c]);
    }
}
