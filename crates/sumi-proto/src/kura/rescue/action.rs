//! Version 1 of the recovery menu's protected source actions (D03, K-R2).
//!
//! Use BeginRead and one fresh password receiver for *each* question.
//! A review never writes and never delegates write access. Repeat the
//! proof on the same connection with the reply's opaque ticket and the
//! exact typed phrase, or an empty phrase for trial control or reinstall.
//! The service stores the complete operation, source and preview.
//! Closing the connection abandons an unused proposal. After Apply, a
//! missing or invalid answer means stop and rescan. Never retry a write.
//!
//! Tags are u8, lengths u16 in bytes, integers little endian. Requests
//! are Keep (1), Discard (2), Rewind (3, commit u64 and 32-byte digest),
//! Apply (4, 16-byte ticket and length-prefixed phrase) or preserving
//! reinstall (5). Answers are Review (1, ticket and length-prefixed
//! phrase followed by text),
//! Refused (2), Verified (3) or Uncertain (4). All end in length-prefixed
//! text with line feeds allowed and other control characters forbidden.
//! The largest request is 57 bytes including its header. No reply handles.

use super::{
    BAD_MESSAGE, Body, HEADER_LEN, Header, OK, Reader, RootRef, Status, String, TEXT_MAX, Writer,
    codec, text_ok,
};

/// One password-protected operation. Older inspection ordinals remain read-only.
pub const ACTION: u32 = 0x112c;
const PHRASE_MAX: usize = 16;
/// Maximum encoded response, including header and both length prefixes.
pub const ACTION_MAX: usize = HEADER_LEN + 1 + 16 + 2 + PHRASE_MAX + 2 + TEXT_MAX;

/// The only changes offered by the recovery console.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Change {
    /// Promote a compatible, consumed trial.
    Keep,
    /// Clear the selected trial without removing the volume.
    Discard,
    /// Review the selected retained root. A commit number alone can recur.
    Rewind(RootRef),
    /// Stage a new system from pinned media and arm a single trial.
    Reinstall,
}

/// One step of the two-prompt protocol. Each step needs its own
/// password proof on the same connection, including after a review.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ActionAsk {
    /// Ask for effects and a single-use ticket.
    Review(Change),
    /// Submit explicit consent on the original connection.
    Apply { ticket: [u8; 16], typed: String },
}

/// A typed outcome avoids guessing whether a failed attempt changed disk.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ActionReply {
    /// Full effects, a nonzero ticket and the exact required input.
    Review {
        ticket: [u8; 16],
        text: String,
        phrase: String,
    },
    /// The operation was refused before any write.
    Refused(String),
    /// The result was checked on an independent read-only reopen.
    Verified(String),
    /// A write may have happened. Reinspect before proceeding.
    Uncertain(String),
}

// The service also compares the exact phrase to its private token. This
// check only prevents two interpretations of the same wire representation.
fn valid(ticket: &[u8; 16], phrase: &str) -> bool {
    *ticket != [0; 16]
        && (phrase.is_empty()
            || phrase.strip_prefix("REWIND ").is_some_and(|s| {
                s.len() == 9
                    && s.bytes().enumerate().all(|(i, b)| {
                        if i == 4 {
                            b == b'-'
                        } else {
                            matches!(b, b'0'..=b'9' | b'A'..=b'F')
                        }
                    })
            }))
}

fn consent(r: &mut Reader<'_>) -> Result<([u8; 16], String), Status> {
    let ticket = r.take(16)?.try_into().map_err(|_| BAD_MESSAGE)?;
    let phrase = r.str16(PHRASE_MAX)?;
    if !valid(&ticket, phrase) {
        return Err(BAD_MESSAGE);
    }
    Ok((ticket, phrase.into()))
}

impl<'a> Body<'a> for ActionAsk {
    const ORDINAL: u32 = ACTION;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        match self {
            Self::Review(Change::Keep) => w.u8(1),
            Self::Review(Change::Reinstall) => w.u8(5),
            Self::Review(Change::Discard) => w.u8(2),
            Self::Review(Change::Rewind(root)) if root.commit != 0 && root.digest != [0; 32] => {
                w.u8(3)?;
                w.u64(root.commit)?;
                w.bytes(&root.digest)
            }
            Self::Apply { ticket, typed } if valid(ticket, typed) => {
                w.u8(4)?;
                w.bytes(ticket)?;
                w.str16(typed, PHRASE_MAX)
            }
            _ => Err(BAD_MESSAGE),
        }
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        Ok(match r.u8()? {
            1 => Self::Review(Change::Keep),
            2 => Self::Review(Change::Discard),
            5 => Self::Review(Change::Reinstall),
            3 => {
                let root = RootRef {
                    commit: r.u64()?,
                    digest: r.take(32)?.try_into().map_err(|_| BAD_MESSAGE)?,
                };
                if root.commit == 0 || root.digest == [0; 32] {
                    return Err(BAD_MESSAGE);
                }
                Self::Review(Change::Rewind(root))
            }
            4 => {
                let (ticket, typed) = consent(r)?;
                Self::Apply { ticket, typed }
            }
            _ => return Err(BAD_MESSAGE),
        })
    }
}
codec!(ActionAsk);

impl<'a> Body<'a> for ActionReply {
    const ORDINAL: u32 = ACTION;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        let (tag, text) = match self {
            Self::Review { text, .. } => (1, text),
            Self::Refused(text) => (2, text),
            Self::Verified(text) => (3, text),
            Self::Uncertain(text) => (4, text),
        };
        if !text_ok(text) {
            return Err(BAD_MESSAGE);
        }
        w.u8(tag)?;
        if let Self::Review { ticket, phrase, .. } = self {
            if !valid(ticket, phrase) {
                return Err(BAD_MESSAGE);
            }
            w.bytes(ticket)?;
            w.str16(phrase, PHRASE_MAX)?;
        }
        w.str16(text, TEXT_MAX)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let tag = r.u8()?;
        let review = if tag == 1 { Some(consent(r)?) } else { None };
        let text = r.str16(TEXT_MAX)?;
        if !text_ok(text) {
            return Err(BAD_MESSAGE);
        }
        let text = text.into();
        Ok(match (tag, review) {
            (1, Some((ticket, phrase))) => Self::Review {
                ticket,
                phrase,
                text,
            },
            (2, None) => Self::Refused(text),
            (3, None) => Self::Verified(text),
            (4, None) => Self::Uncertain(text),
            _ => return Err(BAD_MESSAGE),
        })
    }
}
codec!(ActionReply);
