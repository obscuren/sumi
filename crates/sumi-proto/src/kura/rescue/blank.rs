//! One blank-disk installation on the local recovery console (7F, D33).
//!
//! This is a separate endpoint, unavailable on a mounted pool. It carries
//! no credential, file handles or caller-selected device. All integers
//! are little endian. Requests and replies have a one-byte tag. A status
//! error, disconnect or lost answer to Apply never permits a retry.

use super::{
    BAD_MESSAGE, Body, HEADER_LEN, Header, OK, Reader, Status, String, TEXT_MAX, Writer, codec,
    text_ok,
};

/// Version 1. Old services refuse this ordinal.
pub const BLANK: u32 = 0x112d;
/// Fixed startup handle passed only to the recovery menu on console 1.
pub const HANDLE: &str = "blank-install";
/// Path relative to the supervisor's published `sys` node. With no
/// mounted pool this is a service, never a directory or a disk handle.
pub const NODE: &str = "blank-install";
/// Largest reply includes tag, ticket, device serial and u16 text length.
pub const MAX: usize = HEADER_LEN + 1 + 16 + 8 + 2 + TEXT_MAX;
const TYPED: usize = 17;

/// The high 32 bits identify the row to a person. The service retains
/// the full nonzero launch serial, generation, capacity and medium.
pub fn phrase(serial: u64) -> String {
    alloc::format!(
        "INSTALL {:04X}-{:04X}",
        serial >> 48,
        (serial >> 32) & 0xffff
    )
}

/// Requests on one connection. Review (1) and Cancel (3) have no body
/// after the tag. Apply (2) has a 16-byte ticket and 17 literal ASCII
/// bytes. An empty line is cancellation and never encoded as Apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Review,
    Apply { ticket: [u8; 16], typed: String },
    Cancel,
}

fn valid(ticket: &[u8; 16], typed: &str) -> bool {
    *ticket != [0; 16]
        && typed.len() == TYPED
        && typed.starts_with("INSTALL ")
        && typed.as_bytes()[8..].iter().enumerate().all(|(i, b)| {
            if i == 4 {
                *b == b'-'
            } else {
                matches!(*b,b'0'..=b'9'|b'A'..=b'F')
            }
        })
}

impl<'a> Body<'a> for Ask {
    const ORDINAL: u32 = BLANK;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        match self {
            Self::Review => w.u8(1),
            Self::Apply { ticket, typed } if valid(ticket, typed) => {
                w.u8(2)?;
                w.bytes(ticket)?;
                w.bytes(typed.as_bytes())
            }
            Self::Cancel => w.u8(3),
            _ => Err(BAD_MESSAGE),
        }
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        match r.u8()? {
            1 => Ok(Self::Review),
            2 => {
                let ticket = r.take(16)?.try_into().map_err(|_| BAD_MESSAGE)?;
                let typed = core::str::from_utf8(r.take(TYPED)?).map_err(|_| BAD_MESSAGE)?;
                if !valid(&ticket, typed) {
                    return Err(BAD_MESSAGE);
                }
                Ok(Self::Apply {
                    ticket,
                    typed: typed.into(),
                })
            }
            3 => Ok(Self::Cancel),
            _ => Err(BAD_MESSAGE),
        }
    }
}
codec!(Ask);

/// Review (1) adds a nonzero 16-byte ticket and u64 serial. All tags
/// end with u16 byte count and UTF-8 text. Refused (2) precedes writes,
/// Verified (3) follows cold readback, Uncertain (4) requires inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Review {
        ticket: [u8; 16],
        serial: u64,
        text: String,
    },
    Refused(String),
    Verified(String),
    Uncertain(String),
}

impl<'a> Body<'a> for Reply {
    const ORDINAL: u32 = BLANK;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        let (tag, text) = match self {
            Self::Review {
                ticket,
                serial,
                text,
            } if *ticket != [0; 16] && *serial != 0 => (1, text),
            Self::Refused(text) => (2, text),
            Self::Verified(text) => (3, text),
            Self::Uncertain(text) => (4, text),
            _ => return Err(BAD_MESSAGE),
        };
        if !text_ok(text) {
            return Err(BAD_MESSAGE);
        }
        w.u8(tag)?;
        if let Self::Review { ticket, serial, .. } = self {
            w.bytes(ticket)?;
            w.u64(*serial)?;
        }
        w.str16(text, TEXT_MAX)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let tag = r.u8()?;
        let (ticket, serial) = if tag == 1 {
            (r.take(16)?.try_into().map_err(|_| BAD_MESSAGE)?, r.u64()?)
        } else {
            ([0; 16], 0)
        };
        let s = r.str16(TEXT_MAX)?;
        if !text_ok(s) {
            return Err(BAD_MESSAGE);
        }
        let text = s.into();
        match tag {
            1 if ticket != [0; 16] && serial != 0 => Ok(Self::Review {
                ticket,
                serial,
                text,
            }),
            2 => Ok(Self::Refused(text)),
            3 => Ok(Self::Verified(text)),
            4 => Ok(Self::Uncertain(text)),
            _ => Err(BAD_MESSAGE),
        }
    }
}
codec!(Reply);

#[test]
fn blank_install_requires_exact_framing_and_a_real_target() {
    let serial = 0xabcd000100000002;
    let ticket = [1; 16];
    let mut b = [0; 128];
    assert_eq!(phrase(serial), "INSTALL ABCD-0001");
    for q in [
        Ask::Review,
        Ask::Cancel,
        Ask::Apply {
            ticket,
            typed: phrase(serial),
        },
    ] {
        let n = q.encode(&mut b).unwrap();
        assert_eq!(Ask::decode(&b[..n]), Ok(q));
        assert_eq!(Ask::decode(&b[..n - 1]), Err(BAD_MESSAGE));
        assert_eq!(Ask::decode(&b[..n + 1]), Err(BAD_MESSAGE));
        assert!(super::ActionAsk::decode(&b[..n]).is_err());
    }
    for typed in [
        "",
        "ERASE ABCD-0001",
        "INSTALL abcd-0001",
        "INSTALL ABCD-0001 ",
    ] {
        assert_eq!(
            Ask::Apply {
                ticket,
                typed: typed.into()
            }
            .encode(&mut b),
            Err(BAD_MESSAGE)
        );
    }
    let q = Reply::Review {
        ticket,
        serial,
        text: "install".into(),
    };
    let n = q.encode(&mut b).unwrap();
    assert_eq!(Reply::decode(&b[..n]), Ok(q));
    b[HEADER_LEN + 17..HEADER_LEN + 25].fill(0);
    assert!(Reply::decode(&b[..n]).is_err());
}
