//! The model service's protocol (assistant design §4.1), served by `llmd` on `/svc/llm`
//! ([`PATH`]).
//!
//! # Order
//!
//! A client opens [`PATH`] and sends one request at a time, waiting for its reply before the
//! next. It may close the connection at any moment. [`List`] is answered with [`Models`] at any
//! point between requests, and [`ListDetails`] with [`ModelDetails`]. Neither changes anything.
//!
//! | Ordinal | Request | Reply |
//! |---|---|---|
//! | `0x1a00` | [`List`] | [`Models`] |
//! | `0x1a01` | [`Turn`] | the header |
//! | `0x1a02` | [`Ask`] | the header |
//! | `0x1a03` | [`Next`] | [`Piece`] |
//! | `0x1a04` | [`Tool`] | the header |
//! | `0x1a05` | [`Called`] | the header |
//! | `0x1a06` | [`CallResult`] | the header |
//! | `0x1a07` | [`ListDetails`] | [`ModelDetails`] |
//!
//! A connection carries one question:
//!
//! 1. The tools that the model may call, if there are any, each as a [`Tool`] with a name of its
//!    own.
//! 2. The conversation, oldest first, as [`Turn`] messages. A turn whose text does not fit one
//!    message goes in parts, each with `more` set but the last, all with the same role. Each
//!    part is UTF-8 on its own, so the text is cut between characters. A turn may be empty, and
//!    counts as one.
//! 3. [`Ask`], which names a model, and may say what the person was told of where it runs.
//!    There must be a turn before it, and no turn or result unfinished.
//! 4. [`Next`], once for every [`Piece`] of the answer, until [`Piece::End`] or
//!    [`Piece::Failed`]. The client pulls, so a slow client holds back the model and no queue
//!    can overflow.
//!
//! # Tools
//!
//! A model that calls a tool ends its answer there. The service gives the calls of an answer after
//! all its text, as [`Piece::Call`], and then [`Piece::End`]. It runs nothing. The client does, and
//! asks again on a new connection, with the calls and their results in the conversation:
//!
//! - All [`Called`] of an answer come right after its turn, which is the assistant's. That turn can
//!   be empty.
//! - Then come their [`CallResult`]s, one for each call, before the next [`Turn`]. A result goes in
//!   parts like a turn, all with the same number. The service refuses one without its call. It does
//!   not look for calls without a result, which a model's server may refuse.
//!
//! The service numbers the calls of one answer from 1. In a question the numbers are the client's
//! own: no two calls of a question have the same one, and a result has that of its call.
//!
//! What a model sends as a call can be broken: without a name, too long, or no call at all for its
//! server. Then the client gets [`Piece::BrokenCall`] and none of the answer's calls. An `error`
//! event in the server's stream is told so too, as some have no other way to say that a call was
//! broken. The service does not look whether the tool of a call was offered, or at its arguments.
//!
//! An [`Ask`] without a name goes to the default model. If the administrator's list names no
//! default, that is `NOT_FOUND`, as is a name that is not in the list. If it names one that cannot
//! be used, that is told like any other such model: `OK`, and then [`Piece::Failed`].
//!
//! The administrator's list can change between the moment a person reads where a question goes and
//! the [`Ask`]. So a client that has shown a place sends it along ([`Ask::place`]), with the
//! [`Model::mark`] that came with it. If the model is at another place now, or another server or
//! model stands behind the same words, the answer is `CHANGED`, and nothing of the question has left
//! the service.
//!
//! [`Tool`], [`Turn`], [`Called`], [`CallResult`] and [`Ask`] are answered with a bare `OK` header. `OK` to [`Ask`] only says that
//! the question was taken: a model in the administrator's list that cannot be used, a list that
//! cannot be read, or a server that cannot be reached, comes as [`Piece::Failed`], as the first
//! piece.
//!
//! # Limits
//!
//! - [`TURNS_MAX`] counts turns, not messages, and is checked at a turn's first part.
//! - [`QUESTION_MAX`] counts the bytes of text of all parts and roles, of the results, of the names
//!   and arguments of the calls, and of all three texts of the tools. It is checked at every message.
//! - A question has at most [`TOOLS_MAX`] tools, [`CALLS_MAX`] calls after one turn, and
//!   [`QUESTION_CALLS_MAX`] calls in all.
//! - A question that is not asked within 60 seconds of its first [`Tool`] or [`Turn`] ends as after a
//!   refusal: what was sent is dropped, and the next request but [`List`] and [`ListDetails`] gets
//!   `INVALID`. A connection without either may wait.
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
//! - `CHANGED`: the model may not be the one that the [`Ask`] announced: it has another place or
//!   another mark. A client asks for the models again, and the person has to see what they say now
//!   before the question is sent once more. The words can be the same as before.
//! - `BUSY`: clears by waiting. Too many answers are under way, for the same user or for all
//!   together, or too many bytes of questions are being sent. After an answer was cancelled the
//!   next question is taken at once, unless all four places are taken. After several it can be
//!   refused, until the service is done with them. To an open of [`PATH`]: the user, or all users
//!   together, have too many connections.
//! - `INVALID` (`from_error(Error::Invalid)`): a request that this order does not allow (such as a
//!   part with another role, an [`Ask`] with no turn or an unfinished one, or a [`Tool`] after a
//!   turn), a message that passes a limit of the question, or a [`Tool`] whose schema is no JSON
//!   object. It is refused when it arrives, and trying again cannot help.
//! - `BAD_MESSAGE`: a body that cannot be read.
//! - `UNSUPPORTED`: an ordinal that the service does not know. It does not end the question. An older
//!   service says so to [`ListDetails`], and then no model has tools.
//!
//! Any other status but `OK` ends the question, unless it is the reply to [`List`] or
//! [`ListDetails`]: what was sent is dropped, an answer under way is cancelled, and a [`Next`] that
//! was waiting gets `INVALID` too. After that, and after [`Piece::End`] or [`Piece::Failed`], the
//! connection takes no more requests of a question (`INVALID`). To try again, a client opens a new
//! one.
//!
//! Closing the connection cancels the question, at any point.
//!
//! # Form and growth
//!
//! The codec checks the form of one message: lengths, counts, in [`Models`] and [`ModelDetails`] the
//! names, in [`Models`] the default, the letters of a [`Tool`]'s name, and that no reason, no place
//! and no name of a call is empty. The order and the limits over a whole question and answer are
//! `llmd`'s to hold. No message carries handles.
//!
//! The ordinals `0x1a00` to `0x1a0f` are this protocol's. An older client refuses a kind of
//! [`Piece`] it does not know, so a new kind only goes to a client that has shown that it knows it,
//! with a request that an older one does not send. [`Piece::Call`] and [`Piece::BrokenCall`] go to a
//! client that sent a [`Tool`] in the same question.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use sumi_abi::MSG_MAX_BYTES;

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
/// [`Tool`].
pub const TOOL: u32 = 0x1a04;
/// [`Called`].
pub const CALLED: u32 = 0x1a05;
/// [`CallResult`].
pub const RESULT: u32 = 0x1a06;
/// [`ListDetails`] and its reply [`ModelDetails`].
pub const DETAILS: u32 = 0x1a07;

/// The longest name of a model, in bytes.
pub const NAME_MAX: usize = 32;
/// The longest [`Model::place`], in bytes.
pub const PLACE_MAX: usize = 64;
/// The most entries in a [`Models`]: models, and those that cannot be used.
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
/// The most text in a [`Piece::Failed`], and in each reason in a [`Models`], in bytes.
pub const WHY_MAX: usize = 1024;
/// The most tools in a question.
pub const TOOLS_MAX: usize = 16;
/// The longest name of a [`Tool`], and of the tool in a [`Call`], in bytes.
pub const TOOL_NAME_MAX: usize = 32;
/// The most text that tells a model what a [`Tool`] does, in bytes.
pub const TOOL_TEXT_MAX: usize = 1024;
/// The longest [`Tool::schema`], in bytes.
pub const SCHEMA_MAX: usize = 8 * 1024;
/// The most calls in one answer, and after one turn of a question.
pub const CALLS_MAX: usize = 16;
/// The most calls in a question: those of 8 full answers.
pub const QUESTION_CALLS_MAX: usize = 8 * CALLS_MAX;
/// The longest [`Call::arguments`], in bytes.
pub const ARGUMENTS_MAX: usize = 4096;
/// The longest [`Details::called`], in letters (`char`), each of up to 4 bytes.
pub const CALLED_MAX: usize = 64;
/// The most bytes of an [`Unusable`]: its two texts, after a length of one byte and one of two.
const UNUSABLE_MAX: usize = 1 + NAME_MAX + 2 + WHY_MAX;
// A `Model` is shorter: two texts, a length for each, two flags, and the mark.
const _: () = assert!(4 + NAME_MAX + PLACE_MAX + 8 < UNUSABLE_MAX);
/// The longest reply to [`List`], in bytes: two counts, as many entries as there may be, none of
/// which can be used, and the trouble after its flag and its length.
pub const LIST_MAX: usize = HEADER_LEN + 2 + MODELS_MAX * UNUSABLE_MAX + 1 + 2 + WHY_MAX;
/// The longest reply to [`Next`], in bytes: a [`Piece::Text`] that is full, after its kind and the
/// length of its text.
const PIECE_REPLY_MAX: usize = HEADER_LEN + 3 + PIECE_MAX;
const _: () = assert!(WHY_MAX < PIECE_MAX);
/// The longest reply, in bytes.
pub const REPLY_MAX: usize = if LIST_MAX > PIECE_REPLY_MAX {
    LIST_MAX
} else {
    PIECE_REPLY_MAX
};
const _: () = assert!(REPLY_MAX <= MSG_MAX_BYTES);
// The two other replies with a body: a full [`ModelDetails`], and a [`Piece::Call`].
const _: () =
    assert!(HEADER_LEN + 1 + MODELS_MAX * (1 + NAME_MAX + 2 + 2 + 4 * CALLED_MAX) <= REPLY_MAX);
const _: () = assert!(2 + 1 + TOOL_NAME_MAX + 2 + ARGUMENTS_MAX < PIECE_MAX);

/// Whether `c` cannot be seen, or only sets the direction of the text around it. Neither may be in
/// what a person reads to know whom they ask, or why that failed: the service sends none in a
/// [`Model::place`] or a [`Piece::Failed`], and a client shows none, of an answer either. Control
/// characters are not among them.
///
/// These are the characters with the property `Default_Ignorable_Code_Point` of Unicode 17, and
/// the marks around notes between lines, U+FFF9 to U+FFFB. Some with that property are not here,
/// because the visible text around them looks wrong without them: the joiners U+200C and U+200D,
/// which joined emoji and some scripts need, U+FE0E and U+FE0F, which choose between a sign as text
/// and as emoji, and U+180B to U+180D and U+180F, which choose the form of a Mongolian letter.
pub fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200e}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0d}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// `text` without what [`is_unseen`] names. Of the joiners and the selectors that it leaves out, at
/// most two in a row stay. Joined emoji need no more, and nobody would see a longer row, while a
/// model could read words from it.
pub fn seen(text: &str) -> impl Iterator<Item = char> {
    let mut row = 0;
    text.chars().filter(move |&c| {
        if is_unseen(c) {
            return false;
        }
        row = match c {
            '\u{200c}' | '\u{200d}' | '\u{fe0e}' | '\u{fe0f}' => row + 1,
            '\u{180b}'..='\u{180d}' | '\u{180f}' => row + 1,
            _ => 0,
        };
        row <= 2
    })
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
    /// The computer it runs on, as a person reads it: 1 to [`PLACE_MAX`] bytes.
    pub place: String,
    /// It runs on this computer, so what is asked does not leave it.
    pub here: bool,
    /// The one an [`Ask`] without a name goes to.
    pub default: bool,
    /// Stands for the server and the model there that a question goes to. It is another one when
    /// either is, and after the service was started again. It tells nothing else: not where the
    /// server is, and not whether two entries have the same one. Never 0.
    pub mark: u64,
}

/// An entry of the administrator's list that cannot be asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unusable {
    /// Its name in the list: 1 to [`NAME_MAX`] bytes, unlike any other in the same [`Models`].
    pub name: String,
    /// Why, for a person to read: 1 to [`WHY_MAX`] bytes.
    pub why: String,
}

/// The reply to [`List`] on `OK`. Its two lists hold 0 to [`MODELS_MAX`] entries together, each
/// with a name of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Models {
    /// The models. At most one is the default. None is when the administrator's list names no
    /// usable default.
    pub models: Vec<Model>,
    /// The entries that cannot be asked.
    pub unusable: Vec<Unusable>,
    /// What is wrong with the administrator's list as a whole, with its default, or with something
    /// in it that no name in the two lists stands for. For a person to read: 1 to [`WHY_MAX`]
    /// bytes. Only the weightiest is told. If the default is in `unusable`, its own reason is only
    /// there.
    pub trouble: Option<String>,
}

impl Models {
    /// Whether this can be sent, and an [`Ask`] can tell the entries apart: there are not too many,
    /// every one has a name, no two the same one, at most one is the default, and no place and no
    /// reason is empty. The names are only compared once there are [`MODELS_MAX`] at most.
    fn is_sound(&self) -> bool {
        let names = || {
            let models = self.models.iter().map(|m| &m.name);
            models.chain(self.unusable.iter().map(|u| &u.name))
        };
        self.models.len() + self.unusable.len() <= MODELS_MAX
            && self.models.iter().filter(|m| m.default).count() <= 1
            && self.models.iter().all(|m| !m.place.is_empty())
            && self.unusable.iter().all(|u| !u.why.is_empty())
            && self.trouble.as_ref().is_none_or(|why| !why.is_empty())
            && names()
                .enumerate()
                .all(|(i, name)| !name.is_empty() && names().take(i).all(|other| other != name))
    }
}

impl<'a> Body<'a> for Models {
    const ORDINAL: u32 = LIST;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.is_sound() {
            return Err(BAD_MESSAGE);
        }
        // At most 32 in both: each count fits.
        w.u8(self.models.len() as u8)?;
        for m in &self.models {
            w.str8(&m.name, NAME_MAX)?;
            w.str8(&m.place, PLACE_MAX)?;
            w.bool(m.here)?;
            w.bool(m.default)?;
            w.u64(m.mark)?;
        }
        w.u8(self.unusable.len() as u8)?;
        for u in &self.unusable {
            w.str8(&u.name, NAME_MAX)?;
            w.str16(&u.why, WHY_MAX)?;
        }
        w.bool(self.trouble.is_some())?;
        self.trouble
            .as_ref()
            .map_or(Ok(()), |why| w.str16(why, WHY_MAX))
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let models = (0..r.u8()?)
            .map(|_| {
                Ok(Model {
                    name: r.str8(NAME_MAX)?.into(),
                    place: r.str8(PLACE_MAX)?.into(),
                    here: r.bool()?,
                    default: r.bool()?,
                    mark: r.u64()?,
                })
            })
            .collect::<Result<Vec<_>, Status>>()?;
        let unusable = (0..r.u8()?)
            .map(|_| {
                Ok(Unusable {
                    name: r.str8(NAME_MAX)?.into(),
                    why: r.str16(WHY_MAX)?.into(),
                })
            })
            .collect::<Result<Vec<_>, Status>>()?;
        let trouble = match r.bool()? {
            true => Some(r.str16(WHY_MAX)?.into()),
            false => None,
        };
        let list = Models {
            models,
            unusable,
            trouble,
        };
        if !list.is_sound() {
            return Err(BAD_MESSAGE);
        }
        Ok(list)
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

/// Where a person was told that a question goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announced {
    /// The [`Model::place`], also of a model on this computer: 1 to [`PLACE_MAX`] bytes.
    pub place: String,
    /// The [`Model::here`].
    pub here: bool,
    /// The [`Model::mark`]. A client that has none sends 0, which is no model's, so the answer is
    /// `CHANGED`.
    pub mark: u64,
}

/// Asks a model to answer the turns sent so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    /// A [`Model::name`], or empty for the default. At most [`NAME_MAX`] bytes.
    pub model: String,
    /// Where the person was told that the model runs. If any part of it is another one now, the
    /// answer is `CHANGED`. With none, the question goes wherever the model is.
    pub place: Option<Announced>,
}

impl<'a> Body<'a> for Ask {
    const ORDINAL: u32 = ASK;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(&self.model, NAME_MAX)?;
        w.bool(self.place.is_some())?;
        let Some(Announced { place, here, mark }) = &self.place else {
            return Ok(());
        };
        if place.is_empty() {
            return Err(BAD_MESSAGE);
        }
        w.str8(place, PLACE_MAX)?;
        w.bool(*here)?;
        w.u64(*mark)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let model = r.str8(NAME_MAX)?.into();
        let place = match r.bool()? {
            true => Some(Announced {
                place: match r.str8(PLACE_MAX)? {
                    "" => return Err(BAD_MESSAGE),
                    place => place.into(),
                },
                here: r.bool()?,
                mark: r.u64()?,
            }),
            false => None,
        };
        Ok(Ask { model, place })
    }
}

codec!(Ask);

empty_message!(
    /// Asks for the next piece of the answer.
    Next = NEXT
);

/// A tool that the model may call. All of it is the client's text for the model, and none of it is the
/// person's.
#[derive(Clone, PartialEq, Eq)]
pub struct Tool {
    /// 1 to [`TOOL_NAME_MAX`] bytes, as [`is_tool_name`] has them, and unlike any other in the
    /// question.
    pub name: String,
    /// What it does: at most [`TOOL_TEXT_MAX`] bytes.
    pub text: String,
    /// Its arguments, as a JSON Schema: one JSON object of at most [`SCHEMA_MAX`] bytes.
    pub schema: String,
}

/// Whether a [`Tool`] can have this name: servers take only letters and digits of ASCII, `_` and `-`.
pub fn is_tool_name(name: &str) -> bool {
    let good = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    (1..=TOOL_NAME_MAX).contains(&name.len()) && name.bytes().all(good)
}

impl fmt::Debug for Tool {
    /// Its name, and how long the rest is.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tool")
            .field("name", &self.name)
            .field("text", &format_args!("{} bytes", self.text.len()))
            .field("schema", &format_args!("{} bytes", self.schema.len()))
            .finish()
    }
}

impl<'a> Body<'a> for Tool {
    const ORDINAL: u32 = TOOL;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !is_tool_name(&self.name) {
            return Err(BAD_MESSAGE);
        }
        w.str8(&self.name, TOOL_NAME_MAX)?;
        w.str16(&self.text, TOOL_TEXT_MAX)?;
        w.str16(&self.schema, SCHEMA_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let name = r.str8(TOOL_NAME_MAX)?;
        if !is_tool_name(name) {
            return Err(BAD_MESSAGE);
        }
        Ok(Tool {
            name: name.into(),
            text: r.str16(TOOL_TEXT_MAX)?.into(),
            schema: r.str16(SCHEMA_MAX)?.into(),
        })
    }
}

codec!(Tool);

/// A model's call of a tool. Nobody has checked it: the model can invent a tool, and arguments.
#[derive(Clone, PartialEq, Eq)]
pub struct Call {
    /// Tells the calls apart, and which one a [`CallResult`] is for.
    pub number: u16,
    /// The tool that the model names: any text of 1 to [`TOOL_NAME_MAX`] bytes.
    pub name: String,
    /// At most [`ARGUMENTS_MAX`] bytes. They should be one JSON object.
    pub arguments: String,
}

impl Call {
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.name.is_empty() {
            return Err(BAD_MESSAGE);
        }
        w.u16(self.number)?;
        w.str8(&self.name, TOOL_NAME_MAX)?;
        w.str16(&self.arguments, ARGUMENTS_MAX)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        Ok(Call {
            number: r.u16()?,
            name: match r.str8(TOOL_NAME_MAX)? {
                "" => return Err(BAD_MESSAGE),
                name => name.into(),
            },
            arguments: r.str16(ARGUMENTS_MAX)?.into(),
        })
    }
}

impl fmt::Debug for Call {
    /// Its number, and how long the rest is: that is the model's, the name too.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Call")
            .field("number", &self.number)
            .field("name", &format_args!("{} bytes", self.name.len()))
            .field("arguments", &format_args!("{} bytes", self.arguments.len()))
            .finish()
    }
}

/// A call that the model made earlier in the conversation. It belongs to the assistant's turn before
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Called(pub Call);

impl<'a> Body<'a> for Called {
    const ORDINAL: u32 = CALLED;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.0.write(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Call::read(r).map(Called)
    }
}

codec!(Called);

/// What came of a call, for the model, or a part of it.
#[derive(Clone, PartialEq, Eq)]
pub struct CallResult {
    /// The [`Call::number`].
    pub number: u16,
    /// The next [`CallResult`] continues this one.
    pub more: bool,
    /// At most [`TURN_TEXT_MAX`] bytes.
    pub text: String,
}

impl fmt::Debug for CallResult {
    /// All but its text, of which it has the length.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallResult")
            .field("number", &self.number)
            .field("more", &self.more)
            .field("text", &format_args!("{} bytes", self.text.len()))
            .finish()
    }
}

impl<'a> Body<'a> for CallResult {
    const ORDINAL: u32 = RESULT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u16(self.number)?;
        w.bool(self.more)?;
        w.str16(&self.text, TURN_TEXT_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(CallResult {
            number: r.u16()?,
            more: r.bool()?,
            text: r.str16(TURN_TEXT_MAX)?.into(),
        })
    }
}

codec!(CallResult);

empty_message!(
    /// Asks for what [`Models`] has no room for.
    ListDetails = DETAILS
);

/// More about one model that can be asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    /// Its [`Model::name`].
    pub name: String,
    /// The administrator says that it can call tools.
    pub tools: bool,
    /// What the model is, for a person to read, if the administrator says it: 1 to [`CALLED_MAX`]
    /// letters.
    pub called: Option<String>,
}

/// The reply to [`ListDetails`] on `OK`: one for each of [`Models::models`], in that order. The
/// administrator's list can have changed since that was sent, so a client goes by the names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelDetails(pub Vec<Details>);

impl ModelDetails {
    /// Whether this can be sent: there are not too many, each has a name of its own, and what a model
    /// is called is neither empty nor too long.
    fn is_sound(&self) -> bool {
        let name = |at: usize| &self.0[at].name;
        self.0.len() <= MODELS_MAX
            && self.0.iter().enumerate().all(|(at, details)| {
                !details.name.is_empty() && (0..at).all(|other| name(other) != &details.name)
            })
            && self
                .0
                .iter()
                .filter_map(|details| details.called.as_ref())
                .all(|called| (1..=CALLED_MAX).contains(&called.chars().count()))
    }
}

impl<'a> Body<'a> for ModelDetails {
    const ORDINAL: u32 = DETAILS;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.is_sound() {
            return Err(BAD_MESSAGE);
        }
        // At most 32: the count fits.
        w.u8(self.0.len() as u8)?;
        for details in &self.0 {
            w.str8(&details.name, NAME_MAX)?;
            w.bool(details.tools)?;
            w.bool(details.called.is_some())?;
            if let Some(called) = &details.called {
                w.str16(called, 4 * CALLED_MAX)?;
            }
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let all = (0..r.u8()?)
            .map(|_| {
                Ok(Details {
                    name: r.str8(NAME_MAX)?.into(),
                    tools: r.bool()?,
                    called: match r.bool()? {
                        true => Some(r.str16(4 * CALLED_MAX)?.into()),
                        false => None,
                    },
                })
            })
            .collect::<Result<Vec<_>, Status>>()?;
        let all = ModelDetails(all);
        if !all.is_sound() {
            return Err(BAD_MESSAGE);
        }
        Ok(all)
    }
}

codec!(ModelDetails);

/// The kinds of a [`Piece`], its first byte.
const TEXT: u8 = 0;
const THINKING: u8 = 1;
const END: u8 = 2;
const FAILED: u8 = 3;
const CALL: u8 = 4;
const BROKEN_CALL: u8 = 5;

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
    /// The model calls a tool. The calls of an answer come one by one after all its text, before
    /// [`Piece::End`]. This kind and the next only come if the question had a [`Tool`].
    Call(Call),
    /// The model called a tool, or tried to, and the call cannot be read. The answer has no
    /// [`Piece::Call`] then, and only [`Piece::End`] follows.
    BrokenCall,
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
            Piece::Call(call) => {
                w.u8(CALL)?;
                call.write(w)
            }
            Piece::BrokenCall => w.u8(BROKEN_CALL),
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
            CALL => Ok(Piece::Call(Call::read(r)?)),
            BROKEN_CALL => Ok(Piece::BrokenCall),
            _ => Err(BAD_MESSAGE),
        }
    }
}

codec!(Piece);

#[cfg(test)]
mod tests {
    //! Round trips, refusals, the pinned layouts, the largest messages, and 10 000 seeded
    //! random inputs per decoder (the pattern of `dns.rs`).

    use std::format;
    use std::string::{String, ToString};
    use std::vec;
    use std::vec::Vec;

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

    /// A mark whose bytes are all different.
    const MARK: u64 = 0x0102_0304_0506_0708;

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
            mark: MARK,
        }
    }

    #[test]
    fn what_cannot_be_seen_is_known() {
        // The edges of each range, and what stands beside them.
        for (first, last) in [
            ('\u{ad}', '\u{ad}'),
            ('\u{34f}', '\u{34f}'),
            ('\u{61c}', '\u{61c}'),
            ('\u{115f}', '\u{1160}'),
            ('\u{17b4}', '\u{17b5}'),
            ('\u{180e}', '\u{180e}'),
            ('\u{200b}', '\u{200b}'),
            ('\u{200e}', '\u{200f}'),
            ('\u{202a}', '\u{202e}'),
            ('\u{2060}', '\u{206f}'),
            ('\u{3164}', '\u{3164}'),
            ('\u{fe00}', '\u{fe0d}'),
            ('\u{feff}', '\u{feff}'),
            ('\u{ffa0}', '\u{ffa0}'),
            ('\u{fff0}', '\u{fffb}'),
            ('\u{1bca0}', '\u{1bca3}'),
            ('\u{1d173}', '\u{1d17a}'),
            ('\u{e0000}', '\u{e0fff}'),
        ] {
            assert!((first..=last).all(is_unseen), "{first:?}");
            let beside = [first as u32 - 1, last as u32 + 1].map(|c| char::from_u32(c).unwrap());
            assert!(!beside.into_iter().any(is_unseen), "{first:?}");
        }
        // What makes the text around it look right, and control characters.
        let kept = "\u{200c}\u{200d}\u{fe0e}\u{fe0f}\u{180b}\u{180c}\u{180d}\u{180f}";
        assert!(!kept.chars().any(is_unseen));
        assert!(!"\n\u{1b}\u{85}\u{2028}\u{2029} é".chars().any(is_unseen));
    }

    #[test]
    fn what_cannot_be_seen_is_left_out() {
        let seen = |text: &str| seen(text).collect::<String>();
        let tags = "\u{e0041}".repeat(50);
        assert_eq!(seen(&format!("a{tags}b")), "ab");
        assert_eq!(seen("\u{202e}a\u{200b}\u{ad}b\u{e0155}"), "ab");
        // Control characters stay: who prints the text knows what to do with them.
        assert_eq!(seen("a\n\u{1b}\u{2028}"), "a\n\u{1b}\u{2028}");
        // A flag, a family, a Persian word and a Mongolian one.
        for whole in [
            "\u{1f3f3}\u{fe0f}\u{200d}\u{26a7}\u{fe0f}",
            "\u{1f469}\u{1f3fd}\u{200d}\u{1f467}\u{200d}\u{1f466}",
            "\u{645}\u{6cc}\u{200c}\u{62e}",
            "\u{1820}\u{180b}\u{200d}\u{1821}",
        ] {
            assert_eq!(seen(whole), whole);
        }
        // Of a long row two stay, also if something that goes is in it.
        let kept = "\u{200c}\u{200d}\u{fe0e}\u{fe0f}\u{180b}\u{180c}\u{180d}\u{180f}";
        assert_eq!(
            seen(&format!("a{kept}b{kept}")),
            "a\u{200c}\u{200d}b\u{200c}\u{200d}"
        );
        for c in kept.chars() {
            let row = c.to_string().repeat(20);
            assert_eq!(seen(&format!("a{row}{tags}{row}b")), format!("a{c}{c}b"));
        }
    }

    /// Only models that can be asked.
    fn listed(models: Vec<Model>) -> Models {
        Models {
            models,
            unusable: vec![],
            trouble: None,
        }
    }

    fn unusable(name: &str, why: &str) -> Unusable {
        Unusable {
            name: name.into(),
            why: why.into(),
        }
    }

    /// An [`Ask`] that announced nothing.
    fn ask(model: &str) -> Ask {
        Ask {
            model: model.into(),
            place: None,
        }
    }

    fn announced(model: &str, place: &str, here: bool) -> Ask {
        Ask {
            model: model.into(),
            place: Some(Announced {
                place: place.into(),
                here,
                mark: MARK,
            }),
        }
    }

    /// A list of [`MODELS_MAX`] models with the longest names and places.
    fn most_models() -> Models {
        let model = |i| Model {
            name: std::format!("{i:n>NAME_MAX$}"),
            place: "p".repeat(PLACE_MAX),
            here: true,
            default: i == 0,
            mark: u64::MAX,
        };
        listed((0..MODELS_MAX).map(model).collect())
    }

    /// The longest list: as many entries, none of which can be used, with the longest texts.
    fn longest_list() -> Models {
        let entry = |i| unusable(&std::format!("{i:n>NAME_MAX$}"), &"w".repeat(WHY_MAX));
        Models {
            models: vec![],
            unusable: (0..MODELS_MAX).map(entry).collect(),
            trouble: Some("t".repeat(WHY_MAX)),
        }
    }

    #[test]
    fn a_list_with_reasons_decodes_back() {
        let lists = [
            Models {
                unusable: vec![unusable("bad", "bad: address is missing")],
                ..listed(vec![model("mac", true)])
            },
            Models {
                models: vec![],
                unusable: vec![unusable("a", "x"), unusable("b", "\u{e9}")],
                trouble: Some("the default model, pc, is not in the list".into()),
            },
            Models {
                trouble: Some("the list of models cannot be read at line 1".into()),
                ..listed(vec![])
            },
        ];
        for (seed, msg) in (8050..).zip(lists) {
            check(
                seed,
                |b| msg.encode(b),
                |b| Models::decode(b).map(|d| d == msg),
            );
        }
    }

    #[test]
    fn a_name_is_in_one_list_only() {
        let mut buf = vec![0u8; MSG_MAX_BYTES];
        let (a, b) = (unusable("a", "x"), unusable("b", "x"));
        for (models, unusable) in [
            (vec![model("a", false)], vec![b.clone(), a.clone()]),
            (vec![], vec![a.clone(), b, a]),
        ] {
            let msg = Models {
                unusable,
                ..listed(models)
            };
            assert_eq!(msg.encode(&mut buf), Err(BAD_MESSAGE), "{msg:?}");
        }

        // Made by hand: a model, or none, and then the entries that cannot be used.
        let list = |body: &[&[u8]]| Models::decode(&raw(LIST, &body.concat()));
        let one = &[1, 1, b'm', 1, b'p', 0, 0, 1, 0, 0, 0, 0, 0, 0, 0][..];
        let none = &[0][..];
        let (m, n) = (&[1, b'm', 1, 0, b'x'][..], &[1, b'n', 1, 0, b'x'][..]);
        assert!(list(&[one, &[1], n, &[0]]).is_ok());
        assert_eq!(list(&[one, &[1], m, &[0]]), Err(BAD_MESSAGE));
        assert!(list(&[none, &[2], m, n, &[0]]).is_ok());
        assert_eq!(list(&[none, &[2], m, m, &[0]]), Err(BAD_MESSAGE));
    }

    #[test]
    fn what_a_list_tells_is_never_empty() {
        let mut buf = vec![0u8; 256];
        for (unusable, trouble) in [
            (vec![unusable("", "x")], None),
            (vec![unusable("a", "")], None),
            (vec![], Some(String::new())),
        ] {
            let msg = Models {
                models: vec![],
                unusable,
                trouble,
            };
            assert_eq!(msg.encode(&mut buf), Err(BAD_MESSAGE), "{msg:?}");
        }
        for body in [
            &[0, 1, 0, 1, 0, b'x', 0][..],
            &[0, 1, 1, b'a', 0, 0, 0],
            &[0, 0, 1, 0, 0],
            // Trouble that is neither there nor not.
            &[0, 0, 2, 1, 0, b'x'],
        ] {
            assert_eq!(Models::decode(&raw(LIST, body)), Err(BAD_MESSAGE));
        }
        assert!(Models::decode(&raw(LIST, &[0, 0, 1, 1, 0, b'x'])).is_ok());
    }

    #[test]
    fn a_list_at_every_limit_fits_a_message() {
        // The buffer that both sides have for a reply. A piece fits too.
        let mut buf = vec![0u8; REPLY_MAX];
        assert!(Piece::Text("a".repeat(PIECE_MAX)).encode(&mut buf).is_ok());
        let msg = longest_list();
        assert_eq!(msg.encode(&mut buf), Ok(LIST_MAX));
        assert_eq!(Models::decode(&buf[..LIST_MAX]), Ok(msg));

        // The limit is over both lists together.
        let mut full = most_models();
        full.models.truncate(MODELS_MAX - 1);
        full.unusable.push(unusable("bad", "x"));
        assert!(full.encode(&mut buf).is_ok());
        full.unusable.push(unusable("worse", "x"));
        assert_eq!(full.encode(&mut buf), Err(BAD_MESSAGE));
        let mut body = list_of(MODELS_MAX, 1, 1, 0, 0);
        body.truncate(body.len() - 2);
        body.extend([1, 1, b'!', 1, 0, b'x', 0]);
        assert_eq!(Models::decode(&raw(LIST, &body)), Err(BAD_MESSAGE));

        for (name, why, trouble) in [
            (NAME_MAX + 1, 1, 1),
            (1, WHY_MAX + 1, 1),
            (1, 1, WHY_MAX + 1),
        ] {
            let msg = Models {
                models: vec![],
                unusable: vec![unusable(&"n".repeat(name), &"w".repeat(why))],
                trouble: Some("t".repeat(trouble)),
            };
            assert_eq!(msg.encode(&mut buf), Err(BAD_MESSAGE));
        }
    }

    #[test]
    fn an_announced_place_decodes_back() {
        let longest = announced(&"n".repeat(NAME_MAX), &"p".repeat(PLACE_MAX), false);
        for (seed, msg) in (8060..).zip([
            ask("mac"),
            announced("mac", "My Mac", false),
            announced("", "The test server", true),
            longest,
        ]) {
            check(
                seed,
                |b| msg.encode(b),
                |b| Ask::decode(b).map(|d| d == msg),
            );
        }
        let mut buf = vec![0u8; 256];
        for place in ["", &"p".repeat(PLACE_MAX + 1)] {
            let msg = announced("mac", place, false);
            assert_eq!(msg.encode(&mut buf), Err(BAD_MESSAGE));
        }
        let decode = |body: &[u8]| Ask::decode(&raw(ASK, body));
        let decode = |head: &[u8], mark: &[u8]| decode(&[head, mark].concat());
        // Any mark can be sent, also none. Whether it is the model's is for the service to say.
        for mark in [0, 1, u64::MAX] {
            let ask = decode(&[1, b'm', 1, 1, b'p', 1], &mark.to_le_bytes()).unwrap();
            assert_eq!(ask.place.unwrap().mark, mark);
        }
        // No name of the place, a place that is neither there nor not, a `here` that is no boolean.
        assert_eq!(decode(&[1, b'm', 1, 0, 1], &[0; 8]), Err(BAD_MESSAGE));
        assert_eq!(decode(&[1, b'm', 2, 1, b'p', 1], &[0; 8]), Err(BAD_MESSAGE));
        assert_eq!(decode(&[1, b'm', 1, 1, b'p', 2], &[0; 8]), Err(BAD_MESSAGE));
        // A place without its mark, with half of one, with more than one, and a mark without a
        // place.
        for len in [0, 4, 7, 9, 16] {
            let mark = [1; 16];
            let place = decode(&[1, b'm', 1, 1, b'p', 1], &mark[..len]);
            assert_eq!(place, Err(BAD_MESSAGE), "{len}");
        }
        assert_eq!(decode(&[1, b'm', 0], &[1; 8]), Err(BAD_MESSAGE));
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
            listed(vec![]),
            listed(vec![model("mac", false)]),
            listed(vec![
                model("mac", false),
                Model {
                    name: "local".into(),
                    place: "this computer".into(),
                    here: true,
                    default: true,
                    mark: 1,
                },
            ]),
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
            let msg = ask(name);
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
            (LIST, listed(vec![]).encode(&mut buf), buf.clone()),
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
            (ASK, ask("").encode(&mut buf), buf.clone()),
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

    /// The body of a `Models` of `n` copies of one entry, and nothing that cannot be used.
    fn list_of(n: usize, name: usize, place: usize, here: u8, default: u8) -> Vec<u8> {
        let mut body = vec![n as u8];
        for i in 0..n {
            // Each entry's name starts with another byte: two of one name are refused.
            body.push(name as u8);
            body.extend((0..name).map(|at| if at == 0 { b'A' + i as u8 } else { b'n' }));
            body.push(place as u8);
            body.extend(core::iter::repeat_n(b'p', place));
            body.extend([here, default]);
            body.extend([1; 8]);
        }
        body.extend([0, 0]);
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
        let long_ask = ask(&"a".repeat(NAME_MAX + 1));
        assert_eq!(long_ask.encode(&mut buf), Err(BAD_MESSAGE));
        for piece in [
            Piece::Text("a".repeat(PIECE_MAX + 1)),
            Piece::Failed("a".repeat(WHY_MAX + 1)),
        ] {
            assert_eq!(piece.encode(&mut buf), Err(BAD_MESSAGE));
        }
        let mut many = most_models();
        many.models.push(model("one-more", false));
        assert_eq!(many.encode(&mut buf), Err(BAD_MESSAGE));
        let long_name = listed(vec![model(&"a".repeat(NAME_MAX + 1), false)]);
        assert_eq!(long_name.encode(&mut buf), Err(BAD_MESSAGE));
        let mut long_place = model("mac", false);
        long_place.place = "a".repeat(PLACE_MAX + 1);
        let long_place = listed(vec![long_place]);
        assert_eq!(long_place.encode(&mut buf), Err(BAD_MESSAGE));
        let mut placeless = model("mac", false);
        placeless.place = String::new();
        assert_eq!(listed(vec![placeless]).encode(&mut buf), Err(BAD_MESSAGE));
        let two_defaults = listed(vec![model("a", true), model("b", true)]);
        assert_eq!(two_defaults.encode(&mut buf), Err(BAD_MESSAGE));
        let nameless = listed(vec![model("", false)]);
        assert_eq!(nameless.encode(&mut buf), Err(BAD_MESSAGE));
        let namesakes = listed(vec![
            model("a", false),
            model("b", false),
            model("a", false),
        ]);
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
        body.push(0);
        assert_eq!(Ask::decode(&raw(ASK, &body)), Err(BAD_MESSAGE));
        assert_eq!(Ask::decode(&raw(ASK, &[1, 0xFF, 0])), Err(BAD_MESSAGE));

        let piece = |body: &[u8]| Piece::decode(&raw(NEXT, body));
        assert_eq!(piece(&with_str16(&[0], PIECE_MAX + 1)), Err(BAD_MESSAGE));
        assert_eq!(piece(&with_str16(&[3], WHY_MAX + 1)), Err(BAD_MESSAGE));
        // An unknown kind, a `cut_short` that is no boolean, text that is not UTF-8.
        assert_eq!(piece(&[6]), Err(BAD_MESSAGE));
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
        assert_eq!(
            list(&[&[1, 1, 0xFF, 1, b'p', 0, 0][..], &[1; 8], &[0, 0]].concat()),
            Err(BAD_MESSAGE)
        );
        // No name, no place, and one name twice.
        assert_eq!(list(&list_of(1, 0, 1, 0, 0)), Err(BAD_MESSAGE));
        assert_eq!(list(&list_of(1, 1, 0, 0, 0)), Err(BAD_MESSAGE));
        let one = [1, b'm', 1, b'p', 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        assert!(list(&[&[1], &one[..], &[0, 0]].concat()).is_ok());
        assert_eq!(
            list(&[&[2], &one[..], &one, &[0, 0]].concat()),
            Err(BAD_MESSAGE)
        );
    }

    /// The layouts, pinned: a role (u8), `more` (u8), then the text after its two-byte
    /// length; a piece's kind (u8) and what it carries; a list's count (u8), then each
    /// model's name and place after one-byte lengths, `here`, `default` and the mark (u64), then a
    /// count (u8)
    /// and the name and reason of each entry that cannot be used, then whether there is trouble
    /// (u8) and what. An `Ask`'s name, then whether a place was announced (u8), it, `here`, and
    /// the mark.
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
        let mut list = listed(vec![Model {
            name: "m".into(),
            place: "pl".into(),
            here: false,
            default: true,
            mark: MARK,
        }]);
        let n = list.encode(&mut buf).unwrap();
        assert_eq!(
            &buf[HEADER_LEN..n],
            &[
                1, 1, b'm', 2, b'p', b'l', 0, 1, // the model
                8, 7, 6, 5, 4, 3, 2, 1, // its mark
                0, 0,
            ][..]
        );
        list.models.clear();
        list.unusable.push(unusable("b", "wh"));
        list.trouble = Some("t".into());
        let n = list.encode(&mut buf).unwrap();
        assert_eq!(
            &buf[HEADER_LEN..n],
            &[0, 1, 1, b'b', 2, 0, b'w', b'h', 1, 1, 0, b't'][..]
        );
        let n = ask("m").encode(&mut buf).unwrap();
        assert_eq!(&buf[HEADER_LEN..n], &[1, b'm', 0][..]);
        let n = announced("m", "p", true).encode(&mut buf).unwrap();
        assert_eq!(
            &buf[HEADER_LEN..n],
            &[1, b'm', 1, 1, b'p', 1, 8, 7, 6, 5, 4, 3, 2, 1][..]
        );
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
        let models = [
            &[2][..],
            &[1, b'm', 1, b'p', 0, 1, 1, 2, 3, 4, 5, 6, 7, 8],
            &[1, b'n', 1, b'p', 1, 0, 0, 0, 0, 0, 0, 0, 0, 9],
            &[0, 0],
        ]
        .concat();
        assert!(Models::decode(&raw(LIST, &models)).is_ok());
        let reasons: &[u8] = &[0, 1, 1, b'm', 1, 0, b'x', 1, 1, 0, b't'];
        let seeds: [(u32, &[u8]); 10] = [
            (LIST, &[]),
            (LIST, &models),
            (LIST, reasons),
            // An empty place, which is refused, and so is most of what comes of it.
            (LIST, &[1, 1, b'm', 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0]),
            (ASK, &[1, b'm', 1, 0, 1]),
            (TURN, &[1, 1, 2, 0, b'a', b'b']),
            (ASK, &[1, b'm', 0]),
            (ASK, &[1, b'm', 1, 1, b'p', 0, 1, 2, 3, 4, 5, 6, 7, 8]),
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

    fn tool(name: &str, text: &str, schema: &str) -> Tool {
        Tool {
            name: name.into(),
            text: text.into(),
            schema: schema.into(),
        }
    }

    fn call(number: u16, name: &str, arguments: &str) -> Call {
        Call {
            number,
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    fn result(number: u16, more: bool, text: &str) -> CallResult {
        CallResult {
            number,
            more,
            text: text.into(),
        }
    }

    fn details(name: &str, tools: bool, called: Option<&str>) -> Details {
        Details {
            name: name.into(),
            tools,
            called: called.map(Into::into),
        }
    }

    #[test]
    fn tools_calls_and_results_round_trip() {
        for (seed, msg) in (8200..).zip([
            tool("windows", "Lists the open windows.", "{}"),
            tool("a-Z_9", "", ""),
        ]) {
            check(
                seed,
                |b| msg.encode(b),
                |b| Tool::decode(b).map(|d| d == msg),
            );
        }
        let calls = [
            call(1, "look", "{\"window\":\"@abc1\"}"),
            // A model can invent a name, and send arguments that are none.
            call(u16::MAX, "s\u{e9} \n", ""),
        ];
        for (seed, call) in (8210..).zip(calls) {
            let msg = Called(call.clone());
            check(
                seed,
                |b| msg.encode(b),
                |b| Called::decode(b).map(|d| d == msg),
            );
            let msg = Piece::Call(call);
            check(
                seed,
                |b| msg.encode(b),
                |b| Piece::decode(b).map(|d| d == msg),
            );
        }
        check(
            8220,
            |b| Piece::BrokenCall.encode(b),
            |b| Piece::decode(b).map(|d| d == Piece::BrokenCall),
        );
        for (seed, msg) in (8230..).zip([result(1, false, "5 windows"), result(2, true, "")]) {
            check(
                seed,
                |b| msg.encode(b),
                |b| CallResult::decode(b).map(|d| d == msg),
            );
        }
        check(
            8240,
            |b| ListDetails.encode(b),
            |b| ListDetails::decode(b).map(|d| d == ListDetails),
        );
        for (seed, msg) in (8250..).zip([
            ModelDetails(vec![]),
            ModelDetails(vec![
                details("mac", true, Some("Qwen3.8 27B")),
                details("other", false, None),
            ]),
        ]) {
            check(
                seed,
                |b| msg.encode(b),
                |b| ModelDetails::decode(b).map(|d| d == msg),
            );
        }
    }

    /// The numbers and the layouts, which an older program on the other side knows.
    #[test]
    fn the_numbers_are_pinned() {
        assert_eq!(
            [TOOL, CALLED, RESULT, DETAILS],
            [0x1a04, 0x1a05, 0x1a06, 0x1a07]
        );
        assert_eq!((CALL, BROKEN_CALL), (4, 5));
        assert_eq!((TOOLS_MAX, TOOL_NAME_MAX, TOOL_TEXT_MAX), (16, 32, 1024));
        assert_eq!((SCHEMA_MAX, CALLS_MAX, ARGUMENTS_MAX), (8192, 16, 4096));
        assert_eq!((QUESTION_CALLS_MAX, CALLED_MAX), (128, 64));

        let bytes = |encode: &dyn Fn(&mut [u8]) -> Result<usize, Status>| {
            let mut buf = vec![0u8; 64];
            let n = encode(&mut buf).unwrap();
            let ordinal = Header::decode(&buf).unwrap().ordinal;
            (ordinal, buf[HEADER_LEN..n].to_vec())
        };
        let the_call = call(0x0102, "l", "{}");
        let call_bytes = [2, 1, 1, b'l', 2, 0, b'{', b'}'];
        for (got, ordinal, body) in [
            (
                bytes(&|b| tool("n", "t", "{}").encode(b)),
                TOOL,
                vec![1, b'n', 1, 0, b't', 2, 0, b'{', b'}'],
            ),
            (
                bytes(&|b| Called(the_call.clone()).encode(b)),
                CALLED,
                call_bytes.to_vec(),
            ),
            (
                bytes(&|b| result(0x0102, true, "a").encode(b)),
                RESULT,
                vec![2, 1, 1, 1, 0, b'a'],
            ),
            (bytes(&|b| ListDetails.encode(b)), DETAILS, vec![]),
            (
                bytes(&|b| {
                    ModelDetails(vec![
                        details("m", true, Some("Q")),
                        details("n", false, None),
                    ])
                    .encode(b)
                }),
                DETAILS,
                vec![2, 1, b'm', 1, 1, 1, 0, b'Q', 1, b'n', 0, 0],
            ),
            (
                bytes(&|b| Piece::Call(the_call.clone()).encode(b)),
                NEXT,
                [&[4], &call_bytes[..]].concat(),
            ),
            (bytes(&|b| Piece::BrokenCall.encode(b)), NEXT, vec![5]),
        ] {
            assert_eq!(got, (ordinal, body));
        }
    }

    #[test]
    fn the_largest_tool_fits_a_message() {
        let mut buf = vec![0u8; MSG_MAX_BYTES];
        let (name, text) = ("n".repeat(TOOL_NAME_MAX), "t".repeat(TOOL_TEXT_MAX));
        let largest = tool(&name, &text, &"s".repeat(SCHEMA_MAX));
        let n = largest.encode(&mut buf).unwrap();
        assert_eq!(Tool::decode(&buf[..n]), Ok(largest));
        for longer in [
            tool(&(name.clone() + "n"), &text, "{}"),
            tool(&name, &(text.clone() + "t"), "{}"),
            tool(&name, &text, &"s".repeat(SCHEMA_MAX + 1)),
        ] {
            assert_eq!(longer.encode(&mut buf), Err(BAD_MESSAGE));
        }
        // Made by hand, the decoder refuses them too.
        let long_text = with_str16(&[1, b'n'], TOOL_TEXT_MAX + 1);
        let long_schema = with_str16(&[1, b'n', 0, 0], SCHEMA_MAX + 1);
        let whole = [long_text, vec![0, 0]].concat();
        assert_eq!(Tool::decode(&raw(TOOL, &whole)), Err(BAD_MESSAGE));
        assert_eq!(Tool::decode(&raw(TOOL, &long_schema)), Err(BAD_MESSAGE));

        // So do the largest call, in both directions, and the largest result.
        let largest = call(1, &name, &"a".repeat(ARGUMENTS_MAX));
        let n = Called(largest.clone()).encode(&mut buf).unwrap();
        assert_eq!(Called::decode(&buf[..n]), Ok(Called(largest.clone())));
        // The service has a buffer of this size for a reply.
        let mut reply = vec![0u8; REPLY_MAX];
        let piece = Piece::Call(largest);
        let n = piece.encode(&mut reply).unwrap();
        assert_eq!(Piece::decode(&reply[..n]), Ok(piece));
        for longer in [
            call(1, &(name.clone() + "n"), ""),
            call(1, "n", &"a".repeat(ARGUMENTS_MAX + 1)),
        ] {
            assert_eq!(Called(longer.clone()).encode(&mut buf), Err(BAD_MESSAGE));
            assert_eq!(Piece::Call(longer).encode(&mut buf), Err(BAD_MESSAGE));
        }
        let long = with_str16(&[1, 0, 1, b'n'], ARGUMENTS_MAX + 1);
        assert_eq!(Called::decode(&raw(CALLED, &long)), Err(BAD_MESSAGE));
        let largest = result(1, true, &"a".repeat(TURN_TEXT_MAX));
        let n = largest.encode(&mut buf).unwrap();
        assert_eq!(CallResult::decode(&buf[..n]), Ok(largest));
        let longer = result(1, true, &"a".repeat(TURN_TEXT_MAX + 1));
        assert_eq!(longer.encode(&mut buf), Err(BAD_MESSAGE));
        let long = with_str16(&[1, 0, 0], TURN_TEXT_MAX + 1);
        assert_eq!(CallResult::decode(&raw(RESULT, &long)), Err(BAD_MESSAGE));
    }

    #[test]
    fn a_tool_name_with_a_space_is_refused() {
        let mut buf = vec![0u8; 256];
        for name in ["", "two words", "a.b", "\u{e9}", "a\n", "@a1"] {
            assert_eq!(tool(name, "t", "{}").encode(&mut buf), Err(BAD_MESSAGE));
            let mut body = vec![name.len() as u8];
            body.extend(name.as_bytes());
            body.extend([0, 0, 2, 0, b'{', b'}']);
            let decoded = Tool::decode(&raw(TOOL, &body));
            assert_eq!(decoded, Err(BAD_MESSAGE), "{name:?}");
        }
        // In a call it is the model's, and only has to be there.
        assert!(Called(call(1, "two words", "")).encode(&mut buf).is_ok());
        assert_eq!(Called(call(1, "", "")).encode(&mut buf), Err(BAD_MESSAGE));
        let nameless = [1, 0, 0, 0, 0];
        assert_eq!(Called::decode(&raw(CALLED, &nameless)), Err(BAD_MESSAGE));
        let nameless = [&[4], &nameless[..]].concat();
        assert_eq!(Piece::decode(&raw(NEXT, &nameless)), Err(BAD_MESSAGE));
    }

    #[test]
    fn details_have_the_limits_of_the_list() {
        let mut buf = vec![0u8; REPLY_MAX];
        let longest = "\u{1f58b}".repeat(CALLED_MAX);
        let entry = |i| details(&format!("{i:n>NAME_MAX$}"), true, Some(&longest));
        let mut all = ModelDetails((0..MODELS_MAX).map(entry).collect());
        let n = all.encode(&mut buf).unwrap();
        assert_eq!(ModelDetails::decode(&buf[..n]), Ok(all.clone()));
        all.0.push(details("one-more", false, None));
        assert_eq!(all.encode(&mut buf), Err(BAD_MESSAGE));

        let long = "a".repeat(CALLED_MAX + 1);
        for bad in [
            vec![details("", false, None)],
            vec![details("m", true, Some(""))],
            vec![details("m", true, Some(&long))],
            vec![details("m", true, None), details("m", false, None)],
        ] {
            assert_eq!(ModelDetails(bad).encode(&mut buf), Err(BAD_MESSAGE));
        }
        for body in [
            &[1, 0, 0, 0][..],
            &[1, 1, b'm', 2, 0],
            &[1, 1, b'm', 0, 2],
            &[1, 1, b'm', 0, 1, 0, 0],
            &[2, 1, b'm', 0, 0, 1, b'm', 0, 0],
        ] {
            assert_eq!(ModelDetails::decode(&raw(DETAILS, body)), Err(BAD_MESSAGE));
        }
        let long = with_str16(&[1, 1, b'm', 0, 1], CALLED_MAX + 1);
        assert_eq!(ModelDetails::decode(&raw(DETAILS, &long)), Err(BAD_MESSAGE));
    }

    /// As `model_random_bytes_never_panic`, for what tools need.
    #[test]
    fn random_bytes_never_panic() {
        let mut rng = Rng(8300);
        let mut taken = [0usize; 6];
        let mut decode = |input: &[u8]| {
            let took = [
                encodes_back(input, Tool::decode, Tool::encode),
                encodes_back(input, Called::decode, Called::encode),
                encodes_back(input, CallResult::decode, CallResult::encode),
                encodes_back(input, ListDetails::decode, ListDetails::encode),
                encodes_back(input, ModelDetails::decode, ModelDetails::encode),
                encodes_back(input, Piece::decode, Piece::encode),
            ];
            for (count, took) in taken.iter_mut().zip(took) {
                *count += usize::from(took);
            }
        };
        let seeds: [(u32, &[u8]); 8] = [
            (TOOL, &[1, b'n', 1, 0, b't', 2, 0, b'{', b'}']),
            (CALLED, &[1, 0, 1, b'n', 2, 0, b'{', b'}']),
            (RESULT, &[1, 0, 0, 2, 0, b'a', b'b']),
            (DETAILS, &[]),
            (DETAILS, &[1, 1, b'm', 1, 1, 1, 0, b'Q']),
            (DETAILS, &[2, 1, b'm', 1, 0, 1, b'n', 0, 0]),
            (NEXT, &[4, 1, 0, 1, b'n', 2, 0, b'{', b'}']),
            (NEXT, &[5]),
        ];
        for _ in 0..FUZZ_INPUTS {
            for ordinal in [TOOL, CALLED, RESULT, DETAILS, NEXT] {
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
        }
        assert!(taken.iter().all(|&n| n > 0), "{taken:?}");
    }

    /// A client that knows no tools reads these four kinds, and gets no others.
    #[test]
    fn older_pieces_keep_their_bytes() {
        let mut buf = vec![0u8; 64];
        for (piece, body) in [
            (Piece::Text("a".into()), &[0, 1, 0, b'a'][..]),
            (Piece::Text(String::new()), &[0, 0, 0]),
            (Piece::Thinking, &[1]),
            (Piece::End { cut_short: false }, &[2, 0]),
            (Piece::End { cut_short: true }, &[2, 1]),
            (Piece::Failed("a".into()), &[3, 1, 0, b'a']),
        ] {
            let n = piece.encode(&mut buf).unwrap();
            assert_eq!(&buf[HEADER_LEN..n], body);
            assert_eq!(Piece::decode(&raw(NEXT, body)), Ok(piece));
        }
    }

    #[test]
    fn debug_shows_no_words_of_a_call() {
        let call = call(3, "SECRET", "{\"SECRET\":1}");
        let shown = [
            format!("{:?}", tool("look", "SECRET", "{\"SECRET\":1}")),
            format!("{call:?}"),
            format!("{:?}", Called(call.clone())),
            format!("{:?}", Piece::Call(call)),
            format!("{:#?}", result(3, false, "SECRET")),
        ];
        for shown in shown {
            assert!(!shown.contains("SECRET"), "{shown}");
        }
    }
}
