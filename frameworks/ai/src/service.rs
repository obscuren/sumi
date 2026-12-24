//! The client of `/svc/llm` (`sumi_proto::llm` has the messages and their order).
//!
//! What it says and how it reads the replies needs only a [`Link`], which the tests script. The
//! system calls are in `platform`.

use std::iter;
use std::time::Duration;

use sumi_abi::Error as Kernel;
use sumi_proto::llm::{self as wire, Ask, List, Next, TURN_TEXT_MAX, Turn};
use sumi_proto::{
    ACCESS_DENIED, BUSY, HEADER_LEN, Header, NOT_FOUND, OK, Status, UNAVAILABLE, from_error,
};

use crate::{Answer, Conversation, Error, Model, Models, Piece, Place, Result, Role, check};

/// How long the service may take to answer anything but [`Next`]. It does so at once, so this
/// is only for one that hangs.
const LIMIT: Duration = Duration::from_secs(10);

/// The longest request: a turn full of text, after its role, `more` and the length of the text.
const REQUEST_MAX: usize = HEADER_LEN + 4 + TURN_TEXT_MAX;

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
    fn list(&self) -> Result<Vec<Model>> {
        list(&mut platform::Connection::open().map_err(unopened)?)
    }

    fn ask(&self, model: Option<&str>, conversation: &Conversation) -> Result<Answer> {
        check(model, conversation)?;
        let link = platform::Connection::open().map_err(unopened)?;
        ask(link, model, conversation)
    }
}

/// A connection to the service. Dropping it closes it, which cancels a question.
trait Link {
    /// Sends `request`, a whole message, and gives the whole reply, whatever its status.
    /// Without a `limit` it waits as long as the service is there.
    fn call(&mut self, request: &mut [u8], limit: Option<Duration>) -> Reply;
}

/// The bytes of a reply, or the kernel's error if none came ([`from_error`]).
type Reply = std::result::Result<Vec<u8>, Status>;

/// Asks for the models.
fn list(link: &mut impl Link) -> Result<Vec<Model>> {
    let mut request = [0; HEADER_LEN];
    let n = List.encode(&mut request).map_err(unwritten)?;
    let reply = call(link, &mut request[..n], Some(LIMIT))?;
    accepted(&reply)?;
    let models = wire::Models::decode(&reply).map_err(unread)?.models;
    let model = |m: wire::Model| Model {
        name: m.name,
        place: if m.here {
            Place::ThisComputer
        } else {
            Place::Another(m.place)
        },
        default: m.default,
    };
    Ok(models.into_iter().map(model).collect())
}

/// Sends the question. The answer keeps the connection.
fn ask(
    mut link: impl Link + Send + 'static,
    model: Option<&str>,
    conversation: &Conversation,
) -> Result<Answer> {
    let mut request = vec![0; REQUEST_MAX];
    for (role, text) in conversation.turns() {
        for turn in parts(role, text) {
            let n = turn.encode(&mut request).map_err(unwritten)?;
            accepted(&call(&mut link, &mut request[..n], Some(LIMIT))?)?;
        }
    }
    let named = Ask {
        model: model.unwrap_or_default().into(),
        place: None,
    };
    let n = named.encode(&mut request).map_err(unwritten)?;
    let reply = call(&mut link, &mut request[..n], Some(LIMIT))?;
    if status(&reply)? == NOT_FOUND {
        return Err(model.map_or(Error::NoModel, |name| Error::UnknownModel(name.into())));
    }
    accepted(&reply)?;
    Ok(Answer::new(iter::repeat_with(move || next(&mut link))))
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
    let mut rest = Some(text);
    iter::from_fn(move || {
        let text = rest.take()?;
        let (part, after) = text.split_at(text.floor_char_boundary(TURN_TEXT_MAX));
        let more = !after.is_empty();
        rest = more.then_some(after);
        Some(Turn {
            role,
            more,
            text: part.into(),
        })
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

/// For a request that does not fit its message, which [`check`] and [`parts`] rule out.
fn unwritten(_: Status) -> Error {
    Error::Failed("the question cannot be sent".into())
}

/// The connection of the running system.
#[cfg(target_os = "sumi")]
mod platform {
    use std::time::Duration;

    use sumi_proto::llm::{PATH, REPLY_MAX};
    use sumi_proto::{NOT_FOUND, Status, from_error};
    use sumi_rt::{Handle, WAIT_FOREVER, deadline_after, handle_close, ns};

    use super::{LIMIT, Link, Reply};

    pub struct Connection(Handle);

    impl Connection {
        pub fn open() -> Result<Connection, Status> {
            // A program without a view has no service in it either.
            let view = ns::root().ok_or(NOT_FOUND)?;
            let opened = ns::open(view, PATH, 0, deadline(Some(LIMIT)));
            let _ = handle_close(view);
            opened.map(|(channel, _)| Connection(channel))
        }
    }

    impl Link for Connection {
        fn call(&mut self, request: &mut [u8], limit: Option<Duration>) -> Reply {
            let mut reply = vec![0; REPLY_MAX];
            // No message of the protocol carries handles, so there is room for none.
            let info = sumi_rt::call(self.0, request, &[], &mut reply, &mut [], deadline(limit))
                .map_err(from_error)?;
            reply.truncate(info.bytes as usize);
            Ok(reply)
        }
    }

    impl Drop for Connection {
        fn drop(&mut self) {
            let _ = handle_close(self.0);
        }
    }

    fn deadline(limit: Option<Duration>) -> u64 {
        limit.map_or(WAIT_FOREVER, |limit| {
            deadline_after(u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX))
        })
    }
}

/// Another system has no `/svc/llm`, so there is never a connection.
#[cfg(not(target_os = "sumi"))]
mod platform {
    use std::time::Duration;

    use sumi_proto::{NOT_FOUND, Status};

    use super::{Link, Reply};

    pub enum Connection {}

    impl Connection {
        pub fn open() -> Result<Connection, Status> {
            Err(NOT_FOUND)
        }
    }

    impl Link for Connection {
        fn call(&mut self, _: &mut [u8], _: Option<Duration>) -> Reply {
            match *self {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use sumi_proto::BAD_MESSAGE;
    use sumi_proto::llm::{ASK, LIST, NAME_MAX, NEXT, TURN, WHY_MAX};

    use super::*;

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
        let mut answer = ask(link, Some("mac"), &conversation).unwrap();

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
    fn no_name_asks_for_the_default() {
        let (link, seen) = script([bare(TURN, OK), bare(ASK, OK)]);
        let _answer = ask(link, None, &question("why")).unwrap();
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
        let answer = ask(link, None, &question("why")).unwrap();
        assert!(!seen.closed());
        drop(answer);
        assert!(seen.closed());
    }

    #[test]
    fn a_service_that_goes_away_is_gone() {
        let (link, _) = script([bare(TURN, OK)]);
        let gone = ask(link, None, &question("why")).unwrap_err();
        assert_eq!(gone, Error::Gone);

        let (link, _) = script([bare(TURN, OK), bare(ASK, OK)]);
        let answer = ask(link, None, &question("why")).unwrap();
        assert_eq!(answer.collect::<Vec<_>>(), [Err(Error::Gone)]);
    }

    #[test]
    fn a_refusal_ends_the_question() {
        let refused = |model, replies: Vec<Vec<u8>>| {
            let requests = replies.len();
            let (link, seen) = script(replies);
            let error = ask(link, model, &question("why")).unwrap_err();
            assert_eq!(seen.sent().len(), requests, "nothing is sent after it");
            assert!(seen.closed());
            error
        };
        assert_eq!(refused(None, vec![bare(TURN, BUSY)]), Error::Busy);
        let at_ask = |status| vec![bare(TURN, OK), bare(ASK, status)];
        assert_eq!(refused(None, at_ask(BUSY)), Error::Busy);
        assert_eq!(refused(None, at_ask(NOT_FOUND)), Error::NoModel);
        let unknown = Error::UnknownModel("mac".into());
        assert_eq!(refused(Some("mac"), at_ask(NOT_FOUND)), unknown);
        // Any other status, and a reply too short for one.
        let other = refused(None, at_ask(sumi_proto::UNSUPPORTED));
        assert!(matches!(other, Error::Failed(_)), "{other:?}");
        let short = refused(None, vec![vec![0; 3]]);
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
        let model = |name: &str, place: &str, here, default| wire::Model {
            name: name.into(),
            place: place.into(),
            here,
            default,
        };
        let (mut link, seen) = script([models(vec![
            model("mac", "My Mac", false, true),
            model("small", "Sumi", true, false),
        ])]);
        let expected = [
            Model {
                name: "mac".into(),
                place: Place::Another("My Mac".into()),
                default: true,
            },
            Model {
                name: "small".into(),
                place: Place::ThisComputer,
                default: false,
            },
        ];
        assert_eq!(list(&mut link).unwrap(), expected);
        assert_eq!(List::decode(&seen.sent()[0].0), Ok(List));

        let (mut link, _) = script([bare(LIST, OK)]);
        assert!(matches!(list(&mut link), Err(Error::Failed(_))));
        let (mut link, _) = script([bare(LIST, BUSY)]);
        assert_eq!(list(&mut link), Err(Error::Busy));
    }

    /// Before there is any connection, on every system.
    #[test]
    fn a_question_that_cannot_be_sent_is_refused_first() {
        let ask = |model, text: &str| Service.ask(model, &question(text)).unwrap_err();
        let long = "a".repeat(Conversation::MAX_BYTES + 1);
        assert_eq!(ask(None, &long), Error::TooLong);
        let name = "n".repeat(NAME_MAX + 1);
        assert_eq!(ask(Some(&name), "why"), Error::UnknownModel(name.clone()));
        let empty = Service.ask(None, &Conversation::default()).unwrap_err();
        assert_eq!(empty, Error::Empty);
    }

    #[cfg(not(target_os = "sumi"))]
    #[test]
    fn another_system_has_no_service() {
        assert_eq!(Service.list(), Err(Error::NoService));
        let refused = Service.ask(None, &question("why")).unwrap_err();
        assert_eq!(refused, Error::NoService);
    }
}
