//! The client of `/svc/llm` (`sumi_proto::llm` has the messages and their order).
//!
//! What it says and how it reads the replies needs only a [`Link`], which the tests script. The
//! real one is a [`Connection`], over the few calls of a [`System`]. Those are in `platform`.

use std::cell::OnceCell;
use std::iter;
use std::time::Duration;

use sumi_abi::Error as Kernel;
use sumi_proto::llm::{
    self as wire, Announced, Ask, CallResult, Called, List, ListDetails, ModelDetails, Next,
    SCHEMA_MAX, TOOL_NAME_MAX, TOOL_TEXT_MAX, TURN_TEXT_MAX, Turn,
};
use sumi_proto::{
    ACCESS_DENIED, BUSY, CHANGED, HEADER_LEN, Header, NOT_FOUND, OK, Status, UNAVAILABLE,
    UNSUPPORTED, from_error,
};

use crate::stop::Held;
use crate::{
    Answer, Conversation, Entry, Error, Listing, Model, Models, Piece, Place, Result, Role, Stop,
    To, check,
};

/// How long the service may take to answer anything but [`Next`]. It does so at once, so this
/// is only for one that hangs.
const LIMIT: Duration = Duration::from_secs(10);

/// The longest request: a result full of text, after its number, `more` and the length of the text. A
/// turn has a role in the place of the number, which is shorter.
const REQUEST_MAX: usize = HEADER_LEN + 5 + TURN_TEXT_MAX;
// A tool has three texts, each after its length. A call is shorter than a piece of an answer.
const _: () = assert!(6 + TOOL_NAME_MAX + TOOL_TEXT_MAX + SCHEMA_MAX <= TURN_TEXT_MAX);
const _: () = assert!(8 + TOOL_NAME_MAX + wire::ARGUMENTS_MAX <= TURN_TEXT_MAX);

const PEER_CLOSED: Status = from_error(Kernel::PeerClosed);
const TIMED_OUT: Status = from_error(Kernel::TimedOut);
const NO_MEMORY: Status = from_error(Kernel::NoMemory);
const INVALID: Status = from_error(Kernel::Invalid);

/// The models of the service `/svc/llm`, over a new connection for each call.
///
/// It is there on Sumi only. On another system every call is [`Error::NoService`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Service;

impl Models for Service {
    fn list(&self) -> Result<Listing> {
        // Nobody stops this. Nothing in it waits long.
        list(&mut Connection::open(platform::Here, &Stop::new())?)
    }

    fn ask(&self, to: To<'_>, conversation: &Conversation, stop: &Stop) -> Result<Answer> {
        check(to, conversation)?;
        ask(
            Connection::open(platform::Here, stop)?,
            to,
            conversation,
            stop,
        )
    }
}

/// A connection to the service. Dropping it closes it, which cancels a question. A stop closes it
/// too, and then a call fails, one that waits included. [`Stop::reason`] has the right error.
trait Link {
    /// Sends `request`, a whole message, and gives the whole reply, whatever its status.
    /// Without a `limit` it waits as long as the service is there.
    fn call(&mut self, request: &mut [u8], limit: Option<Duration>) -> Reply;
}

/// The bytes of a reply, or the kernel's error if none came ([`from_error`]).
type Reply = std::result::Result<Vec<u8>, Status>;

/// What a [`Connection`] needs of the system it runs on.
///
/// Once a channel was closed every call on it fails, also one that waits, and so does closing it
/// again. No later channel gets the same value (invariants H3 and H6). So no thread has to know
/// whether another closed it.
trait System: Clone + Send + 'static {
    type Channel: Copy + Send + 'static;

    /// Opens a channel to the service. It calls `waits_on` with it before each wait for the
    /// service's answer. If it fails the channel is closed.
    fn open(&self, waits_on: impl Fn(Self::Channel)) -> std::result::Result<Self::Channel, Status>;

    /// [`Link::call`] on `channel`.
    fn call(&self, channel: Self::Channel, request: &mut [u8], limit: Option<Duration>) -> Reply;

    fn close(&self, channel: Self::Channel);
}

/// A channel to the service, which closes with this value or when its [`Stop`] is stopped.
struct Connection<S: System> {
    system: S,
    /// Used without a look at the [`Stop`]: if that closed it, the call fails.
    channel: S::Channel,
    /// Always there: [`Connection::open`] fills the cell that it comes from.
    _held: Option<Held>,
}

impl<S: System> Connection<S> {
    /// Opens one. A stop ends this too, but for one wait: on Sumi the program's view is opened
    /// first, and that waits for as long as `nsd` takes.
    fn open(system: S, stop: &Stop) -> Result<Connection<S>> {
        stop.check()?;
        let held = OnceCell::new();
        let hold = |channel| {
            held.get_or_init(|| {
                let system = system.clone();
                stop.hold(move || system.close(channel))
            });
        };
        // If this fails it closes the channel, and dropping `held` tries it again for nothing.
        let opened = system.open(hold);
        let channel = opened.map_err(|why| stop.reason(unopened(why)))?;
        // The answer can be there before any wait. If the stop came meanwhile, this closes it.
        hold(channel);
        Ok(Connection {
            _held: held.into_inner(),
            system,
            channel,
        })
    }
}

impl<S: System> Link for Connection<S> {
    fn call(&mut self, request: &mut [u8], limit: Option<Duration>) -> Reply {
        self.system.call(self.channel, request, limit)
    }
}

/// Asks for the models.
fn list(link: &mut impl Link) -> Result<Listing> {
    let mut request = [0; HEADER_LEN];
    let n = List.encode(&mut request).map_err(unwritten)?;
    let reply = call(link, &mut request[..n], Some(LIMIT))?;
    accepted(&reply)?;
    let list = wire::Models::decode(&reply).map_err(unread)?;
    let model = |m: wire::Model| Model {
        name: m.name,
        place: if m.here {
            Place::ThisComputer(m.place)
        } else {
            Place::Another(m.place)
        },
        default: m.default,
        mark: m.mark,
        tools: false,
        called: None,
    };
    let mut models: Vec<_> = list.models.into_iter().map(model).collect();
    for details in details(link)? {
        // The list can have changed in between. A question to `To::Announced` goes nowhere then.
        if let Some(model) = models.iter_mut().find(|m| m.name == details.name) {
            model.tools = details.tools;
            model.called = details.called;
        }
    }
    Ok(Listing {
        models,
        unusable: list.unusable.into_iter().map(|u| (u.name, u.why)).collect(),
        trouble: list.trouble,
    })
}

/// What else there is to know of the models. A service from before there were tools has nothing.
fn details(link: &mut impl Link) -> Result<Vec<wire::Details>> {
    let mut request = [0; HEADER_LEN];
    let n = ListDetails.encode(&mut request).map_err(unwritten)?;
    let reply = call(link, &mut request[..n], Some(LIMIT))?;
    if status(&reply)? == UNSUPPORTED {
        return Ok(Vec::new());
    }
    accepted(&reply)?;
    Ok(ModelDetails::decode(&reply).map_err(unread)?.0)
}

/// Sends the question. The answer keeps the connection.
fn ask(
    mut link: impl Link + Send + 'static,
    to: To<'_>,
    conversation: &Conversation,
    stop: &Stop,
) -> Result<Answer> {
    // After a stop the connection is closed, so nothing more of the question is sent.
    let mut send =
        |request: &mut [u8]| call(&mut link, request, Some(LIMIT)).map_err(|why| stop.reason(why));
    let mut request = vec![0; REQUEST_MAX];
    let mut part = |encode: &dyn Fn(&mut [u8]) -> std::result::Result<usize, Status>| {
        let n = encode(&mut request).map_err(unwritten)?;
        accepted(&send(&mut request[..n])?)
    };
    for tool in conversation.offered().list() {
        part(&|request| tool.encode(request))?;
    }
    for entry in conversation.entries() {
        match entry {
            Entry::Said(role, text) => {
                parts(role, text).try_for_each(|turn| part(&|request| turn.encode(request)))?;
            }
            Entry::Calls(calls) => {
                let mut calls = calls.iter().cloned().map(Called);
                calls.try_for_each(|call| part(&|request| call.encode(request)))?;
            }
            Entry::Result(number, text) => cut(text).try_for_each(|(text, more)| {
                let text = text.into();
                let result = CallResult { number, more, text };
                part(&|request| result.encode(request))
            })?,
        }
    }
    let named = Ask {
        model: to.name().unwrap_or_default().into(),
        place: match to {
            To::Announced(model) => Some(announced(model)),
            To::Default | To::Named(_) => None,
        },
    };
    let n = named.encode(&mut request).map_err(unwritten)?;
    let reply = send(&mut request[..n])?;
    // What these two say is only so here: no model got anything of the question.
    match status(&reply)? {
        NOT_FOUND => {
            return Err(to
                .name()
                .map_or(Error::NoModel, |name| Error::UnknownModel(name.into())));
        }
        CHANGED => return Err(Error::PlaceChanged),
        _ => accepted(&reply)?,
    }
    Ok(Answer::new(
        iter::repeat_with(move || next(&mut link)),
        stop,
    ))
}

/// A model as the person was told of it.
fn announced(model: &Model) -> Announced {
    Announced {
        place: model.place.name().into(),
        here: matches!(model.place, Place::ThisComputer(_)),
        mark: model.mark,
    }
}

/// Waits for the next piece. The service bounds the wait: a model may think for minutes.
fn next(link: &mut impl Link) -> Result<Piece> {
    let mut request = [0; HEADER_LEN];
    let n = Next.encode(&mut request).map_err(unwritten)?;
    read_piece(&call(link, &mut request[..n], None)?)
}

fn call(link: &mut impl Link, request: &mut [u8], limit: Option<Duration>) -> Result<Vec<u8>> {
    link.call(request, limit).map_err(|status| match status {
        // Every request has a header, so what the kernel's call found wrong is the reply: too long,
        // or with handles. As a status in a reply the same number is a refusal.
        INVALID => Error::Failed("the model service sent a reply that does not fit".into()),
        status => refused(status),
    })
}

/// A turn as the messages that carry it: one, or as many as its text needs.
fn parts(role: Role, text: &str) -> impl Iterator<Item = Turn> {
    cut(text).map(move |(text, more)| Turn {
        role,
        more,
        text: text.into(),
    })
}

/// A text as parts that each fit one message, and whether another one follows. There is at least one.
fn cut(text: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut rest = Some(text);
    iter::from_fn(move || {
        let text = rest.take()?;
        let (part, after) = text.split_at(text.floor_char_boundary(TURN_TEXT_MAX));
        let more = !after.is_empty();
        rest = more.then_some(after);
        Some((part, more))
    })
}

/// The piece in a reply to [`Next`].
fn read_piece(reply: &[u8]) -> Result<Piece> {
    accepted(reply)?;
    match wire::Piece::decode(reply).map_err(unread)? {
        wire::Piece::Text(text) => Ok(Piece::Text(text)),
        wire::Piece::Thinking => Ok(Piece::Thinking),
        wire::Piece::End { cut_short } => Ok(Piece::End { cut_short }),
        wire::Piece::Failed(why) => Err(Error::Failed(why)),
        wire::Piece::Call(call) => Ok(Piece::Call(call)),
        wire::Piece::BrokenCall => Ok(Piece::BrokenCall),
    }
}

fn status(reply: &[u8]) -> Result<Status> {
    Ok(Header::decode(reply).map_err(unread)?.status)
}

/// An error unless the status of `reply` is `OK`.
fn accepted(reply: &[u8]) -> Result<()> {
    match status(reply)? {
        OK => Ok(()),
        status => Err(refused(status)),
    }
}

/// Why there is no connection.
fn unopened(status: Status) -> Error {
    match status {
        // Not in the view, not served now, or ended before it answered.
        NOT_FOUND | UNAVAILABLE | PEER_CLOSED => Error::NoService,
        status => refused(status),
    }
}

/// Why a request came to nothing: the service's status, or the kernel's error.
fn refused(status: Status) -> Error {
    let why = match status {
        BUSY => return Error::Busy,
        PEER_CLOSED => return Error::Gone,
        TIMED_OUT => "the model service does not answer",
        NO_MEMORY => "there is no room for another request to the model service",
        ACCESS_DENIED => "this program may not use the model service",
        // The number is for who looks into it.
        _ => {
            return Error::Failed(format!(
                "the model service did not accept the request (status {status})"
            ));
        }
    };
    Error::Failed(why.into())
}

/// For a reply that is not what the protocol says.
fn unread(_: Status) -> Error {
    Error::Failed("the model service sent something that cannot be read".into())
}

/// For a request that does not fit its message, which [`check`] and [`cut`] rule out.
fn unwritten(_: Status) -> Error {
    Error::Failed("the question cannot be sent".into())
}

/// The calls of Sumi.
#[cfg(target_os = "sumi")]
mod platform {
    use std::time::Duration;

    use sumi_proto::llm::{PATH, REPLY_MAX};
    use sumi_proto::{NOT_FOUND, Status, from_error};
    use sumi_rt::{
        Handle, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, deadline_after, handle_close, ns,
        wait_one,
    };

    use super::{LIMIT, Reply, System};

    #[derive(Clone)]
    pub struct Here;

    impl System for Here {
        type Channel = Handle;

        fn open(&self, waits_on: impl Fn(Handle)) -> Result<Handle, Status> {
            // A program without a view has no service in it either.
            let view = ns::root().ok_or(NOT_FOUND)?;
            let until = deadline(Some(LIMIT));
            let opened = ns::open_with(view, PATH, 0, ns::CREATE_MODE, until, |channel, until| {
                waits_on(channel);
                wait_one(channel, SIG_READABLE | SIG_PEER_CLOSED, until).map(drop)
            });
            let _ = handle_close(view);
            opened.map(|(channel, _)| channel)
        }

        fn call(&self, channel: Handle, request: &mut [u8], limit: Option<Duration>) -> Reply {
            let mut reply = vec![0; REPLY_MAX];
            // No message of the protocol carries handles, so there is room for none.
            let until = deadline(limit);
            let info = sumi_rt::call(channel, request, &[], &mut reply, &mut [], until)
                .map_err(from_error)?;
            reply.truncate(info.bytes as usize);
            Ok(reply)
        }

        fn close(&self, channel: Handle) {
            let _ = handle_close(channel);
        }
    }

    fn deadline(limit: Option<Duration>) -> u64 {
        limit.map_or(WAIT_FOREVER, |limit| {
            deadline_after(u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX))
        })
    }
}

/// Another system has no `/svc/llm`, so there is never a channel.
#[cfg(not(target_os = "sumi"))]
mod platform {
    use std::convert::Infallible;
    use std::time::Duration;

    use sumi_proto::{NOT_FOUND, Status};

    use super::{Reply, System};

    #[derive(Clone)]
    pub struct Here;

    impl System for Here {
        type Channel = Infallible;

        fn open(&self, _: impl Fn(Infallible)) -> Result<Infallible, Status> {
            Err(NOT_FOUND)
        }

        fn call(&self, channel: Infallible, _: &mut [u8], _: Option<Duration>) -> Reply {
            match channel {}
        }

        fn close(&self, channel: Infallible) {
            match channel {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashSet, VecDeque};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;
    use std::sync::{Arc, Barrier, Condvar, Mutex, MutexGuard};
    use std::thread;

    use sumi_proto::BAD_MESSAGE;
    use sumi_proto::UNSUPPORTED;
    use sumi_proto::llm::{
        ASK, CALLED, CallResult, Called, DETAILS, Details, LIST, ListDetails, ModelDetails,
        NAME_MAX, NEXT, RESULT, TOOL, TURN, Tool, WHY_MAX,
    };

    use super::*;
    use crate::{Call, Tools};

    /// What a [`Script`] was sent, and whether it was closed. The test keeps one too.
    #[derive(Default)]
    struct Seen {
        sent: Mutex<Vec<(Vec<u8>, Option<Duration>)>>,
        closed: AtomicBool,
    }

    impl Seen {
        fn sent(&self) -> Vec<(Vec<u8>, Option<Duration>)> {
            self.sent.lock().unwrap().clone()
        }

        fn closed(&self) -> bool {
            self.closed.load(Ordering::Relaxed)
        }
    }

    /// A service that gives these replies, one to each request, and then goes away.
    struct Script {
        replies: VecDeque<Vec<u8>>,
        seen: Arc<Seen>,
    }

    impl Link for Script {
        fn call(&mut self, request: &mut [u8], limit: Option<Duration>) -> Reply {
            self.seen
                .sent
                .lock()
                .unwrap()
                .push((request.to_vec(), limit));
            let gone = from_error(Kernel::PeerClosed);
            self.replies.pop_front().ok_or(gone)
        }
    }

    impl Drop for Script {
        fn drop(&mut self) {
            self.seen.closed.store(true, Ordering::Relaxed);
        }
    }

    fn script(replies: impl IntoIterator<Item = Vec<u8>>) -> (Script, Arc<Seen>) {
        let seen = Arc::new(Seen::default());
        let replies = replies.into_iter().collect();
        let link = Script {
            replies,
            seen: Arc::clone(&seen),
        };
        (link, seen)
    }

    /// A reply that is only a status.
    fn bare(ordinal: u32, status: Status) -> Vec<u8> {
        let mut reply = vec![0; HEADER_LEN];
        Header::new(ordinal)
            .reply(status)
            .encode(&mut reply)
            .unwrap();
        reply
    }

    /// The reply of a service that knows no tools.
    fn no_details() -> Vec<u8> {
        bare(DETAILS, UNSUPPORTED)
    }

    fn piece(piece: &wire::Piece) -> Vec<u8> {
        let mut reply = vec![0; wire::REPLY_MAX];
        let n = piece.encode(&mut reply).unwrap();
        reply.truncate(n);
        reply
    }

    fn models(models: Vec<wire::Model>) -> Vec<u8> {
        let mut reply = vec![0; 4096];
        let list = wire::Models {
            models,
            unusable: vec![],
            trouble: None,
        };
        let n = list.encode(&mut reply).unwrap();
        reply.truncate(n);
        reply
    }

    fn question(text: &str) -> Conversation {
        let mut c = Conversation::default();
        c.user(text);
        c
    }

    #[test]
    fn a_long_turn_is_sent_in_parts() {
        // The second byte of the `\u{e9}` is the first that does not fit the first part.
        let mut text = "a".repeat(TURN_TEXT_MAX - 1);
        text.push('\u{e9}');
        text.push_str(&"b".repeat(100_000 - text.len()));
        assert_eq!(text.len(), 100_000);

        let sent: Vec<Turn> = parts(Role::User, &text).collect();
        let more: Vec<bool> = sent.iter().map(|turn| turn.more).collect();
        assert_eq!(more, [true, true, true, false]);
        assert_eq!(sent[0].text.len(), TURN_TEXT_MAX - 1);
        assert!(sent[1].text.starts_with('\u{e9}'));
        assert!(sent.iter().all(|turn| turn.role == Role::User));
        assert!(sent.iter().all(|turn| turn.text.len() <= TURN_TEXT_MAX));
        let joined: String = sent.iter().map(|turn| turn.text.as_str()).collect();
        assert_eq!(joined, text);
    }

    #[test]
    fn a_turn_that_fits_is_one_message() {
        for text in ["", "hi", &"a".repeat(TURN_TEXT_MAX)] {
            let turn = Turn {
                role: Role::System,
                more: false,
                text: text.into(),
            };
            assert_eq!(parts(Role::System, text).collect::<Vec<_>>(), [turn]);
        }
    }

    #[test]
    fn a_piece_that_is_no_text_is_a_failure() {
        let failed = |reply: &[u8]| matches!(read_piece(reply), Err(Error::Failed(_)));
        let mut reply = piece(&wire::Piece::Text("ab".into()));
        assert_eq!(read_piece(&reply), Ok(Piece::Text("ab".into())));
        // Its last letter is no UTF-8 any more; then the message is cut, down to nothing.
        *reply.last_mut().unwrap() = 0xFF;
        for len in 0..=reply.len() {
            assert!(failed(&reply[..len]), "{len} bytes");
        }
        // A kind that there is not, and the reply to another request.
        let mut reply = bare(NEXT, OK);
        reply.push(9);
        assert!(failed(&reply));
        assert!(failed(&models(vec![])));
    }

    #[test]
    fn pieces_are_read() {
        for (sent, read) in [
            (wire::Piece::Thinking, Ok(Piece::Thinking)),
            (
                wire::Piece::End { cut_short: true },
                Ok(Piece::End { cut_short: true }),
            ),
            (
                wire::Piece::Failed("cannot reach My Mac".into()),
                Err(Error::Failed("cannot reach My Mac".into())),
            ),
        ] {
            assert_eq!(read_piece(&piece(&sent)), read);
        }
        assert_eq!(read_piece(&bare(NEXT, BUSY)), Err(Error::Busy));
        let longest = wire::Piece::Failed("a".repeat(WHY_MAX));
        assert!(matches!(
            read_piece(&piece(&longest)),
            Err(Error::Failed(_))
        ));
    }

    #[test]
    fn a_question_is_turns_then_ask_then_next() {
        let (link, seen) = script([
            bare(TURN, OK),
            bare(TURN, OK),
            bare(ASK, OK),
            piece(&wire::Piece::Thinking),
            piece(&wire::Piece::Text("blue".into())),
            piece(&wire::Piece::End { cut_short: false }),
        ]);
        let mut conversation = question("why");
        conversation.system("be short");
        let mut answer = ask(link, To::Named("mac"), &conversation, &Stop::new()).unwrap();

        let sent = seen.sent();
        assert_eq!(sent.len(), 3);
        let turn = |role, text: &str| Turn {
            role,
            more: false,
            text: text.into(),
        };
        assert_eq!(Turn::decode(&sent[0].0), Ok(turn(Role::System, "be short")));
        assert_eq!(Turn::decode(&sent[1].0), Ok(turn(Role::User, "why")));
        let named = Ask {
            model: "mac".into(),
            place: None,
        };
        assert_eq!(Ask::decode(&sent[2].0), Ok(named));
        assert!(sent.iter().all(|(_, limit)| limit.is_some()));

        // Nothing is asked for before it is read, and then without a limit.
        assert_eq!(answer.next(), Some(Ok(Piece::Thinking)));
        let sent = seen.sent();
        assert_eq!(sent.len(), 4);
        assert_eq!(Next::decode(&sent[3].0), Ok(Next));
        assert_eq!(sent[3].1, None);
        assert_eq!(answer.next(), Some(Ok(Piece::Text("blue".into()))));
        assert!(!seen.closed());
        assert_eq!(answer.next(), Some(Ok(Piece::End { cut_short: false })));
        // The connection does not wait for the caller to drop the answer.
        assert!(seen.closed());
        assert_eq!(answer.next(), None);
        assert_eq!(seen.sent().len(), 6);
    }

    #[test]
    fn tools_go_first_and_results_after_their_calls() {
        let calls = [1, 2].map(|number| Call {
            number,
            name: "windows".into(),
            arguments: "{}".into(),
        });
        let mut conversation = question("why");
        conversation.offer(Tools::WINDOWS | Tools::LOOK);
        conversation.calls("", calls.to_vec());
        let long = "a".repeat(TURN_TEXT_MAX + 1);
        conversation.result(1, &long);
        conversation.result(2, "no");

        let ordinals = [
            TOOL, TOOL, TURN, TURN, CALLED, CALLED, RESULT, RESULT, RESULT, ASK,
        ];
        let mut replies: Vec<_> = ordinals.map(|ordinal| bare(ordinal, OK)).into();
        replies.push(piece(&wire::Piece::Call(calls[0].clone())));
        replies.push(piece(&wire::Piece::BrokenCall));
        let (link, seen) = script(replies);
        let mut answer = ask(link, To::Default, &conversation, &Stop::new()).unwrap();
        let sent = seen.sent();
        let number = |(sent, _): &(Vec<u8>, _)| Header::decode(sent).unwrap().ordinal;
        assert_eq!(sent.iter().map(number).collect::<Vec<_>>(), ordinals);
        let tools = (Tools::WINDOWS | Tools::LOOK).list();
        for (tool, (sent, _)) in tools.iter().zip(&sent) {
            assert_eq!(Tool::decode(sent).as_ref(), Ok(tool));
        }
        for (call, (sent, _)) in calls.iter().zip(&sent[4..]) {
            assert_eq!(Called::decode(sent), Ok(Called(call.clone())));
        }
        let results: Vec<_> = sent[6..9]
            .iter()
            .map(|(sent, _)| CallResult::decode(sent).unwrap())
            .map(|r| (r.number, r.more, r.text.len()))
            .collect();
        assert_eq!(
            results,
            [(1, true, TURN_TEXT_MAX), (1, false, 1), (2, false, 2)]
        );

        assert_eq!(answer.next(), Some(Ok(Piece::Call(calls[0].clone()))));
        assert_eq!(answer.next(), Some(Ok(Piece::BrokenCall)));
    }

    #[test]
    fn the_list_says_which_models_have_tools() {
        let model = |name: &str| wire::Model {
            name: name.into(),
            place: "My Mac".into(),
            here: false,
            default: false,
            mark: 7,
        };
        let listed = models(vec![model("a"), model("b"), model("c")]);
        let details = |name: &str, tools, called: Option<&str>| Details {
            name: name.into(),
            tools,
            called: called.map(str::to_owned),
        };
        let mut reply = vec![0; 4096];
        // In any order, and also for one that is not in the list any more.
        let n = ModelDetails(vec![
            details("gone", true, None),
            details("b", false, Some("B 2")),
            details("a", true, None),
        ])
        .encode(&mut reply)
        .unwrap();
        reply.truncate(n);
        let (mut link, seen) = script([listed.clone(), reply]);
        let list = list(&mut link).unwrap();
        let told: Vec<_> = list
            .models
            .iter()
            .map(|m| (m.name.as_str(), m.tools(), m.called()))
            .collect();
        assert_eq!(
            told,
            [
                ("a", true, None),
                ("b", false, Some("B 2")),
                ("c", false, None)
            ]
        );
        let sent = seen.sent();
        assert_eq!(ListDetails::decode(&sent[1].0), Ok(ListDetails));
        assert!(sent.iter().all(|(_, limit)| limit.is_some()));

        // A service from before there were tools.
        let (mut link, _) = script([listed.clone(), no_details()]);
        let list = super::list(&mut link).unwrap();
        assert_eq!(list.models.len(), 3);
        assert!(
            list.models
                .iter()
                .all(|m| !m.tools() && m.called().is_none())
        );
        // Any other trouble is one.
        let (mut link, _) = script([listed.clone(), bare(DETAILS, BUSY)]);
        assert_eq!(super::list(&mut link), Err(Error::Busy));
        let (mut link, _) = script([listed]);
        assert_eq!(super::list(&mut link), Err(Error::Gone));
    }

    #[test]
    fn no_name_asks_for_the_default() {
        let (link, seen) = script([bare(TURN, OK), bare(ASK, OK)]);
        let _answer = ask(link, To::Default, &question("why"), &Stop::new()).unwrap();
        let sent = seen.sent();
        let named = Ask {
            model: "".into(),
            place: None,
        };
        assert_eq!(Ask::decode(&sent[1].0), Ok(named));
    }

    #[test]
    fn dropping_an_answer_closes_the_connection() {
        let (link, seen) = script([bare(TURN, OK), bare(ASK, OK)]);
        let answer = ask(link, To::Default, &question("why"), &Stop::new()).unwrap();
        assert!(!seen.closed());
        drop(answer);
        assert!(seen.closed());
    }

    #[test]
    fn a_service_that_goes_away_is_gone() {
        let (link, _) = script([bare(TURN, OK)]);
        let gone = ask(link, To::Default, &question("why"), &Stop::new()).unwrap_err();
        assert_eq!(gone, Error::Gone);

        let (link, _) = script([bare(TURN, OK), bare(ASK, OK)]);
        let answer = ask(link, To::Default, &question("why"), &Stop::new()).unwrap();
        assert_eq!(answer.collect::<Vec<_>>(), [Err(Error::Gone)]);
    }

    #[test]
    fn a_refusal_ends_the_question() {
        let refused = |to, replies: Vec<Vec<u8>>| {
            let requests = replies.len();
            let (link, seen) = script(replies);
            let error = ask(link, to, &question("why"), &Stop::new()).unwrap_err();
            assert_eq!(seen.sent().len(), requests, "nothing is sent after it");
            assert!(seen.closed());
            error
        };
        assert_eq!(refused(To::Default, vec![bare(TURN, BUSY)]), Error::Busy);
        let at_ask = |status| vec![bare(TURN, OK), bare(ASK, status)];
        assert_eq!(refused(To::Default, at_ask(BUSY)), Error::Busy);
        assert_eq!(refused(To::Default, at_ask(NOT_FOUND)), Error::NoModel);
        let unknown = Error::UnknownModel("mac".into());
        assert_eq!(refused(To::Named("mac"), at_ask(NOT_FOUND)), unknown);
        // Any other status, and a reply too short for one.
        let other = refused(To::Default, at_ask(sumi_proto::UNSUPPORTED));
        assert!(matches!(other, Error::Failed(_)), "{other:?}");
        let short = refused(To::Default, vec![vec![0; 3]]);
        assert!(matches!(short, Error::Failed(_)), "{short:?}");
    }

    #[test]
    fn only_a_service_that_is_not_there_is_no_service() {
        for status in [NOT_FOUND, UNAVAILABLE, from_error(Kernel::PeerClosed)] {
            assert_eq!(unopened(status), Error::NoService);
        }
        for status in [
            from_error(Kernel::NoMemory),
            from_error(Kernel::TimedOut),
            ACCESS_DENIED,
            BAD_MESSAGE,
        ] {
            assert!(matches!(unopened(status), Error::Failed(_)), "{status}");
        }
    }

    #[test]
    fn a_failed_call_says_why_in_words() {
        assert_eq!(refused(BUSY), Error::Busy);
        assert_eq!(refused(from_error(Kernel::PeerClosed)), Error::Gone);
        for (status, words) in [
            (
                from_error(Kernel::TimedOut),
                "the model service does not answer",
            ),
            (
                from_error(Kernel::NoMemory),
                "there is no room for another request to the model service",
            ),
            (ACCESS_DENIED, "this program may not use the model service"),
            (
                from_error(Kernel::Invalid),
                "the model service did not accept the request (status -3)",
            ),
        ] {
            assert_eq!(refused(status), Error::Failed(words.into()));
        }
    }

    /// It has the kernel's number for a bad argument, which the service has for a refusal too.
    #[test]
    fn a_reply_that_does_not_fit_is_no_refusal() {
        struct Large;
        impl Link for Large {
            fn call(&mut self, _: &mut [u8], _: Option<Duration>) -> Reply {
                Err(INVALID)
            }
        }
        let failed = |why: &str| Error::Failed(why.into());
        let too_long = failed("the model service sent a reply that does not fit");
        assert_eq!(list(&mut Large), Err(too_long.clone()));
        assert_eq!(next(&mut Large), Err(too_long));
        let (mut link, _) = script([bare(LIST, INVALID)]);
        let refused = failed("the model service did not accept the request (status -3)");
        assert_eq!(list(&mut link), Err(refused));
    }

    #[test]
    fn models_are_listed_with_their_place() {
        let model = |name: &str, place: &str, here, default, mark| wire::Model {
            name: name.into(),
            place: place.into(),
            here,
            default,
            mark,
        };
        let (mut link, seen) = script([
            models(vec![
                model("mac", "My Mac", false, true, 7),
                model("small", "Sumi", true, false, u64::MAX),
            ]),
            no_details(),
        ]);
        let expected = vec![
            Model {
                name: "mac".into(),
                place: Place::Another("My Mac".into()),
                default: true,
                mark: 7,
                tools: false,
                called: None,
            },
            Model {
                name: "small".into(),
                place: Place::ThisComputer("Sumi".into()),
                default: false,
                mark: u64::MAX,
                tools: false,
                called: None,
            },
        ];
        assert_eq!(list(&mut link).unwrap().models, expected);
        assert_eq!(List::decode(&seen.sent()[0].0), Ok(List));

        let (mut link, _) = script([bare(LIST, OK)]);
        assert!(matches!(list(&mut link), Err(Error::Failed(_))));
        let (mut link, _) = script([bare(LIST, BUSY)]);
        assert_eq!(list(&mut link), Err(Error::Busy));
    }

    #[test]
    fn the_reasons_are_listed() {
        let mut reply = vec![0; 4096];
        let sent = wire::Models {
            models: vec![],
            unusable: vec![wire::Unusable {
                name: "bad".into(),
                why: "bad: address is missing".into(),
            }],
            trouble: Some("the default model, bad, cannot be used".into()),
        };
        let n = sent.encode(&mut reply).unwrap();
        reply.truncate(n);
        let (mut link, _) = script([reply, no_details()]);
        let expected = Listing {
            models: vec![],
            unusable: vec![("bad".into(), "bad: address is missing".into())],
            trouble: Some("the default model, bad, cannot be used".into()),
        };
        assert_eq!(list(&mut link), Ok(expected));
    }

    /// The [`Ask`] that is sent for `to`.
    fn sent_for(to: To<'_>) -> Ask {
        let (link, seen) = script([bare(TURN, OK), bare(ASK, OK)]);
        ask(link, to, &question("why"), &Stop::new()).unwrap();
        Ask::decode(&seen.sent()[1].0).unwrap()
    }

    fn told(place: &str, here: bool, mark: u64) -> Option<Announced> {
        let place = place.into();
        Some(Announced { place, here, mark })
    }

    fn mac() -> Model {
        Model::new("mac", Place::Another("My Mac".into()), true)
    }

    #[test]
    fn an_announced_model_carries_its_place() {
        let mac = mac();
        let sent = sent_for(To::Announced(&mac));
        assert_eq!(sent.model, "mac");
        // It is from no list, so it has no mark, and the service refuses it.
        assert_eq!(sent.place, told("My Mac", false, 0));
        // The name alone says nothing of a place.
        assert_eq!(sent_for(To::Named("mac")).place, None);
    }

    /// The service gave a mark with each model, and gets back the one of the model that the person
    /// saw, also if the list has another by now. The program does not notice.
    #[test]
    fn an_announced_model_carries_its_mark() {
        let listed = |mark| {
            let (mut link, _) = script([
                models(vec![wire::Model {
                    name: "mac".into(),
                    place: "My Mac".into(),
                    here: false,
                    default: true,
                    mark,
                }]),
                no_details(),
            ]);
            list(&mut link).unwrap().models.remove(0)
        };
        let (old, new) = (listed(7), listed(8));
        assert_eq!((&old.name, &old.place), (&new.name, &new.place));
        assert_ne!(old, new);
        for (model, mark) in [(&old, 7), (&new, 8), (&old.clone(), 7)] {
            let sent = sent_for(To::Announced(model));
            assert_eq!(sent.place, told("My Mac", false, mark));
        }
    }

    #[test]
    fn a_model_on_this_computer_carries_its_name() {
        let (mut link, _) = script([
            models(vec![wire::Model {
                name: "small".into(),
                place: "Sumi".into(),
                here: true,
                default: false,
                mark: 7,
            }]),
            no_details(),
        ]);
        let listed = list(&mut link).unwrap().models;
        assert_eq!(listed[0].place, Place::ThisComputer("Sumi".into()));
        let sent = sent_for(To::Announced(&listed[0]));
        assert_eq!(sent.place, told("Sumi", true, 7));
    }

    #[test]
    fn a_changed_place_is_an_error_of_its_own() {
        let (link, seen) = script([bare(TURN, OK), bare(ASK, CHANGED)]);
        let refused = ask(link, To::Announced(&mac()), &question("why"), &Stop::new());
        assert_eq!(refused.unwrap_err(), Error::PlaceChanged);
        assert_eq!(seen.sent().len(), 2, "it is not asked again");
        assert!(seen.closed());
    }

    /// Only as the reply to an [`Ask`] does it say that nothing was sent. Anywhere else it is a
    /// status like any other.
    #[test]
    fn a_changed_place_is_the_reply_to_an_ask() {
        let words = format!("the model service did not accept the request (status {CHANGED})");
        let other = Error::Failed(words);
        let (link, _) = script([bare(TURN, CHANGED)]);
        let refused = ask(link, To::Default, &question("why"), &Stop::new());
        assert_eq!(refused.unwrap_err(), other);
        let (link, _) = script([bare(TURN, OK), bare(ASK, OK), bare(NEXT, CHANGED)]);
        let mut answer = ask(link, To::Default, &question("why"), &Stop::new()).unwrap();
        assert_eq!(answer.next(), Some(Err(other.clone())));
        let (mut link, _) = script([bare(LIST, CHANGED)]);
        assert_eq!(list(&mut link), Err(other.clone()));
        assert_eq!(unopened(CHANGED), other);
    }

    /// The replies of a whole question: two turns, the ask, and two pieces.
    fn whole() -> [Vec<u8>; 5] {
        [
            bare(TURN, OK),
            bare(TURN, OK),
            bare(ASK, OK),
            piece(&wire::Piece::Text("a".into())),
            piece(&wire::Piece::End { cut_short: false }),
        ]
    }

    fn two_turns() -> Conversation {
        let mut conversation = question("why");
        conversation.system("be short");
        conversation
    }

    /// What comes after a request, or after the open.
    #[derive(Clone)]
    enum Event {
        /// This, before anybody has to wait for it.
        Here(Vec<u8>),
        /// This, after a wait.
        Later(Vec<u8>),
        /// The wait takes too long.
        TimesOut,
        /// The service closes its end.
        Gone,
        /// Nothing: the wait has no end.
        Silent,
    }

    /// A system that behaves as invariants H3 and H6 say: a value names one channel ever, and
    /// closing it ends every call on it. A stop can be set to come between any two steps.
    #[derive(Clone, Default)]
    struct Played(Arc<(Mutex<Table>, Condvar)>);

    #[derive(Default)]
    struct Table {
        events: VecDeque<Event>,
        /// How many channels were opened. The last one's value, too.
        opened: u64,
        open: HashSet<u64>,
        /// How often a channel was closed.
        closes: usize,
        sent: Vec<Vec<u8>>,
        steps: usize,
        stop: Option<(usize, Stop)>,
        /// What was sent when the stop came, and whether something was still to be read.
        stopped: Option<(usize, bool)>,
        /// Whether an open or a call has not returned.
        under_way: bool,
        /// Whether a thread is in a wait without an end.
        waits: bool,
    }

    impl Played {
        fn new(events: impl IntoIterator<Item = Event>) -> Played {
            let played = Played::default();
            played.table().events.extend(events);
            played
        }

        fn table(&self) -> MutexGuard<'_, Table> {
            self.0.0.lock().unwrap()
        }

        /// A moment between two system calls.
        fn step(&self) {
            let mut table = self.table();
            let at = table.steps;
            table.steps += 1;
            if let Some((_, stop)) = table.stop.take_if(|(when, _)| *when == at) {
                let rest = table.under_way || !table.events.is_empty();
                table.stopped = Some((table.sent.len(), rest));
                drop(table);
                stop.stop();
            }
        }

        /// The table, if it still has `channel`.
        fn with(&self, channel: u64) -> std::result::Result<MutexGuard<'_, Table>, Status> {
            let table = self.table();
            let open = table.open.contains(&channel);
            open.then_some(table).ok_or(from_error(Kernel::BadHandle))
        }

        /// Reads the next message, as `ns::open_with` and `call` do it.
        fn read(&self, channel: u64, waits_on: impl Fn(u64)) -> Reply {
            let event = self.table().events.pop_front().unwrap_or(Event::Gone);
            let mut waited = matches!(event, Event::Here(_));
            loop {
                self.step();
                let table = self.with(channel)?;
                if waited {
                    let (Event::Here(message) | Event::Later(message)) = event else {
                        return Err(from_error(Kernel::PeerClosed));
                    };
                    return Ok(message);
                }
                drop(table);
                waits_on(channel);
                self.step();
                let result = self.wait(channel, &event);
                self.step();
                result?;
                waited = true;
            }
        }

        fn wait(&self, channel: u64, event: &Event) -> std::result::Result<(), Status> {
            let mut table = self.with(channel)?;
            match event {
                Event::TimesOut => return Err(from_error(Kernel::TimedOut)),
                Event::Silent => table.waits = true,
                _ => return Ok(()),
            }
            self.0.1.notify_all();
            while table.open.contains(&channel) {
                table = self.0.1.wait(table).unwrap();
            }
            Err(from_error(Kernel::BadHandle))
        }

        /// The end of an open or a call. A stop can still come before the client has a result
        /// that is good. One that is bad it has at once.
        fn returns<T>(
            &self,
            result: std::result::Result<T, Status>,
        ) -> std::result::Result<T, Status> {
            self.table().under_way = false;
            if result.is_ok() {
                self.step();
            }
            result
        }

        /// Until a thread is in a wait without an end.
        fn until_it_waits(&self) {
            let waited = self
                .0
                .1
                .wait_timeout_while(self.table(), LONG, |table| !table.waits);
            assert!(!waited.unwrap().1.timed_out(), "nothing waits");
        }

        /// Asks two turns, and gives every piece or the error.
        fn whole_question(&self, stop: &Stop) -> Vec<Result<Piece>> {
            self.question(stop)
                .map_or_else(|why| vec![Err(why)], |answer| answer.collect())
        }

        fn question(&self, stop: &Stop) -> Result<Answer> {
            let link = Connection::open(self.clone(), stop)?;
            ask(link, To::Default, &two_turns(), stop)
        }
    }

    impl System for Played {
        type Channel = u64;

        fn open(&self, waits_on: impl Fn(u64)) -> std::result::Result<u64, Status> {
            let mut table = self.table();
            table.opened += 1;
            table.under_way = true;
            let channel = table.opened;
            table.open.insert(channel);
            drop(table);
            let answer = self.read(channel, waits_on);
            let status = answer.and_then(|reply| Ok(Header::decode(&reply)?.status));
            let result = match status {
                Ok(OK) => Ok(channel),
                Ok(status) | Err(status) => {
                    self.step();
                    self.close(channel);
                    Err(status)
                }
            };
            self.returns(result)
        }

        fn call(&self, channel: u64, request: &mut [u8], _: Option<Duration>) -> Reply {
            self.table().under_way = true;
            self.step();
            let written = self.with(channel).map(|mut table| {
                table.sent.push(request.to_vec());
            });
            self.returns(written.and_then(|()| self.read(channel, |_| ())))
        }

        /// No step of its own: a [`Stop`] closes under its lock, so no other stop comes between.
        fn close(&self, channel: u64) {
            let mut table = self.table();
            table.closes += 1;
            table.open.remove(&channel);
            drop(table);
            self.0.1.notify_all();
        }
    }

    /// Longer than anything here takes, also on a busy computer.
    const LONG: Duration = Duration::from_secs(10);

    /// The open and then [`whole`].
    fn course(event: fn(Vec<u8>) -> Event) -> Vec<Event> {
        iter::once(bare(0, OK)).chain(whole()).map(event).collect()
    }

    /// The stop comes once between any two system calls of a question, whatever the calls give.
    #[test]
    fn a_stop_at_any_step_ends_the_question() {
        let mut courses = vec![course(Event::Here), course(Event::Later)];
        courses.push(vec![Event::Later(bare(0, NOT_FOUND))]);
        for at in 0..=whole().len() {
            for end in [Event::Gone, Event::TimesOut] {
                let mut course = course(Event::Later);
                course.truncate(at);
                course.push(end);
                courses.push(course);
            }
        }
        for (course, events) in courses.into_iter().enumerate() {
            let played = Played::new(events.clone());
            let unstopped = played.whole_question(&Stop::new());
            let steps = played.table().steps;
            assert!(played.table().open.is_empty());
            assert!(steps > 3, "{steps}");
            for at in 0..steps {
                let what = format!("course {course}, stopped at step {at} of {steps}");
                let played = Played::new(events.clone());
                let stop = Stop::new();
                played.table().stop = Some((at, stop.clone()));
                let mut read = played.whole_question(&stop);
                let table = played.table();
                let (sent, rest) = table.stopped.expect(&what);
                assert_eq!(table.sent.len(), sent, "{what}: sent after it");
                assert!(table.open.is_empty(), "{what}: left open");
                assert_eq!(table.opened, 1, "{what}");
                if rest || read != unstopped {
                    assert_eq!(read.pop(), Some(Err(Error::Stopped)), "{what}");
                    assert!(unstopped.starts_with(&read), "{what}: {read:?}");
                }
            }
        }
    }

    #[test]
    fn a_stop_ends_every_wait() {
        for at in 0..=whole().len() {
            let mut events = course(Event::Later);
            events[at] = Event::Silent;
            let played = Played::new(events);
            let stop = Stop::new();
            let (done, result) = channel();
            let (its, asked) = (stop.clone(), played.clone());
            thread::spawn(move || done.send(asked.whole_question(&its)).unwrap());
            played.until_it_waits();
            stop.stop();
            let read = result.recv_timeout(LONG).expect("it still waits");
            assert_eq!(read.last(), Some(&Err(Error::Stopped)), "event {at}");
            assert!(played.table().open.is_empty());
        }
    }

    #[test]
    fn stop_before_the_question_opens_nothing() {
        let played = Played::new(course(Event::Later));
        let stop = Stop::new();
        stop.stop();
        assert_eq!(played.whole_question(&stop), [Err(Error::Stopped)]);
        assert_eq!(played.table().opened, 0);
    }

    #[test]
    fn a_stop_closes_the_connection_that_nobody_reads() {
        let played = Played::new(course(Event::Later));
        let stop = Stop::new();
        let mut answer = played.question(&stop).unwrap();
        assert_eq!(answer.next(), Some(Ok(Piece::Text("a".into()))));
        assert_eq!(played.table().open.len(), 1);
        stop.stop();
        assert!(played.table().open.is_empty());
        assert_eq!(answer.next(), Some(Err(Error::Stopped)));
        assert_eq!(answer.next(), None);
    }

    #[test]
    fn an_old_stop_leaves_the_next_question_alone() {
        let events = course(Event::Later);
        let played = Played::new([events.clone(), events].concat());
        let old = Stop::new();
        let read = played.whole_question(&old);
        let answer = played.question(&Stop::new()).unwrap();
        old.stop();
        old.clone().stop();
        assert_eq!(played.table().open.len(), 1);
        assert_eq!(answer.collect::<Vec<_>>(), read);
        assert!(played.table().open.is_empty());
    }

    /// The question ends by itself at the same moment, on another thread.
    #[test]
    fn a_stop_and_a_drop_at_one_moment_close_once() {
        for _ in 0..200 {
            let played = Played::new(course(Event::Here));
            let stop = Stop::new();
            let answer = played.question(&stop).unwrap();
            let both = Arc::new(Barrier::new(2));
            let its = Arc::clone(&both);
            let dropped = thread::spawn(move || {
                its.wait();
                drop(answer);
            });
            both.wait();
            stop.stop();
            dropped.join().unwrap();
            let table = played.table();
            assert!(table.open.is_empty());
            assert_eq!(table.closes, 1);
        }
    }

    /// Before there is any connection, on every system.
    #[test]
    fn a_question_that_cannot_be_sent_is_refused_first() {
        let ask = |to, text: &str| {
            let refused = Service.ask(to, &question(text), &Stop::new());
            refused.unwrap_err()
        };
        let long = "a".repeat(Conversation::MAX_BYTES + 1);
        assert_eq!(ask(To::Default, &long), Error::TooLong);
        let name = "n".repeat(NAME_MAX + 1);
        assert_eq!(
            ask(To::Named(&name), "why"),
            Error::UnknownModel(name.clone())
        );
        let empty = Service.ask(To::Default, &Conversation::default(), &Stop::new());
        assert_eq!(empty.unwrap_err(), Error::Empty);
        let stop = Stop::new();
        stop.stop();
        let stopped = Service.ask(To::Default, &question("why"), &stop);
        assert_eq!(stopped.unwrap_err(), Error::Stopped);
    }

    #[cfg(not(target_os = "sumi"))]
    #[test]
    fn another_system_has_no_service() {
        assert_eq!(Service.list(), Err(Error::NoService));
        let refused = Service.ask(To::Default, &question("why"), &Stop::new());
        assert_eq!(refused.unwrap_err(), Error::NoService);
    }
}
