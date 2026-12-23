//! What each connection to `/svc/model` may do next, and what is then to be done: the order, the
//! limits and the times of [`sumi_proto::model`], without a system call. The program hands in what
//! arrives and carries out the [`Act`]s.
//!
//! # What ends an answer, and what frees what
//!
//! An answer has a client's connection, a [`Pipe`] and a worker, a thread that reads it from the
//! model's server. The connection and the worker can each go first.
//!
//! - The user's slot ([`Slots`]) is the worker's. It is free when the worker has ended
//!   ([`Questions::ended`]), however the answer ended, so there are never more threads and
//!   connections to servers than slots.
//! - The worker hands its last piece over with its end, not through the pipe. So a client that has
//!   seen an answer end can ask the next question at once. An answer that is given up here, for a
//!   silent server or because nobody read it, is the exception: its worker still has to end, and
//!   until then the next question can be `BUSY`.
//! - The bytes of a question count as being sent ([`Waiting`]) until it is asked, refused or
//!   dropped, or [`UNASKED`] is over.
//!
//! The log tells of each answer its model's name, sizes, the time and how it ended. Nothing here
//! puts a question, an answer or a server's words in a line.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use modeld::models::{Entry, Found, List};
use modeld::pipe::{Pipe, Put};
use modeld::slots::{SlotId, Slots, Waiting};
use sumi_abi::Error;
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::model::{
    ASK, Ask, LIST, List as ListModels, MODELS_MAX, Models, NAME_MAX, NEXT, Next, PIECE_MAX,
    PLACE_MAX, Piece, QUESTION_MAX, Role, TURN, TURNS_MAX, Turn, WHY_MAX,
};
use sumi_proto::{BUSY, NOT_FOUND, OK, Status, UNSUPPORTED, from_error};

/// How long a client waits for the next piece before the server is given up. Each piece starts it
/// again, and it holds for the first piece too, whatever the worker is doing: finding the server,
/// connecting, or reading headers that come one byte at a time.
pub const SILENCE: Duration = Duration::from_secs(300);
/// How long an answer waits for its client to ask for the next piece.
pub const UNREAD: Duration = Duration::from_secs(300);
/// How long after its first `Turn` a question must be asked. Its bytes count until then, and enough
/// such questions would keep every other user from asking. A later `Turn` does not start the time
/// again: a client could then hold them for as long as it likes.
pub const UNASKED: Duration = Duration::from_secs(60);
/// The most connections one user may have. More than one is for questions typed while an answer
/// comes, and for asking which models there are.
pub const CONNECTIONS_PER_USER: usize = 16;
/// The most connections in all.
pub const CONNECTIONS_TOTAL: usize = 64;

/// A request that the order does not allow, or past a limit that waiting does not clear.
const INVALID: Status = from_error(Error::Invalid);
/// The longest reply. A `Models` is shorter: its entries have two texts, a length for each and two
/// flags.
const REPLY_MAX: usize = HEADER_LEN + 3 + PIECE_MAX;
const _: () = assert!(1 + MODELS_MAX * (4 + NAME_MAX + PLACE_MAX) < PIECE_MAX);
const _: () = assert!(WHY_MAX < PIECE_MAX);

/// The administrator's list, or why the file cannot be read as a whole.
pub type Listed = Rc<Result<List, String>>;

/// What is to be done, in this order.
pub enum Act {
    /// Send `bytes` on the connection `conn`.
    Reply { conn: u64, bytes: Vec<u8> },
    /// Start a worker. If that fails, [`Questions::ended`] must be told all the same.
    Start(Work),
    /// The answer was cancelled: break its connection to the server, but not in the loop, because
    /// that can take long.
    Break(Arc<Pipe>),
    /// A line for the log.
    Log(String),
}

/// One question for a worker.
pub struct Work {
    /// The client's connection. Never used again for another, so it also names the answer.
    pub conn: u64,
    pub entry: Entry,
    pub turns: Vec<(Role, String)>,
    pub pipe: Arc<Pipe>,
    /// How many bytes of the answer the worker has read, for the log.
    pub told: Arc<AtomicUsize>,
}

/// A client's connection.
struct Connection {
    /// Who opened it. It only shares the service out, and gives nobody a right.
    uid: u32,
    state: State,
}

enum State {
    /// The question is being sent.
    Asking(Question),
    Answering(Answer),
    /// There is no answer, and the next `Next` is told why.
    Failed(String),
    /// The question has ended.
    Over,
}

#[derive(Default)]
struct Question {
    turns: Vec<(Role, String)>,
    /// The last turn goes on in the next message.
    unfinished: bool,
    /// The bytes of its text, all of them counted in [`Waiting`].
    bytes: usize,
    /// When its first `Turn` came, if there was one.
    since: Option<Instant>,
}

impl Question {
    /// When to end it if it is not asked. Without a turn it holds nothing, and may stay.
    fn deadline(&self) -> Option<Instant> {
        self.since.map(|since| since + UNASKED)
    }
}

struct Answer {
    pipe: Arc<Pipe>,
    /// Where the model runs, as the client knows it.
    place: String,
    /// The `Next` that waits for a piece. The pipe is empty then.
    next: Option<u32>,
    /// When the client last asked for something or was given a piece.
    since: Instant,
}

impl Answer {
    /// When to end it if nothing happens until then. While the client waits that is the server's
    /// silence, and otherwise the client's.
    fn deadline(&self) -> Instant {
        if self.next.is_none() {
            return self.since + UNREAD;
        }
        self.pipe
            .last_put()
            .map_or(self.since, |put| put.max(self.since))
            + SILENCE
    }
}

/// An answer whose worker has not ended. Its connection may have closed.
struct Running {
    slot: SlotId,
    pipe: Arc<Pipe>,
    model: String,
    place: String,
    /// The bytes of the question.
    asked: usize,
    told: Arc<AtomicUsize>,
    began: Instant,
    /// It was cancelled because the server was silent, which is a failure.
    silent: bool,
}

impl Running {
    /// The line for the log about an answer that ended with `result`.
    fn line(&self, result: &str, now: Instant) -> Act {
        let seconds = now.saturating_duration_since(self.began).as_secs();
        let told = self.told.load(Ordering::Relaxed);
        Act::Log(format!(
            "modeld: {}: {} bytes, {told} bytes, {seconds} s, {result}",
            self.model, self.asked
        ))
    }
}

/// All connections, and all answers.
#[derive(Default)]
pub struct Questions {
    connections: HashMap<u64, Connection>,
    waiting: Waiting,
    slots: Slots,
    /// By the connection of each.
    running: HashMap<u64, Running>,
}

impl Questions {
    /// The user `uid` opens the connection `conn`.
    ///
    /// # Errors
    ///
    /// `BUSY` past the user's share or the total.
    pub fn open(&mut self, conn: u64, uid: u32) -> Result<(), Status> {
        let mine = self.connections.values().filter(|c| c.uid == uid).count();
        if mine >= CONNECTIONS_PER_USER || self.connections.len() >= CONNECTIONS_TOTAL {
            return Err(BUSY);
        }
        let state = State::Asking(Question::default());
        self.connections.insert(conn, Connection { uid, state });
        Ok(())
    }

    /// The connection `conn` has closed, which cancels its question.
    pub fn closed(&mut self, conn: u64) -> Vec<Act> {
        let mut acts = Vec::new();
        // Nobody is left to tell a `Next` that waited.
        let _ = self.end_question(conn, &mut acts);
        self.connections.remove(&conn);
        acts
    }

    /// The message `msg` came on `conn`. `listed` gives the administrator's list as it is now.
    pub fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        listed: &mut dyn FnMut() -> Listed,
        now: Instant,
    ) -> Vec<Act> {
        let mut acts = Vec::new();
        let Ok(header) = Header::decode(msg) else {
            return acts;
        };
        // Only a request is answered: a reply sent back here would go round for ever.
        if header.txid == 0 || header.status != OK || !self.connections.contains_key(&conn) {
            return acts;
        }
        let done = match header.ordinal {
            LIST => {
                let reply = ListModels::decode(msg).map(|_| models(&listed()));
                acts.push(match reply {
                    Ok(models) => reply_with(conn, header.txid, |buf| models.encode(buf)),
                    Err(status) => bare(conn, &header, status),
                });
                return acts;
            }
            TURN => self.turn(conn, msg, now),
            ASK => self.ask(conn, msg, listed, now, &mut acts),
            NEXT => self.next(conn, msg, header.txid, now, &mut acts),
            _ => {
                acts.push(bare(conn, &header, UNSUPPORTED));
                return acts;
            }
        };
        match done {
            // It is answered with a piece, when there is one.
            Ok(()) if header.ordinal == NEXT => {}
            // Before the worker starts.
            Ok(()) => acts.insert(0, bare(conn, &header, OK)),
            Err(status) => {
                // In the order they came.
                if let Some(txid) = self.end_question(conn, &mut acts) {
                    let next = Header {
                        txid,
                        ..Header::new(NEXT)
                    };
                    acts.push(bare(conn, &next, INVALID));
                }
                acts.push(bare(conn, &header, status));
            }
        }
        acts
    }

    /// A [`Turn`].
    fn turn(&mut self, conn: u64, msg: &[u8], now: Instant) -> Result<(), Status> {
        let Some(Connection {
            uid,
            state: State::Asking(question),
        }) = self.connections.get_mut(&conn)
        else {
            return Err(INVALID);
        };
        let Turn { role, more, text } = Turn::decode(msg)?;
        let full = question.turns.len() == TURNS_MAX;
        let too_long = text.len() > QUESTION_MAX - question.bytes;
        let begun = if question.unfinished {
            question.turns.last_mut()
        } else {
            None
        };
        let allowed = begun.as_ref().map_or(!full, |(from, _)| *from == role);
        if !allowed || too_long {
            return Err(INVALID);
        }
        self.waiting.add(*uid, text.len())?;
        question.bytes += text.len();
        match begun {
            Some((_, begun)) => begun.push_str(&text),
            None => question.turns.push((role, text)),
        }
        question.unfinished = more;
        question.since.get_or_insert(now);
        Ok(())
    }

    /// An [`Ask`].
    fn ask(
        &mut self,
        conn: u64,
        msg: &[u8],
        listed: &mut dyn FnMut() -> Listed,
        now: Instant,
        acts: &mut Vec<Act>,
    ) -> Result<(), Status> {
        let Some(connection) = self.connections.get_mut(&conn) else {
            return Err(INVALID);
        };
        let State::Asking(question) = &mut connection.state else {
            return Err(INVALID);
        };
        let ask = Ask::decode(msg)?;
        if question.turns.is_empty() || question.unfinished {
            return Err(INVALID);
        }
        let listed = listed();
        let found = match &*listed {
            Ok(list) => list.find(&ask.model),
            Err(why) => Found::Bad(why),
        };
        let bytes = question.bytes;
        connection.state = match found {
            Found::None => return Err(NOT_FOUND),
            Found::Bad(why) => State::Failed(why.into()),
            Found::Good(entry) => {
                let slot = self.slots.start(connection.uid)?;
                let pipe = Arc::new(Pipe::default());
                let told = Arc::new(AtomicUsize::new(0));
                self.running.insert(
                    conn,
                    Running {
                        slot,
                        pipe: pipe.clone(),
                        model: entry.name.clone(),
                        place: entry.place.clone(),
                        asked: bytes,
                        told: told.clone(),
                        began: now,
                        silent: false,
                    },
                );
                acts.push(Act::Start(Work {
                    conn,
                    entry: entry.clone(),
                    turns: std::mem::take(&mut question.turns),
                    pipe: pipe.clone(),
                    told,
                }));
                State::Answering(Answer {
                    pipe,
                    place: entry.place.clone(),
                    next: None,
                    since: now,
                })
            }
        };
        self.waiting.remove(connection.uid, bytes);
        Ok(())
    }

    /// A [`Next`].
    fn next(
        &mut self,
        conn: u64,
        msg: &[u8],
        txid: u32,
        now: Instant,
        acts: &mut Vec<Act>,
    ) -> Result<(), Status> {
        let Some(Connection { state, .. }) = self.connections.get_mut(&conn) else {
            return Err(INVALID);
        };
        match state {
            State::Answering(answer) if answer.next.is_none() => {
                Next::decode(msg)?;
                answer.next = Some(txid);
                answer.since = now;
                acts.extend(self.told(conn, now));
            }
            State::Failed(why) => {
                Next::decode(msg)?;
                acts.push(piece(conn, txid, &failed(why)));
                *state = State::Over;
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }

    /// The worker of `conn` says that there may be a piece. A `Next` that waits is answered with it.
    pub fn told(&mut self, conn: u64, now: Instant) -> Vec<Act> {
        let Some(Connection { state, .. }) = self.connections.get_mut(&conn) else {
            return Vec::new();
        };
        let State::Answering(answer) = state else {
            return Vec::new();
        };
        let Some(txid) = answer.next else {
            return Vec::new();
        };
        let Some(next) = answer.pipe.take() else {
            return Vec::new();
        };
        answer.next = None;
        answer.since = now;
        if matches!(next, Piece::End { .. } | Piece::Failed(_)) {
            *state = State::Over;
        }
        vec![piece(conn, txid, &next)]
    }

    /// The worker of `conn` has ended, or could not start. `last` is the answer's last piece, or
    /// none if the worker did not get that far. After a cancel both are possible, and neither is
    /// told; otherwise none means that something in `modeld` went wrong.
    pub fn ended(&mut self, conn: u64, last: Option<Piece>, now: Instant) -> Vec<Act> {
        let Some(running) = self.running.remove(&conn) else {
            return Vec::new();
        };
        self.slots.end(running.slot);
        let last =
            last.unwrap_or_else(|| failed(&format!("{}: asking it went wrong", running.place)));
        let result = match &last {
            _ if running.silent => "failed",
            // The pipe takes a last piece at once, and refuses it after a cancel.
            _ if running.pipe.put(last.clone()) == Put::Refused => "cancelled",
            Piece::End { cut_short: false } => "whole",
            Piece::End { cut_short: true } => "cut short",
            _ => "failed",
        };
        let mut acts = vec![running.line(result, now)];
        acts.extend(self.told(conn, now));
        acts
    }

    /// Ends the questions and the answers whose time is over.
    pub fn tick(&mut self, now: Instant) -> Vec<Act> {
        let mut acts = Vec::new();
        for (&conn, connection) in &mut self.connections {
            let answer = match &mut connection.state {
                State::Answering(answer) => answer,
                State::Asking(question) => {
                    if question.deadline().is_some_and(|end| end <= now) {
                        self.waiting.remove(connection.uid, question.bytes);
                        connection.state = State::Over;
                    }
                    continue;
                }
                State::Failed(_) | State::Over => continue,
            };
            if answer.deadline() > now {
                continue;
            }
            answer.pipe.cancel();
            acts.push(Act::Break(answer.pipe.clone()));
            connection.state = if let Some(txid) = answer.next {
                let why = format!("{} sent nothing for {}", answer.place, minutes(SILENCE));
                acts.push(piece(conn, txid, &failed(&why)));
                if let Some(running) = self.running.get_mut(&conn) {
                    running.silent = true;
                }
                State::Over
            } else {
                State::Failed(format!("the answer was not read for {}", minutes(UNREAD)))
            };
        }
        acts
    }

    /// When [`Questions::tick`] has something to do, if nothing happens until then.
    pub fn next_wake(&self) -> Option<Instant> {
        let deadlines = self.connections.values().filter_map(|c| match &c.state {
            State::Asking(question) => question.deadline(),
            State::Answering(answer) => Some(answer.deadline()),
            State::Failed(_) | State::Over => None,
        });
        deadlines.min()
    }

    /// The service stops: cancels every answer.
    pub fn stop(&mut self, now: Instant) -> Vec<Act> {
        let end = |(_, running): (u64, Running)| {
            running.pipe.cancel();
            running.line("cancelled", now)
        };
        self.running.drain().map(end).collect()
    }

    /// Ends the question on `conn`: drops what was sent, and cancels an answer. Gives the `Next`
    /// that waited for a piece.
    fn end_question(&mut self, conn: u64, acts: &mut Vec<Act>) -> Option<u32> {
        let connection = self.connections.get_mut(&conn)?;
        match std::mem::replace(&mut connection.state, State::Over) {
            State::Asking(question) => {
                self.waiting.remove(connection.uid, question.bytes);
                None
            }
            State::Answering(answer) => {
                answer.pipe.cancel();
                acts.push(Act::Break(answer.pipe));
                answer.next
            }
            State::Failed(_) | State::Over => None,
        }
    }
}

fn models(listed: &Result<List, String>) -> Models {
    // A file that cannot be read lists none. Whoever asks a model is told why.
    let models = listed.as_ref().map_or_else(|_| Vec::new(), List::models);
    Models { models }
}

/// `why` as a last piece, cut to what fits in one.
pub fn failed(why: &str) -> Piece {
    Piece::Failed(why[..why.floor_char_boundary(WHY_MAX)].into())
}

fn minutes(time: Duration) -> String {
    format!("{} minutes", time.as_secs() / 60)
}

fn piece(conn: u64, txid: u32, piece: &Piece) -> Act {
    reply_with(conn, txid, |buf| piece.encode(buf))
}

/// The reply that `encode` writes, to the request `txid`.
fn reply_with(
    conn: u64,
    txid: u32,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Act {
    let mut bytes = vec![0; REPLY_MAX];
    // Neither fails: every reply fits, and has a header.
    let len = encode(&mut bytes).unwrap_or(HEADER_LEN);
    bytes.truncate(len);
    let _ = set_txid(&mut bytes, txid);
    Act::Reply { conn, bytes }
}

/// A bare `status`, the reply to the request with `header`.
fn bare(conn: u64, header: &Header, status: Status) -> Act {
    let mut bytes = vec![0; HEADER_LEN];
    // A header fits its own length.
    let _ = header.reply(status).encode(&mut bytes);
    Act::Reply { conn, bytes }
}

#[cfg(test)]
mod tests {
    use modeld::slots::{ANSWERS_TOTAL, WAITING_PER_USER};
    use sumi_proto::BAD_MESSAGE;
    use sumi_proto::model::{ANSWER_MAX, Model, TURN_TEXT_MAX};

    use super::*;

    const LISTED: &str = r#"
default = "mac"
[model.mac]
kind = "chat-completions"
address = "http://10.0.2.2:8081/v1"
model = "m"
place = "My Mac"
plain_http = true
[model.bad]
kind = "chat-completions"
address = "http://example.com/v1"
model = "m"
place = "Afar"
"#;
    const INVALID: Status = from_error(Error::Invalid);
    const END: Piece = Piece::End { cut_short: false };

    /// The service with its clients, each with one connection at a time to keep track of.
    struct Service {
        questions: Questions,
        listed: Listed,
        now: Instant,
        txid: u32,
        work: Vec<Work>,
        broken: Vec<Arc<Pipe>>,
        log: Vec<String>,
        replies: Vec<(u64, Vec<u8>)>,
    }

    impl Service {
        fn new() -> Service {
            Service {
                questions: Questions::default(),
                listed: Rc::new(List::parse(LISTED)),
                now: Instant::now(),
                txid: 0,
                work: Vec::new(),
                broken: Vec::new(),
                log: Vec::new(),
                replies: Vec::new(),
            }
        }

        /// A service where user `conn` has sent one turn on the connection `conn`, for each.
        fn with_turns(conns: &[u64]) -> Service {
            let mut s = Service::new();
            for &conn in conns {
                s.questions.open(conn, conn as u32).unwrap();
                assert_eq!(s.turn(conn, Role::User, false, "hi"), Some(OK));
            }
            s
        }

        fn act(&mut self, acts: Vec<Act>) {
            for act in acts {
                match act {
                    Act::Reply { conn, bytes } => self.replies.push((conn, bytes)),
                    Act::Start(work) => self.work.push(work),
                    Act::Break(pipe) => self.broken.push(pipe),
                    Act::Log(line) => self.log.push(line),
                }
            }
        }

        fn send(&mut self, conn: u64, mut bytes: Vec<u8>) {
            self.txid += 1;
            set_txid(&mut bytes, self.txid).unwrap();
            let listed = self.listed.clone();
            let acts = self
                .questions
                .request(conn, &bytes, &mut || listed.clone(), self.now);
            self.act(acts);
        }

        /// The one reply since the last look, which is to the last request.
        fn reply(&mut self) -> Option<Vec<u8>> {
            let mut replies = std::mem::take(&mut self.replies);
            assert!(replies.len() < 2, "{replies:?}");
            let (_, bytes) = replies.pop()?;
            assert_eq!(Header::decode(&bytes).unwrap().txid, self.txid);
            Some(bytes)
        }

        fn status(&mut self) -> Option<Status> {
            self.reply().map(|b| Header::decode(&b).unwrap().status)
        }

        fn turn(&mut self, conn: u64, role: Role, more: bool, text: &str) -> Option<Status> {
            self.send_turn(conn, role, more, text);
            self.status()
        }

        fn send_turn(&mut self, conn: u64, role: Role, more: bool, text: &str) {
            let text = text.into();
            let mut bytes = vec![0; HEADER_LEN + TURN_TEXT_MAX + 4];
            let n = Turn { role, more, text }.encode(&mut bytes).unwrap();
            self.send(conn, bytes[..n].to_vec());
        }

        fn ask(&mut self, conn: u64, model: &str) -> Option<Status> {
            self.send_ask(conn, model);
            self.status()
        }

        fn send_ask(&mut self, conn: u64, model: &str) {
            let mut bytes = vec![0; HEADER_LEN + 64];
            let model = model.into();
            let n = Ask { model }.encode(&mut bytes).unwrap();
            self.send(conn, bytes[..n].to_vec());
        }

        fn list(&mut self, conn: u64) -> Vec<Model> {
            self.send(conn, bare(LIST));
            Models::decode(&self.reply().unwrap()).unwrap().models
        }

        fn send_next(&mut self, conn: u64) {
            self.send(conn, bare(NEXT));
        }

        /// The answer to a `Next`, or none while it waits.
        fn next(&mut self, conn: u64) -> Option<Result<Piece, Status>> {
            self.send_next(conn);
            self.piece()
        }

        fn piece(&mut self) -> Option<Result<Piece, Status>> {
            let bytes = self.reply()?;
            Some(match Header::decode(&bytes).unwrap().status {
                OK => Ok(Piece::decode(&bytes).unwrap()),
                status => Err(status),
            })
        }

        /// The worker of `conn` puts `piece`, and tells the loop when it must.
        fn put(&mut self, at: usize, piece: Piece) {
            let work = &self.work[at];
            if let Piece::Text(text) = &piece {
                work.told.fetch_add(text.len(), Ordering::Relaxed);
            }
            let conn = work.conn;
            if work.pipe.put(piece) == Put::Wake {
                let acts = self.questions.told(conn, self.now);
                self.act(acts);
            }
        }

        /// The worker ends, with `last`.
        fn end(&mut self, at: usize, last: Option<Piece>) {
            let conn = self.work[at].conn;
            let acts = self.questions.ended(conn, last, self.now);
            self.act(acts);
        }

        fn close(&mut self, conn: u64) {
            let acts = self.questions.closed(conn);
            self.act(acts);
            assert_eq!(self.replies, []);
        }

        fn wait(&mut self, time: Duration) {
            // The pipe looks at the real clock.
            self.now = self.now.max(Instant::now()) + time;
            let acts = self.questions.tick(self.now);
            self.act(acts);
        }

        /// Nothing is counted any more once the connections in `conns` are closed.
        fn holds_nothing(mut self, conns: &[u64]) {
            for &conn in conns {
                self.close(conn);
            }
            let q = &self.questions;
            assert!(q.connections.is_empty() && q.running.is_empty());
            assert_eq!(q.next_wake(), None);
            for uid in 1..=ANSWERS_TOTAL as u32 {
                assert_eq!(self.questions.waiting.add(uid, WAITING_PER_USER), Ok(()));
                assert!(self.questions.slots.start(uid).is_ok());
            }
        }
    }

    fn bare(ordinal: u32) -> Vec<u8> {
        let mut bytes = vec![0; HEADER_LEN];
        Header::new(ordinal).encode(&mut bytes).unwrap();
        bytes
    }

    fn text(text: &str) -> Piece {
        Piece::Text(text.into())
    }

    fn failed(why: &str) -> Piece {
        Piece::Failed(why.into())
    }

    #[test]
    fn a_question_and_its_answer() {
        let mut s = Service::new();
        s.questions.open(1, 1000).unwrap();
        assert_eq!(s.turn(1, Role::System, false, "short"), Some(OK));
        assert_eq!(s.turn(1, Role::User, false, ""), Some(OK));
        assert_eq!(s.turn(1, Role::User, true, "on"), Some(OK));
        assert_eq!(s.turn(1, Role::User, false, "e"), Some(OK));
        assert_eq!(s.ask(1, ""), Some(OK));
        assert_eq!(
            s.work[0].turns,
            [
                (Role::System, "short".to_owned()),
                (Role::User, String::new()),
                (Role::User, "one".to_owned())
            ]
        );
        assert_eq!(s.work[0].entry.name, "mac");
        // A `Next` before there is a piece waits; one after has it at once.
        assert_eq!(s.next(1), None);
        s.put(0, Piece::Thinking);
        assert_eq!(s.piece(), Some(Ok(Piece::Thinking)));
        s.put(0, text("ja"));
        assert_eq!(s.piece(), None);
        assert_eq!(s.next(1), Some(Ok(text("ja"))));
        assert_eq!(s.next(1), None);
        s.now += Duration::from_secs(12);
        s.end(0, Some(END));
        assert_eq!(s.piece(), Some(Ok(END)));
        assert_eq!(s.log, ["modeld: mac: 8 bytes, 2 bytes, 12 s, whole"]);
        assert!(s.broken.is_empty());
        s.holds_nothing(&[1]);
    }

    #[test]
    fn the_models_are_told_at_any_time() {
        let mut s = Service::new();
        s.questions.open(1, 1).unwrap();
        let mac = [Model {
            name: "mac".into(),
            place: "My Mac".into(),
            here: false,
            default: true,
        }];
        assert_eq!(s.list(1), mac);
        // Between a turn's parts, while an answer comes, while a `Next` waits, and at the end.
        s.turn(1, Role::User, true, "a");
        assert_eq!(s.list(1), mac);
        assert_eq!(s.turn(1, Role::User, false, "b"), Some(OK));
        assert_eq!(s.ask(1, "mac"), Some(OK));
        assert_eq!(s.work[0].turns, [(Role::User, "ab".to_owned())]);
        assert_eq!(s.list(1), mac);
        assert_eq!(s.next(1), None);
        let waits = s.txid;
        assert_eq!(s.list(1), mac);
        s.txid = waits;
        s.end(0, Some(END));
        assert_eq!(s.piece(), Some(Ok(END)));
        assert_eq!(s.list(1), mac);
        assert_eq!(s.next(1), Some(Err(INVALID)));
        assert_eq!(s.list(1), mac);
        // No file, and one that cannot be read, list none.
        s.listed = Rc::new(Ok(List::default()));
        assert_eq!(s.list(1), []);
        s.listed = Rc::new(Err("line 1".into()));
        assert_eq!(s.list(1), []);
    }

    #[test]
    fn what_the_order_does_not_allow_ends_the_question() {
        type Step = fn(&mut Service) -> Option<Status>;
        let start = |s: &mut Service| s.turn(1, Role::User, false, "a");
        let part = |s: &mut Service| s.turn(1, Role::User, true, "a");
        let asked = |s: &mut Service| {
            s.turn(1, Role::User, false, "a");
            s.ask(1, "")
        };
        let cases: [(Step, Step); 6] = [
            // An empty question, an unfinished turn, a part of another role.
            (|_| Some(OK), |s| s.ask(1, "")),
            (part, |s| s.ask(1, "")),
            (part, |s| s.turn(1, Role::Assistant, false, "b")),
            // Too early, and too late.
            (start, |s| s.next(1).map(Result::unwrap_err)),
            (asked, |s| s.ask(1, "")),
            (asked, |s| s.turn(1, Role::User, false, "b")),
        ];
        for (at, (before, step)) in cases.into_iter().enumerate() {
            let mut s = Service::new();
            s.questions.open(1, 1).unwrap();
            assert_eq!(before(&mut s), Some(OK), "{at}");
            assert_eq!(step(&mut s), Some(INVALID), "{at}");
            over(&mut s, 1);
            if at >= 4 {
                assert!(s.work[0].pipe.cancelled(), "{at}");
                assert!(Arc::ptr_eq(&s.broken[0], &s.work[0].pipe), "{at}");
                s.end(0, None);
                assert!(s.log[0].ends_with("cancelled"), "{at}");
            }
            s.holds_nothing(&[1]);
        }
    }

    /// The connection `conn` takes no question any more, and still tells the models.
    fn over(s: &mut Service, conn: u64) {
        assert_eq!(s.turn(conn, Role::User, false, "a"), Some(INVALID));
        assert_eq!(s.ask(conn, ""), Some(INVALID));
        assert_eq!(s.next(conn), Some(Err(INVALID)));
        assert_eq!(s.list(conn).len(), 1);
    }

    #[test]
    fn a_request_while_a_next_waits_cancels() {
        let ask = || {
            let mut bytes = vec![0; HEADER_LEN + 1];
            Ask { model: "".into() }.encode(&mut bytes).unwrap();
            bytes
        };
        for (ordinal, bytes) in [(ASK, ask()), (NEXT, bare(NEXT))] {
            let mut s = Service::with_turns(&[1]);
            s.ask(1, "");
            s.send_next(1);
            assert_eq!(s.replies, []);
            s.send(1, bytes);
            // Both are answered, in the order they came.
            let statuses: Vec<_> = std::mem::take(&mut s.replies)
                .iter()
                .map(|(_, bytes)| Header::decode(bytes).unwrap())
                .map(|h| (h.txid, h.ordinal, h.status))
                .collect();
            assert_eq!(
                statuses,
                [(s.txid - 1, NEXT, INVALID), (s.txid, ordinal, INVALID)]
            );
            cancelled_and_over(s);
        }
    }

    /// The answer on the connection 1 was cancelled by a refusal.
    fn cancelled_and_over(mut s: Service) {
        assert!(s.work[0].pipe.cancelled());
        assert_eq!(s.broken.len(), 1);
        // What the worker still brings goes nowhere, and its slot is taken until it ends.
        s.put(0, text("a"));
        s.questions.open(2, 1).unwrap();
        s.turn(2, Role::User, false, "a");
        assert_eq!(s.ask(2, ""), Some(BUSY));
        s.end(0, Some(END));
        assert_eq!(s.replies, []);
        assert_eq!(s.log, ["modeld: mac: 2 bytes, 1 bytes, 0 s, cancelled"]);
        over(&mut s, 1);
        s.holds_nothing(&[1, 2]);
    }

    #[test]
    fn a_question_has_limits() {
        let mut s = Service::new();
        s.questions.open(1, 1).unwrap();
        for _ in 0..TURNS_MAX - 1 {
            assert_eq!(s.turn(1, Role::User, false, ""), Some(OK));
        }
        // Counted at the first part of a turn, so the last one may have more.
        assert_eq!(s.turn(1, Role::User, true, ""), Some(OK));
        assert_eq!(s.turn(1, Role::User, false, "a"), Some(OK));
        assert_eq!(s.turn(1, Role::User, false, ""), Some(INVALID));
        over(&mut s, 1);

        let part = "a".repeat(TURN_TEXT_MAX);
        s.questions.open(2, 1).unwrap();
        for _ in 0..QUESTION_MAX / TURN_TEXT_MAX {
            assert_eq!(s.turn(2, Role::User, true, &part), Some(OK));
        }
        assert_eq!(s.turn(2, Role::User, true, ""), Some(OK));
        assert_eq!(s.turn(2, Role::User, false, "a"), Some(INVALID));
        over(&mut s, 2);
        s.holds_nothing(&[1, 2]);
    }

    #[test]
    fn too_many_bytes_being_sent_are_busy() {
        let part = "a".repeat(TURN_TEXT_MAX);
        let mut s = Service::new();
        let fill = |s: &mut Service, conn: u64, uid: u32, parts: usize| {
            s.questions.open(conn, uid).unwrap();
            for _ in 0..parts {
                assert_eq!(s.turn(conn, Role::User, false, &part), Some(OK));
            }
        };
        let whole = QUESTION_MAX / TURN_TEXT_MAX;
        fill(&mut s, 1, 1, whole);
        fill(&mut s, 2, 1, whole);
        fill(&mut s, 3, 1, 0);
        assert_eq!(s.turn(3, Role::User, false, "a"), Some(BUSY));
        over(&mut s, 3);
        // Another user is not held up. A question that is asked, dropped or refused counts no more.
        fill(&mut s, 4, 2, whole);
        assert_eq!(s.ask(1, ""), Some(OK));
        fill(&mut s, 5, 1, whole);
        s.close(2);
        fill(&mut s, 6, 1, whole);
        assert_eq!(s.ask(6, "none"), Some(NOT_FOUND));
        fill(&mut s, 7, 1, whole);
        assert_eq!(s.ask(7, "bad"), Some(OK));
        fill(&mut s, 8, 1, whole);
        assert_eq!(s.ask(8, ""), Some(BUSY));
        fill(&mut s, 9, 1, whole);
        s.end(0, Some(END));
        s.holds_nothing(&[1, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn answers_have_slots() {
        let mut s = Service::with_turns(&[1, 2, 3, 4, 5]);
        s.questions.open(6, 1).unwrap();
        s.turn(6, Role::User, false, "a");
        assert_eq!(s.ask(1, ""), Some(OK));
        assert_eq!(s.ask(6, ""), Some(BUSY));
        over(&mut s, 6);
        for conn in 2..=4 {
            assert_eq!(s.ask(conn, ""), Some(OK));
        }
        assert_eq!(s.ask(5, ""), Some(BUSY));
        // A client that left does not free the slot. The end of its worker does, and before a
        // client can know of the end: it may ask again at once.
        s.close(1);
        s.questions.open(7, 5).unwrap();
        s.turn(7, Role::User, false, "a");
        assert_eq!(s.ask(7, ""), Some(BUSY));
        s.end(0, None);
        s.questions.open(8, 5).unwrap();
        s.turn(8, Role::User, false, "a");
        assert_eq!(s.ask(8, ""), Some(OK));
        for at in 1..5 {
            s.end(at, Some(END));
        }
        s.holds_nothing(&[2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn a_model_that_cannot_be_asked() {
        // Listed and unusable: taken, and then the reason.
        let mut s = Service::with_turns(&[1, 2]);
        assert_eq!(s.ask(1, "bad"), Some(OK));
        assert_eq!(
            s.next(1),
            Some(Ok(failed(
                "bad: plain http is not allowed for this address"
            )))
        );
        over(&mut s, 1);
        // Not listed.
        assert_eq!(s.ask(2, "other"), Some(NOT_FOUND));
        over(&mut s, 2);
        assert!(s.work.is_empty() && s.log.is_empty());
        s.holds_nothing(&[1, 2]);

        // Without a file, or a default in it, the default is not listed either.
        let no_default = LISTED.replace("default = \"mac\"", "");
        for listed in [Ok(List::default()), List::parse(&no_default)] {
            let mut s = Service::with_turns(&[1]);
            s.listed = Rc::new(listed);
            assert_eq!(s.ask(1, ""), Some(NOT_FOUND));
        }
        // A default that is not in the file has a reason, and so has a file nobody can read.
        for listed in [
            List::parse(&LISTED.replace("default = \"mac\"", "default = \"pc\"")),
            Err("why".into()),
        ] {
            let mut s = Service::with_turns(&[1, 2]);
            s.listed = Rc::new(listed);
            assert_eq!(s.ask(1, ""), Some(OK));
            assert!(matches!(s.next(1), Some(Ok(Piece::Failed(_)))));
            let known = s.listed.is_ok();
            assert_eq!(s.ask(2, "other"), Some(if known { NOT_FOUND } else { OK }));
        }
    }

    #[test]
    fn messages_that_cannot_be_read() {
        let short = |ordinal| {
            let mut bytes = bare(ordinal);
            bytes.push(200);
            bytes
        };
        // The models can be asked for again: that is no part of the question. Nor is an ordinal
        // that the service does not know.
        let mut s = Service::with_turns(&[1]);
        s.send(1, short(LIST));
        assert_eq!(s.status(), Some(BAD_MESSAGE));
        s.send(1, short(LIST + 0x100));
        assert_eq!(s.status(), Some(UNSUPPORTED));
        assert_eq!(s.ask(1, ""), Some(OK));
        s.send(1, short(NEXT));
        assert_eq!(s.status(), Some(BAD_MESSAGE));
        assert!(s.work[0].pipe.cancelled());
        over(&mut s, 1);
        for ordinal in [TURN, ASK] {
            let mut s = Service::with_turns(&[1]);
            s.send(1, short(ordinal));
            assert_eq!(s.status(), Some(BAD_MESSAGE));
            over(&mut s, 1);
        }
        // No request at all: nothing to answer.
        let mut s = Service::with_turns(&[1]);
        let listed = s.listed.clone();
        let mut reply = bare(NEXT);
        set_txid(&mut reply, 3).unwrap();
        reply[8..12].copy_from_slice(&BUSY.to_le_bytes());
        for bytes in [&[][..], &[1; 7], &bare(NEXT), &reply] {
            let acts = s.questions.request(1, bytes, &mut || listed.clone(), s.now);
            assert!(acts.is_empty(), "{bytes:?}");
        }
        // Nor on a connection that is not open.
        s.send(9, bare(LIST));
        s.send(9, bare(NEXT));
        assert_eq!(s.replies, []);
        assert_eq!(s.ask(1, ""), Some(OK));
    }

    #[test]
    fn a_client_that_leaves_cancels() {
        for waits in [false, true] {
            let mut s = Service::with_turns(&[1]);
            s.ask(1, "");
            s.put(0, text("abc"));
            if waits {
                s.next(1);
                s.next(1);
            }
            s.close(1);
            assert!(s.work[0].pipe.cancelled());
            assert_eq!(s.broken.len(), 1);
            // The worker's late packet, and its end.
            let acts = s.questions.told(1, s.now);
            assert!(acts.is_empty());
            s.end(0, Some(END));
            assert_eq!(s.log, ["modeld: mac: 2 bytes, 3 bytes, 0 s, cancelled"]);
            // An end comes once.
            s.end(0, Some(END));
            assert_eq!(s.log.len(), 1);
            s.holds_nothing(&[]);
        }
    }

    #[test]
    fn the_log_tells_how_an_answer_ended() {
        for (last, piece, result) in [
            (Some(END), END, "whole"),
            (
                Some(Piece::End { cut_short: true }),
                Piece::End { cut_short: true },
                "cut short",
            ),
            (Some(failed("SECRET")), failed("SECRET"), "failed"),
            // A worker that did not come to an end.
            (None, failed("My Mac: asking it went wrong"), "failed"),
        ] {
            let mut s = Service::with_turns(&[1]);
            s.ask(1, "");
            s.end(0, last);
            assert_eq!(
                s.log,
                [format!("modeld: mac: 2 bytes, 0 bytes, 0 s, {result}")]
            );
            assert_eq!(s.next(1), Some(Ok(piece)));
            over(&mut s, 1);
            s.holds_nothing(&[1]);
        }
    }

    #[test]
    fn a_silent_server_is_given_up() {
        let mut s = Service::with_turns(&[1]);
        s.ask(1, "");
        assert_eq!(s.next(1), None);
        s.wait(SILENCE / 2);
        assert_eq!(s.replies, []);
        s.wait(SILENCE / 2);
        assert_eq!(
            s.piece(),
            Some(Ok(failed("My Mac sent nothing for 5 minutes")))
        );
        assert!(s.work[0].pipe.cancelled());
        assert_eq!(s.broken.len(), 1);
        over(&mut s, 1);
        assert_eq!(s.log, [""; 0]);
        s.end(0, None);
        assert!(s.log[0].ends_with(" s, failed"), "{:?}", s.log);
        s.holds_nothing(&[1]);
    }

    /// Any piece is a sign of life, also one of which the loop was not told.
    #[test]
    fn each_piece_starts_the_silence_again() {
        let mut s = Service::with_turns(&[1]);
        s.ask(1, "");
        assert_eq!(s.next(1), None);
        let asked = s.now;
        // The pipe looks at the real clock, which has to go on first.
        while Instant::now() <= asked {
            std::thread::yield_now();
        }
        let _ = s.work[0].pipe.put(text(""));
        let put = s.work[0].pipe.last_put().unwrap();
        assert!(put > asked);
        assert_eq!(s.questions.next_wake(), Some(put + SILENCE));
        // When it would be over without that piece, it is not.
        assert!(s.questions.tick(asked + SILENCE).is_empty());
        s.put(0, text("a"));
        assert_eq!(s.piece(), Some(Ok(text("a"))));
    }

    #[test]
    fn an_answer_that_nobody_reads_is_ended() {
        let mut s = Service::with_turns(&[1]);
        s.ask(1, "");
        s.put(0, text("a"));
        s.wait(UNREAD / 2);
        assert!(!s.work[0].pipe.cancelled());
        // Reading starts the time again.
        assert_eq!(s.next(1), Some(Ok(text("a"))));
        s.put(0, text("b"));
        s.wait(UNREAD / 2);
        assert!(!s.work[0].pipe.cancelled());
        s.wait(UNREAD / 2);
        assert!(s.work[0].pipe.cancelled());
        assert_eq!(s.broken.len(), 1);
        assert_eq!(s.replies, []);
        s.end(0, Some(END));
        assert!(s.log[0].ends_with(" s, cancelled"), "{:?}", s.log);
        assert_eq!(s.questions.next_wake(), None);
        assert_eq!(
            s.next(1),
            Some(Ok(failed("the answer was not read for 5 minutes")))
        );
        over(&mut s, 1);
        s.holds_nothing(&[1]);
    }

    /// A whole answer that waits for its reader holds no slot, but not for ever its text.
    #[test]
    fn a_whole_answer_waits_as_long() {
        let mut s = Service::with_turns(&[1]);
        s.ask(1, "");
        s.put(0, text("a"));
        s.end(0, Some(END));
        assert!(s.log[0].ends_with("whole"));
        assert!(s.questions.running.is_empty());
        s.wait(UNREAD + Duration::from_secs(1));
        assert!(matches!(s.next(1), Some(Ok(Piece::Failed(_)))));
        assert_eq!(s.log.len(), 1);
        s.holds_nothing(&[1]);
    }

    #[test]
    fn a_question_that_is_not_asked_is_ended() {
        let mut s = Service::with_turns(&[1]);
        let sent = s.now;
        // The time that `sumi_proto::model` promises.
        let ends = sent + Duration::from_secs(60);
        assert_eq!(s.questions.next_wake(), Some(ends));
        // Neither a further turn nor a part of one starts the time again.
        s.wait(UNASKED / 4);
        for more in [true, false] {
            assert_eq!(s.turn(1, Role::User, more, "a"), Some(OK));
            assert_eq!(s.questions.next_wake(), Some(ends));
        }
        // Before the end it can still be asked.
        s.wait(UNASKED / 4);
        assert_eq!(s.ask(1, ""), Some(OK));
        s.end(0, Some(END));

        // After it cannot, finished or not, and asking for the models or sending more does not help.
        for (conn, more) in [(2, false), (3, true)] {
            s.questions.open(conn, conn as u32).unwrap();
            let full = "a".repeat(TURN_TEXT_MAX);
            assert_eq!(s.turn(conn, Role::User, more, &full), Some(OK));
            s.wait(UNASKED / 2);
            s.list(conn);
            assert_eq!(s.turn(conn, Role::User, more, ""), Some(OK));
            s.wait(UNASKED / 2);
            assert_eq!(s.replies, []);
            let uid = conn as u32;
            assert_eq!(s.questions.waiting.add(uid, WAITING_PER_USER), Ok(()));
            s.questions.waiting.remove(uid, WAITING_PER_USER);
            over(&mut s, conn);
        }
        assert_eq!(s.work.len(), 1);
        assert_eq!(s.log.len(), 1);
        assert!(s.broken.is_empty());
        s.holds_nothing(&[1, 2, 3]);
    }

    #[test]
    fn a_connection_without_a_question_is_left_alone() {
        let mut s = Service::new();
        s.questions.open(1, 1).unwrap();
        s.list(1);
        assert_eq!(s.questions.next_wake(), None);
        s.wait(UNASKED * 100);
        assert_eq!(s.turn(1, Role::User, false, "hi"), Some(OK));
        assert_eq!(s.ask(1, ""), Some(OK));
        s.end(0, Some(END));
        s.holds_nothing(&[1]);
    }

    #[test]
    fn a_stop_ends_every_answer() {
        let mut s = Service::with_turns(&[1, 2, 3]);
        s.ask(1, "");
        s.ask(2, "");
        s.put(0, text("abc"));
        s.close(2);
        s.now += Duration::from_secs(3);
        let acts = s.questions.stop(s.now);
        s.act(acts);
        assert!(s.work.iter().all(|work| work.pipe.cancelled()));
        s.log.sort();
        assert_eq!(
            s.log,
            [
                "modeld: mac: 2 bytes, 0 bytes, 3 s, cancelled",
                "modeld: mac: 2 bytes, 3 bytes, 3 s, cancelled"
            ]
        );
    }

    #[test]
    fn connections_have_limits() {
        let mut questions = Questions::default();
        let mut conn = 0;
        let mut open = |questions: &mut Questions, uid| {
            conn += 1;
            questions.open(conn, uid).map(|()| conn)
        };
        let first = open(&mut questions, 0).unwrap();
        for _ in 1..CONNECTIONS_PER_USER {
            open(&mut questions, 0).unwrap();
        }
        // The system's user has the same share as any other.
        assert_eq!(open(&mut questions, 0), Err(BUSY));
        for n in CONNECTIONS_PER_USER..CONNECTIONS_TOTAL {
            let uid = (n / CONNECTIONS_PER_USER) as u32;
            open(&mut questions, uid).unwrap();
        }
        assert_eq!(open(&mut questions, 1000), Err(BUSY));
        assert!(questions.closed(first).is_empty());
        assert!(open(&mut questions, 1000).is_ok());
    }

    /// Whatever a client sends, nothing panics, and nothing stays counted when it has gone.
    #[test]
    fn a_wild_client_loses_nothing() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut s = Service::new();
        let mut open = Vec::new();
        let mut ended = 0;
        for conn in 1..2000 {
            if s.questions.open(conn, random(6) as u32).is_ok() {
                open.push(conn);
            }
            for _ in 0..random(12) {
                let conn = open[random(open.len() as u64) as usize];
                let role = [Role::User, Role::System][random(8) as usize / 7];
                match random(12) {
                    0..4 => s.send_turn(conn, role, random(4) == 0, "abc"),
                    4..6 => s.send_ask(conn, ["", "bad", "none"][random(5) as usize / 2]),
                    6..9 => s.send_next(conn),
                    9 => {
                        let mut bytes = bare(LIST + random(5) as u32);
                        bytes.extend((0..random(6)).map(|_| random(256) as u8));
                        s.send(conn, bytes);
                    }
                    10 if ended < s.work.len() => {
                        s.end(ended, [Some(END), None][random(2) as usize].clone());
                        ended += 1;
                    }
                    _ if !s.work.is_empty() => {
                        let at = random(s.work.len() as u64) as usize;
                        if at >= ended {
                            s.put(at, text("é"));
                        }
                    }
                    _ => {}
                }
                s.replies.clear();
            }
            while open.len() > random(20) as usize + 1 {
                let conn = open.swap_remove(random(open.len() as u64) as usize);
                s.close(conn);
            }
        }
        for at in ended..s.work.len() {
            s.end(at, Some(END));
        }
        assert!(s.work.len() > 20, "{}", s.work.len());
        assert_eq!(s.work.len(), s.log.len());
        s.replies.clear();
        s.holds_nothing(&open);
    }

    /// All that is ever told fits its message.
    #[test]
    fn the_longest_messages_fit() {
        let long = "é".repeat(ANSWER_MAX);
        let mut s = Service::with_turns(&[1]);
        s.listed = Rc::new(Err(long));
        assert_eq!(s.ask(1, ""), Some(OK));
        let Some(Ok(Piece::Failed(why))) = s.next(1) else {
            panic!("a reason");
        };
        assert_eq!(why.len(), WHY_MAX);
        let mut listed = String::new();
        for n in 0..MODELS_MAX {
            let (name, place) = ("n".repeat(NAME_MAX - 2), "p".repeat(PLACE_MAX));
            listed += &format!(
                "[model.{name}{n:02}]\nkind = \"chat-completions\"\nmodel = \"m\"\n\
                 address = \"https://a.test\"\nplace = \"{place}\"\n"
            );
        }
        s.listed = Rc::new(List::parse(&listed));
        assert_eq!(s.list(1).len(), MODELS_MAX);
    }
}
