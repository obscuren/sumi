//! The model service's protocol (assistant design §4.1), served by `llmd` on `/svc/llm`
//! ([`PATH`]).
//!
//! # Order
//!
//! A client opens [`PATH`] and sends one request at a time, waiting for its reply before the
//! next. It may close the connection at any moment. [`List`] is answered with [`Models`] at any
//! point between requests, and changes nothing.
//!
//! A connection carries one question:
//!
//! 1. The conversation, oldest first, as [`Turn`] messages. A turn whose text does not fit one
//!    message goes in parts, each with `more` set but the last, all with the same role. Each
//!    part is UTF-8 on its own, so the text is cut between characters. A turn may be empty, and
//!    counts as one.
//! 2. [`Ask`], which names a model. There must be a turn before it, and no turn unfinished.
//! 3. [`Next`], once for every [`Piece`] of the answer, until [`Piece::End`] or
//!    [`Piece::Failed`]. The client pulls, so a slow client holds back the model and no queue
//!    can overflow.
//!
//! An [`Ask`] without a name goes to the default model. If the administrator's list names no
//! default, that is `NOT_FOUND`, as is a name that is not in the list. If it names one that cannot
//! be used, that is told like any other such model: `OK`, and then [`Piece::Failed`].
//!
//! [`Turn`] and [`Ask`] are answered with a bare `OK` header. `OK` to [`Ask`] only says that
//! the question was taken: a model in the administrator's list that cannot be used, a list that
//! cannot be read, or a server that cannot be reached, comes as [`Piece::Failed`], as the first
//! piece.
//!
//! # Limits
//!
//! - [`TURNS_MAX`] counts turns, not messages, and is checked at a turn's first part.
//! - [`QUESTION_MAX`] counts the bytes of text of all parts and roles, and is checked at every
//!   part.
//! - A question that is not asked within 60 seconds of its first [`Turn`] ends as after a refusal:
//!   what was sent is dropped, and the next request but [`List`] gets `INVALID`. A connection
//!   without a [`Turn`] may wait.
//! - An answer that reaches [`ANSWER_MAX`] ends with `End { cut_short: true }`.
//! - The service bounds how long a [`Next`] waits, so a client needs no time limit of its own.
//!   An answer that nobody reads for long is ended, and the next [`Next`] gets
//!   [`Piece::Failed`].
//!
//! # Statuses
//!
//! Every reply that is not `OK` is a bare status header, and a status is for a program to act
//! on. What a person should read comes as [`Piece::Failed`] with text instead.
//! - `NOT_FOUND`: there is no such model in the administrator's list.
//! - `BUSY`: clears by waiting. An answer for the same user is under way, or too many answers
//!   are, or too many bytes of questions are being sent. To an open of [`PATH`]: the user, or all
//!   users together, have too many connections.
//! - `INVALID` (`from_error(Error::Invalid)`): a request that this order does not allow (such as a
//!   part with another role, or an [`Ask`] with no turn or an unfinished one), or a [`Turn`] that
//!   passes [`TURNS_MAX`] or [`QUESTION_MAX`]. It is refused when it arrives, and trying again
//!   cannot help.
//! - `BAD_MESSAGE`: a body that cannot be read.
//! - `UNSUPPORTED`: an ordinal that the service does not know. It does not end the question.
//!
//! Any status but `OK` to [`Turn`], [`Ask`] or [`Next`] ends the question: what was sent is
//! dropped, an answer under way is cancelled, and a [`Next`] that was waiting gets `INVALID`
//! too. After that, and after [`Piece::End`] or [`Piece::Failed`], the connection takes no more
//! [`Turn`], [`Ask`] or [`Next`] (`INVALID`). To try again, a client opens a new one.
//!
//! Closing the connection cancels the question, at any point.
//!
//! # Form and growth
//!
//! The codec checks the form of one message: lengths, counts, and in [`Models`] the names and
//! the default. The order and the limits over a whole question and answer are `llmd`'s to
//! hold. No message carries handles.
//!
//! The ordinals `0x1a00` to `0x1a0f` are this protocol's. An older client refuses a kind of
//! [`Piece`] it does not know, so a new kind is only sent to a client that asked for it with a
//! new request.

use alloc::string::String;
use alloc::vec::Vec;

use crate::header::{Body, HEADER_LEN, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, Status};

/// The path a client opens through its view.
pub const PATH: &str = "/svc/llm";

/// [`List`] and its reply [`Models`].
pub const LIST: u32 = 0x1a00;
/// [`Turn`].
pub const TURN: u32 = 0x1a01;
/// [`Ask`].
pub const ASK: u32 = 0x1a02;
/// [`Next`] and its reply [`Piece`].
pub const NEXT: u32 = 0x1a03;

/// The longest name of a model, in bytes.
pub const NAME_MAX: usize = 32;
/// The longest [`Model::place`], in bytes.
pub const PLACE_MAX: usize = 64;
/// The most models in a [`Models`].
pub const MODELS_MAX: usize = 32;
/// The most text in one [`Turn`] message, in bytes.
pub const TURN_TEXT_MAX: usize = 32 * 1024;
/// The most turns in a conversation. A turn sent in parts is one.
pub const TURNS_MAX: usize = 256;
/// The most text in a conversation, in bytes.
pub const QUESTION_MAX: usize = 256 * 1024;
/// The most text in an answer, in bytes.
pub const ANSWER_MAX: usize = 256 * 1024;
/// The most text in a [`Piece::Text`], in bytes.
pub const PIECE_MAX: usize = 16 * 1024;
/// The most text in a [`Piece::Failed`], in bytes.
pub const WHY_MAX: usize = 1024;
/// The longest reply, in bytes: a [`Piece::Text`] that is full, after its kind and the length of
/// its text.
pub const REPLY_MAX: usize = HEADER_LEN + 3 + PIECE_MAX;
// The other replies are shorter. A model in a `Models` has two texts, a length for each, and two
// flags.
const _: () = assert!(1 + MODELS_MAX * (4 + NAME_MAX + PLACE_MAX) < PIECE_MAX);
const _: () = assert!(WHY_MAX < PIECE_MAX);

/// Whether `c` cannot be seen, or only sets the direction of the text around it. Neither may be in
/// what a person reads to know whom they ask, or why that failed: the service sends none in a
/// [`Model::place`] or a [`Piece::Failed`], and a client shows none, of an answer either. Control
/// characters are not among them. Nor are the joiners U+200C and U+200D, which joined emoji and
/// some scripts need.
pub fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{200b}'
            | '\u{200e}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

empty_message!(
    /// Asks which models there are.
    List = LIST
);

/// One model a client may ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// What [`Ask`] calls it: 1 to [`NAME_MAX`] bytes, unlike any other in its list.
    pub name: String,
    /// The computer it runs on, as a person reads it, at most [`PLACE_MAX`] bytes.
    pub place: String,
    /// It runs on this computer, so what is asked does not leave it.
    pub here: bool,
    /// The one an [`Ask`] without a name goes to.
    pub default: bool,
}

/// The reply to [`List`] on `OK`: 0 to [`MODELS_MAX`] models, each with a name of its own. At
/// most one is the default. None is when the administrator's list names no usable default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Models {
    /// The models.
    pub models: Vec<Model>,
}

/// Whether an [`Ask`] can pick each of `models` apart: every one has a name, no two the same
/// one, and at most one is the default. Called on 32 models at most.
fn can_be_told_apart(models: &[Model]) -> bool {
    models.iter().filter(|m| m.default).count() <= 1
        && models.iter().enumerate().all(|(i, m)| {
            !m.name.is_empty() && models[..i].iter().all(|other| other.name != m.name)
        })
}

impl<'a> Body<'a> for Models {
    const ORDINAL: u32 = LIST;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.models.len() > MODELS_MAX || !can_be_told_apart(&self.models) {
            return Err(BAD_MESSAGE);
        }
        // At most 32: fits.
        w.u8(self.models.len() as u8)?;
        self.models.iter().try_for_each(|m| {
            w.str8(&m.name, NAME_MAX)?;
            w.str8(&m.place, PLACE_MAX)?;
            w.bool(m.here)?;
            w.bool(m.default)
        })
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let n = usize::from(r.u8()?);
        if n > MODELS_MAX {
            return Err(BAD_MESSAGE);
        }
        let models = (0..n)
            .map(|_| {
                Ok(Model {
                    name: r.str8(NAME_MAX)?.into(),
                    place: r.str8(PLACE_MAX)?.into(),
                    here: r.bool()?,
                    default: r.bool()?,
                })
            })
            .collect::<Result<Vec<_>, Status>>()?;
        if !can_be_told_apart(&models) {
            return Err(BAD_MESSAGE);
        }
        Ok(Models { models })
    }
}

codec!(Models);

/// Who a turn's text is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Instructions to the model.
    System = 0,
    /// The person.
    User = 1,
    /// The model, earlier in the conversation.
    Assistant = 2,
}

/// One turn of the conversation, or a part of one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    /// Who the text is from.
    pub role: Role,
    /// The next [`Turn`] continues this one.
    pub more: bool,
    /// At most [`TURN_TEXT_MAX`] bytes.
    pub text: String,
}

impl<'a> Body<'a> for Turn {
    const ORDINAL: u32 = TURN;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(self.role as u8)?;
        w.bool(self.more)?;
        w.str16(&self.text, TURN_TEXT_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let role = match r.u8()? {
            0 => Role::System,
            1 => Role::User,
            2 => Role::Assistant,
            _ => return Err(BAD_MESSAGE),
        };
        Ok(Turn {
            role,
            more: r.bool()?,
            text: r.str16(TURN_TEXT_MAX)?.into(),
        })
    }
}

codec!(Turn);

/// Asks a model to answer the turns sent so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    /// A [`Model::name`], or empty for the default. At most [`NAME_MAX`] bytes.
    pub model: String,
}

impl<'a> Body<'a> for Ask {
    const ORDINAL: u32 = ASK;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(&self.model, NAME_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Ask {
            model: r.str8(NAME_MAX)?.into(),
        })
    }
}

codec!(Ask);

empty_message!(
    /// Asks for the next piece of the answer.
    Next = NEXT
);

/// The kinds of a [`Piece`], its first byte.
const TEXT: u8 = 0;
const THINKING: u8 = 1;
const END: u8 = 2;
const FAILED: u8 = 3;

/// The reply to [`Next`] on `OK`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    /// More of the answer, at most [`PIECE_MAX`] bytes.
    Text(String),
    /// The model is working and has no more text yet. It may come before the text and within it.
    /// What the model thinks is not passed on; this only tells a slow model from a dead one.
    Thinking,
    /// The answer is over.
    End {
        /// It stopped at a limit, not where the model meant to.
        cut_short: bool,
    },
    /// There will be no more of the answer. Why, for a person to read, at most [`WHY_MAX`]
    /// bytes.
    Failed(String),
}

impl<'a> Body<'a> for Piece {
    const ORDINAL: u32 = NEXT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        match self {
            Piece::Text(text) => {
                w.u8(TEXT)?;
                w.str16(text, PIECE_MAX)
            }
            Piece::Thinking => w.u8(THINKING),
            Piece::End { cut_short } => {
                w.u8(END)?;
                w.bool(*cut_short)
            }
            Piece::Failed(why) => {
                w.u8(FAILED)?;
                w.str16(why, WHY_MAX)
            }
        }
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        match r.u8()? {
            TEXT => Ok(Piece::Text(r.str16(PIECE_MAX)?.into())),
            THINKING => Ok(Piece::Thinking),
            END => Ok(Piece::End {
                cut_short: r.bool()?,
            }),
            FAILED => Ok(Piece::Failed(r.str16(WHY_MAX)?.into())),
            _ => Err(BAD_MESSAGE),
        }
    }
}

codec!(Piece);

#[cfg(test)]
mod tests {
    //! Round trips, refusals, the pinned layouts, the largest messages, and 10 000 seeded
    //! random inputs per decoder (the pattern of `dns.rs`).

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

    fn model(name: &str, default: bool) -> Model {
        Model {
            name: name.into(),
            place: "My Mac".into(),
            here: false,
            default,
        }
    }

    #[test]
    fn what_cannot_be_seen_is_known() {
        let unseen = "\u{ad}\u{61c}\u{200b}\u{200e}\u{200f}\u{202a}\u{202e}\u{2060}\u{206f}\u{feff}\u{e0000}\u{e007f}";
        assert!(unseen.chars().all(is_unseen));
        // Joiners, control characters, and the neighbours of those above.
        let others =
            "\u{200c}\u{200d}\n\u{1b} \u{ae}\u{61b}\u{2010}\u{2029}\u{202f}\u{2070}\u{e0080}é";
        assert!(!others.chars().any(is_unseen));
    }

    /// A list of [`MODELS_MAX`] models with the longest names and places.
    fn most_models() -> Models {
        Models {
            models: (0..MODELS_MAX)
                .map(|i| Model {
                    name: std::format!("{i:n>NAME_MAX$}"),
                    place: "p".repeat(PLACE_MAX),
                    here: true,
                    default: i == 0,
                })
                .collect(),
        }
    }

    #[test]
    fn model_round_trips() {
        assert_eq!(PATH, "/svc/llm");
        assert_eq!((LIST, TURN, ASK, NEXT), (0x1a00, 0x1a01, 0x1a02, 0x1a03));
        assert_eq!((NAME_MAX, PLACE_MAX, MODELS_MAX), (32, 64, 32));
        assert_eq!((TURN_TEXT_MAX, TURNS_MAX), (32 * 1024, 256));
        assert_eq!((QUESTION_MAX, ANSWER_MAX), (256 * 1024, 256 * 1024));
        assert_eq!((PIECE_MAX, WHY_MAX), (16 * 1024, 1024));

        check(
            8001,
            |b| List.encode(b),
            |b| List::decode(b).map(|d| d == List),
        );
        check(
            8002,
            |b| Next.encode(b),
            |b| Next::decode(b).map(|d| d == Next),
        );

        let lists = [
            Models { models: vec![] },
            Models {
                models: vec![model("mac", false)],
            },
            Models {
                models: vec![
                    model("mac", false),
                    Model {
                        name: "local".into(),
                        place: "this computer".into(),
                        here: true,
                        default: true,
                    },
                ],
            },
        ];
        for (seed, msg) in (8010..).zip(lists) {
            check(
                seed,
                |b| msg.encode(b),
                |b| Models::decode(b).map(|d| d == msg),
            );
        }
        for (seed, role, more, text) in [
            (8020, Role::System, false, "be short"),
            (8021, Role::User, true, "why is the sky blue \u{e9}"),
            (8022, Role::Assistant, false, ""),
        ] {
            let msg = Turn {
                role,
                more,
                text: text.into(),
            };
            check(
                seed,
                |b| msg.encode(b),
                |b| Turn::decode(b).map(|d| d == msg),
            );
        }
        for (seed, name) in [(8030, ""), (8031, "mac")] {
            let msg = Ask { model: name.into() };
            check(
                seed,
                |b| msg.encode(b),
                |b| Ask::decode(b).map(|d| d == msg),
            );
        }
        let pieces = [
            Piece::Text("blue".into()),
            Piece::Thinking,
            Piece::End { cut_short: false },
            Piece::End { cut_short: true },
            Piece::Failed("cannot reach My Mac".into()),
        ];
        for (seed, msg) in (8040..).zip(pieces) {
            check(
                seed,
                |b| msg.encode(b),
                |b| Piece::decode(b).map(|d| d == msg),
            );
        }

        // Requests go out with their own ordinal, txid 0, no flags; a reply with its
        // request's.
        let mut buf = vec![0u8; 512];
        let sent = [
            (LIST, List.encode(&mut buf), buf.clone()),
            (
                LIST,
                Models { models: vec![] }.encode(&mut buf),
                buf.clone(),
            ),
            (
                TURN,
                Turn {
                    role: Role::User,
                    more: false,
                    text: String::new(),
                }
                .encode(&mut buf),
                buf.clone(),
            ),
            (ASK, Ask { model: "".into() }.encode(&mut buf), buf.clone()),
            (NEXT, Next.encode(&mut buf), buf.clone()),
            (NEXT, Piece::Thinking.encode(&mut buf), buf.clone()),
        ];
        for (ordinal, n, buf) in sent {
            assert_eq!(Header::decode(&buf[..n.unwrap()]), Ok(Header::new(ordinal)));
        }
    }

    /// The largest of each message fits one, and comes back.
    #[test]
    fn model_largest_messages_fit() {
        let mut buf = vec![0u8; MSG_MAX_BYTES];

        let turn = Turn {
            role: Role::User,
            more: true,
            text: "a".repeat(TURN_TEXT_MAX),
        };
        let n = turn.encode(&mut buf).unwrap();
        assert_eq!(Turn::decode(&buf[..n]), Ok(turn));

        for piece in [
            Piece::Text("a".repeat(PIECE_MAX)),
            Piece::Failed("a".repeat(WHY_MAX)),
        ] {
            let n = piece.encode(&mut buf).unwrap();
            assert_eq!(Piece::decode(&buf[..n]), Ok(piece));
        }

        let models = most_models();
        let n = models.encode(&mut buf).unwrap();
        assert_eq!(Models::decode(&buf[..n]), Ok(models));
    }

    /// A message of `ordinal` with `body`, made by hand.
    fn raw(ordinal: u32, body: &[u8]) -> Vec<u8> {
        let mut m = vec![0u8; HEADER_LEN];
        Header::new(ordinal).encode(&mut m).unwrap();
        m.extend_from_slice(body);
        m
    }

    /// `len` bytes of text after a two-byte length, after `head`.
    fn with_str16(head: &[u8], len: usize) -> Vec<u8> {
        let mut body = head.to_vec();
        body.extend((len as u16).to_le_bytes());
        body.extend(core::iter::repeat_n(b'a', len));
        body
    }

    /// The body of a `Models` of `n` copies of one entry.
    fn list_of(n: usize, name: usize, place: usize, here: u8, default: u8) -> Vec<u8> {
        let mut body = vec![n as u8];
        for i in 0..n {
            // Each entry's name starts with another byte: two of one name are refused.
            body.push(name as u8);
            body.extend((0..name).map(|at| if at == 0 { b'A' + i as u8 } else { b'n' }));
            body.push(place as u8);
            body.extend(core::iter::repeat_n(b'p', place));
            body.extend([here, default]);
        }
        body
    }

    #[test]
    fn model_refuses_oversize() {
        let mut buf = vec![0u8; MSG_MAX_BYTES];

        let turn = Turn {
            role: Role::User,
            more: false,
            text: "a".repeat(TURN_TEXT_MAX + 1),
        };
        assert_eq!(turn.encode(&mut buf), Err(BAD_MESSAGE));
        let ask = Ask {
            model: "a".repeat(NAME_MAX + 1),
        };
        assert_eq!(ask.encode(&mut buf), Err(BAD_MESSAGE));
        for piece in [
            Piece::Text("a".repeat(PIECE_MAX + 1)),
            Piece::Failed("a".repeat(WHY_MAX + 1)),
        ] {
            assert_eq!(piece.encode(&mut buf), Err(BAD_MESSAGE));
        }
        let mut many = most_models();
        many.models.push(model("one-more", false));
        assert_eq!(many.encode(&mut buf), Err(BAD_MESSAGE));
        let long_name = Models {
            models: vec![model(&"a".repeat(NAME_MAX + 1), false)],
        };
        assert_eq!(long_name.encode(&mut buf), Err(BAD_MESSAGE));
        let mut long_place = model("mac", false);
        long_place.place = "a".repeat(PLACE_MAX + 1);
        let long_place = Models {
            models: vec![long_place],
        };
        assert_eq!(long_place.encode(&mut buf), Err(BAD_MESSAGE));
        let two_defaults = Models {
            models: vec![model("a", true), model("b", true)],
        };
        assert_eq!(two_defaults.encode(&mut buf), Err(BAD_MESSAGE));
        let nameless = Models {
            models: vec![model("", false)],
        };
        assert_eq!(nameless.encode(&mut buf), Err(BAD_MESSAGE));
        let namesakes = Models {
            models: vec![model("a", false), model("b", false), model("a", false)],
        };
        assert_eq!(namesakes.encode(&mut buf), Err(BAD_MESSAGE));

        // Made by hand, the decoders refuse them too.
        let turn = |body: &[u8]| Turn::decode(&raw(TURN, body));
        assert!(turn(&with_str16(&[1, 0], TURN_TEXT_MAX)).is_ok());
        assert_eq!(
            turn(&with_str16(&[1, 0], TURN_TEXT_MAX + 1)),
            Err(BAD_MESSAGE)
        );
        // An unknown role, a `more` that is no boolean, text that is not UTF-8.
        assert_eq!(turn(&[3, 0, 0, 0]), Err(BAD_MESSAGE));
        assert_eq!(turn(&[1, 2, 0, 0]), Err(BAD_MESSAGE));
        assert_eq!(turn(&[1, 0, 2, 0, 0xFF, 0xFE]), Err(BAD_MESSAGE));

        let mut body = vec![(NAME_MAX + 1) as u8];
        body.extend(core::iter::repeat_n(b'a', NAME_MAX + 1));
        assert_eq!(Ask::decode(&raw(ASK, &body)), Err(BAD_MESSAGE));
        assert_eq!(Ask::decode(&raw(ASK, &[1, 0xFF])), Err(BAD_MESSAGE));

        let piece = |body: &[u8]| Piece::decode(&raw(NEXT, body));
        assert_eq!(piece(&with_str16(&[0], PIECE_MAX + 1)), Err(BAD_MESSAGE));
        assert_eq!(piece(&with_str16(&[3], WHY_MAX + 1)), Err(BAD_MESSAGE));
        // An unknown kind, a `cut_short` that is no boolean, text that is not UTF-8.
        assert_eq!(piece(&[4]), Err(BAD_MESSAGE));
        assert_eq!(piece(&[2, 2]), Err(BAD_MESSAGE));
        assert_eq!(piece(&[0, 1, 0, 0xFF]), Err(BAD_MESSAGE));
        assert_eq!(piece(&[3, 1, 0, 0xFF]), Err(BAD_MESSAGE));

        let list = |body: &[u8]| Models::decode(&raw(LIST, body));
        assert!(list(&list_of(MODELS_MAX, 1, 1, 0, 0)).is_ok());
        assert_eq!(list(&list_of(MODELS_MAX + 1, 1, 1, 0, 0)), Err(BAD_MESSAGE));
        assert_eq!(list(&list_of(1, NAME_MAX + 1, 1, 0, 0)), Err(BAD_MESSAGE));
        assert_eq!(list(&list_of(1, 1, PLACE_MAX + 1, 0, 0)), Err(BAD_MESSAGE));
        assert_eq!(list(&list_of(1, 1, 1, 2, 0)), Err(BAD_MESSAGE));
        assert_eq!(list(&list_of(1, 1, 1, 0, 2)), Err(BAD_MESSAGE));
        assert_eq!(list(&list_of(2, 1, 1, 0, 1)), Err(BAD_MESSAGE));
        assert_eq!(list(&[1, 1, 0xFF, 0, 0, 0]), Err(BAD_MESSAGE));
        // No name, and one name twice.
        assert_eq!(list(&list_of(1, 0, 1, 0, 0)), Err(BAD_MESSAGE));
        assert_eq!(
            list(&[2, 1, b'm', 0, 0, 0, 1, b'm', 0, 0, 0]),
            Err(BAD_MESSAGE)
        );
    }

    /// The layouts, pinned: a role (u8), `more` (u8), then the text after its two-byte
    /// length; a piece's kind (u8) and what it carries; a list's count (u8), then each
    /// model's name and place after one-byte lengths, `here` and `default`.
    #[test]
    fn model_fixed_bytes() {
        let mut buf = vec![0u8; 64];
        let n = Turn {
            role: Role::User,
            more: false,
            text: "ab".into(),
        }
        .encode(&mut buf)
        .unwrap();
        assert_eq!(
            &buf[..n],
            &[
                0, 0, 0, 0, // txid
                0x01, 0x1a, 0, 0, // ordinal 0x1a01
                0, 0, 0, 0, // status OK
                0, 0, 0, 0, // flags
                1, 0, 2, 0, b'a', b'b',
            ][..]
        );
        let n = Turn {
            role: Role::Assistant,
            more: true,
            text: "a".into(),
        }
        .encode(&mut buf)
        .unwrap();
        assert_eq!(&buf[HEADER_LEN..n], &[2, 1, 1, 0, b'a'][..]);
        for (piece, body) in [
            (Piece::Text("a".into()), &[0, 1, 0, b'a'][..]),
            (Piece::Thinking, &[1]),
            (Piece::End { cut_short: true }, &[2, 1]),
            (Piece::Failed("a".into()), &[3, 1, 0, b'a']),
        ] {
            let n = piece.encode(&mut buf).unwrap();
            assert_eq!(&buf[HEADER_LEN..n], body);
        }
        for (role, byte) in [(Role::System, 0), (Role::User, 1), (Role::Assistant, 2)] {
            assert_eq!(role as u8, byte);
        }
        let n = Models {
            models: vec![Model {
                name: "m".into(),
                place: "pl".into(),
                here: false,
                default: true,
            }],
        }
        .encode(&mut buf)
        .unwrap();
        assert_eq!(&buf[HEADER_LEN..n], &[1, 1, b'm', 2, b'p', b'l', 0, 1][..]);
        let n = Ask { model: "m".into() }.encode(&mut buf).unwrap();
        assert_eq!(&buf[HEADER_LEN..n], &[1, b'm'][..]);
    }

    /// Whether `input` decodes; if it does, the message encodes to the same ordinal and body.
    /// `txid` and `status` are the caller's, not the message's.
    fn encodes_back<T>(
        input: &[u8],
        decode: fn(&[u8]) -> Result<T, Status>,
        encode: fn(&T, &mut [u8]) -> Result<usize, Status>,
    ) -> bool {
        let Ok(msg) = decode(input) else {
            return false;
        };
        let mut buf = vec![0u8; MSG_MAX_BYTES];
        let n = encode(&msg, &mut buf).expect("what decodes encodes");
        assert_eq!(&buf[4..8], &input[4..8], "{input:?}");
        assert_eq!(&buf[HEADER_LEN..n], &input[HEADER_LEN..], "{input:?}");
        true
    }

    /// Bare random bytes, random bodies after each message's header, and damaged messages
    /// never panic any decoder, and what decodes encodes to the same bytes.
    #[test]
    fn model_random_bytes_never_panic() {
        let mut rng = Rng(8100);
        // How many inputs each decoder took, to show that the comparison ran.
        let mut taken = [0usize; 6];
        let mut decode = |input: &[u8]| {
            let took = [
                encodes_back(input, List::decode, List::encode),
                encodes_back(input, Models::decode, Models::encode),
                encodes_back(input, Turn::decode, Turn::encode),
                encodes_back(input, Ask::decode, Ask::encode),
                encodes_back(input, Next::decode, Next::encode),
                encodes_back(input, Piece::decode, Piece::encode),
            ];
            for (count, took) in taken.iter_mut().zip(took) {
                *count += usize::from(took);
            }
        };
        let models: &[u8] = &[2, 1, b'm', 1, b'p', 0, 1, 1, b'n', 0, 1, 0];
        let seeds: [(u32, &[u8]); 6] = [
            (LIST, &[]),
            (LIST, models),
            (TURN, &[1, 1, 2, 0, b'a', b'b']),
            (ASK, &[1, b'm']),
            (NEXT, &[]),
            (NEXT, &[3, 1, 0, b'a']),
        ];
        for _ in 0..FUZZ_INPUTS {
            for ordinal in [LIST, TURN, ASK, NEXT] {
                let len = rng.below(300);
                decode(&raw(ordinal, &rng.bytes(len)));
            }
            for (ordinal, body) in seeds {
                let mut body = body.to_vec();
                if !body.is_empty() {
                    let at = rng.below(body.len());
                    body[at] = rng.next() as u8;
                }
                decode(&raw(ordinal, &body));
            }
            let len = rng.below(64);
            decode(&rng.bytes(len));
        }
        assert!(taken.iter().all(|&n| n > 0), "{taken:?}");
    }
}
