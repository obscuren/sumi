//! What each connection to `/svc/llm` may do next, and what is then to be done: the order, the
//! limits and the times of [`sumi_proto::llm`], without a system call. The program hands in what
//! arrives and carries out the [`Act`]s.
//!
//! # What ends an answer, and what frees what
//!
//! An answer has a client's connection, a [`Pipe`] and a worker, a thread that reads it from the
//! model's server. The connection and the worker can each go first.
//!
//! - The slot ([`Slots`]) is the worker's. It is free when the worker has ended
//!   ([`Questions::ended`]), however the answer ended, so there are never more answers and
//!   connections to servers than slots. A thread that has just told its end can still have its
//!   stack for a moment while the next one starts.
//! - The worker hands its last piece over with its end, not through the pipe. So a client that has
//!   seen an answer end can ask the next question at once.
//! - An answer that was cancelled, or is given up here for a silent server or because nobody read
//!   it, no longer counts among the answers its user may have. So the next question is taken at
//!   once if a slot is free. Its worker still has to end, and until then keeps its own. A user has
//!   a limit of workers too, below the total, so that nobody takes every slot by asking and
//!   stopping.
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

use sumi_abi::Error;
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::llm::{
    ASK, Announced, Ask, CALLED, CALLS_MAX, Call, CallResult, Called, DETAILS, LIST,
    List as ListModels, ListDetails, ModelDetails, Models, NEXT, Next, Piece, QUESTION_CALLS_MAX,
    QUESTION_MAX, REPLY_MAX, RESULT, Role, TOOL, TOOLS_MAX, TURN, TURNS_MAX, Tool, Turn,
};
use sumi_proto::{BUSY, CHANGED, NOT_FOUND, OK, Status, UNSUPPORTED, from_error};

use crate::chat::{self, Asked};
use crate::marks::Marks;
use crate::models::{Entry, Found, List};
use crate::pipe::{Pipe, Put};
use crate::slots::{SlotId, Slots, Waiting};
use crate::why;

/// How long a client waits for the next piece before the server is given up. Each piece starts it
/// again, and it holds for the first piece too, whatever the worker is doing: finding the server,
/// connecting, or reading headers that come one byte at a time.
pub const SILENCE: Duration = Duration::from_secs(300);
/// How long an answer waits for its client to ask for the next piece.
pub const UNREAD: Duration = Duration::from_secs(300);
/// How long after its first `Tool` or `Turn` a question must be asked. Its bytes count until then,
/// and enough such questions would keep every other user from asking. A later message does not start
/// the time again: a client could then hold them for as long as it likes.
pub const UNASKED: Duration = Duration::from_secs(60);
/// The most connections one user may have. More than one is for questions typed while an answer
/// comes, and for asking which models there are.
pub const CONNECTIONS_PER_USER: usize = 16;
/// The most connections in all.
pub const CONNECTIONS_TOTAL: usize = 64;

/// A request that the order does not allow, or past a limit that waiting does not clear.
const INVALID: Status = from_error(Error::Invalid);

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
    pub asked: Asked,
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
    asked: Asked,
    /// The last turn, or the last result, goes on in the next message.
    unfinished: bool,
    /// The bytes of its text, all of them counted in [`Waiting`].
    bytes: usize,
    /// When its first `Tool` or `Turn` came, if there was one.
    since: Option<Instant>,
}

impl Question {
    /// When to end it if it is not asked. Without a message it holds nothing, and may stay.
    fn deadline(&self) -> Option<Instant> {
        self.since.map(|since| since + UNASKED)
    }

    /// How many turns there are. A result is none.
    fn turns(&self) -> usize {
        let turn = |entry: &&chat::Entry| matches!(entry, chat::Entry::Said(..));
        self.asked.entries.iter().filter(turn).count()
    }

    fn calls(&self) -> impl Iterator<Item = &Call> {
        let calls = self.asked.entries.iter().map(|entry| match entry {
            chat::Entry::Calls(calls) => &calls[..],
            _ => &[],
        });
        calls.flatten()
    }

    /// Whether a result may come for the call `number`: it is one of the last answer's, no turn has
    /// come since, and it has none yet.
    fn waits_for(&self, number: u16) -> bool {
        for entry in self.asked.entries.iter().rev() {
            match entry {
                chat::Entry::Result(other, _) if *other != number => {}
                chat::Entry::Calls(calls) => return calls.iter().any(|call| call.number == number),
                _ => return false,
            }
        }
        false
    }

    /// Takes in what is `new`, if the order allows it.
    fn add(&mut self, new: New) -> Result<(), Status> {
        let turns = self.turns();
        let unfinished = self.unfinished;
        let last = self.asked.entries.last_mut();
        match (new, last) {
            (New::Turn(turn), Some(chat::Entry::Said(role, text))) if unfinished => {
                if *role != turn.role {
                    return Err(INVALID);
                }
                text.push_str(&turn.text);
                self.unfinished = turn.more;
            }
            (New::Result(result), Some(chat::Entry::Result(number, text))) if unfinished => {
                if *number != result.number {
                    return Err(INVALID);
                }
                text.push_str(&result.text);
                self.unfinished = result.more;
            }
            _ if unfinished => return Err(INVALID),
            (New::Tool(tool), None) => {
                let tools = &mut self.asked.tools;
                if tools.len() == TOOLS_MAX
                    || tools.iter().any(|other| other.name == tool.name)
                    || !chat::is_schema(&tool.schema)
                {
                    return Err(INVALID);
                }
                tools.push(tool);
            }
            (New::Tool(_), Some(_)) => return Err(INVALID),
            (New::Turn(turn), _) => {
                if turns == TURNS_MAX {
                    return Err(INVALID);
                }
                self.unfinished = turn.more;
                let said = chat::Entry::Said(turn.role, turn.text);
                self.asked.entries.push(said);
            }
            (New::Call(call), _) => {
                if self.calls().count() == QUESTION_CALLS_MAX
                    || self.calls().any(|other| other.number == call.number)
                {
                    return Err(INVALID);
                }
                match self.asked.entries.last_mut() {
                    Some(chat::Entry::Said(Role::Assistant, _)) => {
                        self.asked.entries.push(chat::Entry::Calls(vec![call]));
                    }
                    Some(chat::Entry::Calls(calls)) if calls.len() < CALLS_MAX => calls.push(call),
                    _ => return Err(INVALID),
                }
            }
            (New::Result(result), _) => {
                if !self.waits_for(result.number) {
                    return Err(INVALID);
                }
                self.unfinished = result.more;
                let result = chat::Entry::Result(result.number, result.text);
                self.asked.entries.push(result);
            }
        }
        Ok(())
    }
}

/// A message with a part of a question.
enum New {
    Tool(Tool),
    Turn(Turn),
    Call(Call),
    Result(CallResult),
}

impl New {
    fn decode(ordinal: u32, msg: &[u8]) -> Result<New, Status> {
        match ordinal {
            TOOL => Tool::decode(msg).map(New::Tool),
            TURN => Turn::decode(msg).map(New::Turn),
            CALLED => Called::decode(msg).map(|Called(call)| New::Call(call)),
            RESULT => CallResult::decode(msg).map(New::Result),
            _ => Err(UNSUPPORTED),
        }
    }

    /// The bytes of text that count.
    fn bytes(&self) -> usize {
        match self {
            New::Tool(tool) => tool.name.len() + tool.text.len() + tool.schema.len(),
            New::Turn(turn) => turn.text.len(),
            New::Call(call) => call.name.len() + call.arguments.len(),
            New::Result(result) => result.text.len(),
        }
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
            "llmd: {}: {} bytes, {told} bytes, {seconds} s, {result}",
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
    marks: Marks,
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
                let reply = ListModels::decode(msg).map(|_| models(&listed(), &self.marks));
                acts.push(match reply {
                    Ok(models) => reply_with(conn, header.txid, |buf| models.encode(buf)),
                    Err(status) => bare(conn, &header, status),
                });
                return acts;
            }
            DETAILS => {
                let reply = ListDetails::decode(msg).map(|_| details(&listed()));
                acts.push(match reply {
                    Ok(details) => reply_with(conn, header.txid, |buf| details.encode(buf)),
                    Err(status) => bare(conn, &header, status),
                });
                return acts;
            }
            TOOL | TURN | CALLED | RESULT => self.add(conn, header.ordinal, msg, now),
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

    /// The part `msg` of a question. If it is refused, the caller drops the question.
    fn add(&mut self, conn: u64, ordinal: u32, msg: &[u8], now: Instant) -> Result<(), Status> {
        let Some(Connection {
            uid,
            state: State::Asking(question),
        }) = self.connections.get_mut(&conn)
        else {
            return Err(INVALID);
        };
        let new = New::decode(ordinal, msg)?;
        let bytes = new.bytes();
        if bytes > QUESTION_MAX - question.bytes {
            return Err(INVALID);
        }
        question.add(new)?;
        self.waiting.add(*uid, bytes)?;
        question.bytes += bytes;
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
        if question.asked.entries.is_empty() || question.unfinished {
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
            // Somebody read of another place, or of another server, than the one that the question
            // would go to now.
            Found::Good(entry)
                if ask
                    .place
                    .is_some_and(|told| !is_at(entry, self.marks.of(entry), &told)) =>
            {
                return Err(CHANGED);
            }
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
                        asked: bytes,
                        told: told.clone(),
                        began: now,
                        silent: false,
                    },
                );
                acts.push(Act::Start(Work {
                    conn,
                    entry: entry.clone(),
                    asked: std::mem::take(&mut question.asked),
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

    /// The worker of `conn` has ended, or could not start. `last` is the answer's last piece. After
    /// a cancel there may be none, and one that there is is told to nobody.
    pub fn ended(&mut self, conn: u64, last: Option<Piece>, now: Instant) -> Vec<Act> {
        let Some(running) = self.running.remove(&conn) else {
            return Vec::new();
        };
        self.slots.end(running.slot);
        let result = match last {
            _ if running.silent => "failed",
            None => "cancelled",
            Some(last) => {
                let result = match last {
                    Piece::End { cut_short: false } => "whole",
                    Piece::End { cut_short: true } => "cut short",
                    _ => "failed",
                };
                // The pipe takes a last piece at once, and refuses it after a cancel.
                match running.pipe.put(last) {
                    Put::Refused => "cancelled",
                    _ => result,
                }
            }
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
            if let Some(running) = self.running.get_mut(&conn) {
                self.slots.cancel(running.slot);
                running.silent = answer.next.is_some();
            }
            connection.state = if let Some(txid) = answer.next {
                let why = format!("{} sent nothing for {}", answer.place, minutes(SILENCE));
                acts.push(piece(conn, txid, &failed(&why)));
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
                if let Some(running) = self.running.get(&conn) {
                    self.slots.cancel(running.slot);
                }
                answer.next
            }
            State::Failed(_) | State::Over => None,
        }
    }
}

/// What a client is told of the administrator's list. The reasons pass through [`why`], which cuts
/// them to what a message takes.
fn models(listed: &Result<List, String>, marks: &Marks) -> Models {
    let (models, mut unusable, trouble) = match listed {
        Ok(list) => (list.models(marks), list.unusable(), list.trouble()),
        // A file that cannot be read lists none.
        Err(why) => (Vec::new(), Vec::new(), Some(why.clone())),
    };
    for bad in &mut unusable {
        bad.why = why(&bad.why);
    }
    Models {
        models,
        unusable,
        trouble: trouble.map(|trouble| why(&trouble)),
    }
}

/// What else a client is told of the models that can be asked.
fn details(listed: &Result<List, String>) -> ModelDetails {
    ModelDetails(listed.as_ref().map(List::details).unwrap_or_default())
}

/// Whether `entry`, whose mark is `mark`, is the model that a person was `told` of: at the same
/// place, by its words, and with the same server behind it.
fn is_at(entry: &Entry, mark: u64, told: &Announced) -> bool {
    (&told.place, told.here, told.mark) == (&entry.place, entry.here, mark)
}

/// `text`, in which a server's words may be, as a last piece ([`why`]).
pub fn failed(text: &str) -> Piece {
    Piece::Failed(why(text))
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
    use sumi_proto::BAD_MESSAGE;
    use sumi_proto::llm::{
        ANSWER_MAX, CALLS_MAX, Details, MODELS_MAX, Model, NAME_MAX, PLACE_MAX, SCHEMA_MAX,
        TOOL_TEXT_MAX, TOOLS_MAX, TURN_TEXT_MAX, Unusable, WHY_MAX,
    };

    use super::*;
    use crate::slots::{ANSWERS_PER_USER, ANSWERS_TOTAL, WAITING_PER_USER, WORKERS_PER_USER};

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
            self.send(conn, asking(model, None));
        }

        /// Sends what `encode` writes. The status of the reply.
        fn sent(
            &mut self,
            conn: u64,
            encode: impl Fn(&mut [u8]) -> Result<usize, Status>,
        ) -> Option<Status> {
            let mut bytes = vec![0; HEADER_LEN + TURN_TEXT_MAX + 8];
            let n = encode(&mut bytes).unwrap();
            self.send(conn, bytes[..n].to_vec());
            self.status()
        }

        fn tool(&mut self, conn: u64, name: &str) -> Option<Status> {
            let tool = tool(name, "t", "{}");
            self.sent(conn, |buf| tool.encode(buf))
        }

        fn called(&mut self, conn: u64, number: u16) -> Option<Status> {
            let called = Called(call(number));
            self.sent(conn, |buf| called.encode(buf))
        }

        fn result(&mut self, conn: u64, number: u16, more: bool, text: &str) -> Option<Status> {
            let text = text.into();
            let result = CallResult { number, more, text };
            self.sent(conn, |buf| result.encode(buf))
        }

        fn details(&mut self, conn: u64) -> Vec<Details> {
            self.send(conn, bare(DETAILS));
            ModelDetails::decode(&self.reply().unwrap()).unwrap().0
        }

        /// An `Ask` of somebody who was told that the model runs at `place`. The mark is the one that
        /// the model has now.
        fn ask_at(&mut self, conn: u64, model: &str, place: &str, here: bool) -> Option<Status> {
            let mark = match self.listed.as_ref().as_ref().unwrap().find(model) {
                Found::Good(entry) => self.questions.marks.of(entry),
                _ => 1,
            };
            let place = place.into();
            self.send(conn, asking(model, Some(Announced { place, here, mark })));
            self.status()
        }

        /// An `Ask` of somebody who saw `model` in a list.
        fn ask_as_told(&mut self, conn: u64, model: &Model) -> Option<Status> {
            let told = Announced {
                place: model.place.clone(),
                here: model.here,
                mark: model.mark,
            };
            self.send(conn, asking(&model.name, Some(told)));
            self.status()
        }

        /// User `uid` asks the default model on the new connection `conn`.
        fn asks(&mut self, conn: u64, uid: u32) -> Option<Status> {
            self.questions.open(conn, uid).unwrap();
            assert_eq!(self.turn(conn, Role::User, false, "a"), Some(OK));
            self.ask(conn, "")
        }

        fn list(&mut self, conn: u64) -> Vec<Model> {
            self.whole_list(conn).models
        }

        fn whole_list(&mut self, conn: u64) -> Models {
            self.send(conn, bare(LIST));
            Models::decode(&self.reply().unwrap()).unwrap()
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

    fn asking(model: &str, place: Option<Announced>) -> Vec<u8> {
        let mut bytes = vec![0; HEADER_LEN + 128];
        let model = model.into();
        let n = Ask { model, place }.encode(&mut bytes).unwrap();
        bytes.truncate(n);
        bytes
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

    fn said(role: Role, text: &str) -> chat::Entry {
        chat::Entry::Said(role, text.into())
    }

    fn tool(name: &str, text: &str, schema: &str) -> Tool {
        Tool {
            name: name.into(),
            text: text.into(),
            schema: schema.into(),
        }
    }

    /// A call of 4 bytes.
    fn call(number: u16) -> Call {
        Call {
            number,
            name: "ab".into(),
            arguments: "{}".into(),
        }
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
            s.work[0].asked.entries,
            [
                said(Role::System, "short"),
                said(Role::User, ""),
                said(Role::User, "one")
            ]
        );
        assert_eq!(s.work[0].asked.tools, []);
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
        assert_eq!(s.log, ["llmd: mac: 8 bytes, 2 bytes, 12 s, whole"]);
        assert!(s.broken.is_empty());
        s.holds_nothing(&[1]);
    }

    #[test]
    fn the_models_are_told_at_any_time() {
        let mut s = Service::new();
        s.questions.open(1, 1).unwrap();
        let mark = s.list(1)[0].mark;
        assert_ne!(mark, 0);
        let mac = [Model {
            name: "mac".into(),
            place: "My Mac".into(),
            here: false,
            default: true,
            mark,
        }];
        assert_eq!(s.list(1), mac);
        // Between a turn's parts, while an answer comes, while a `Next` waits, and at the end.
        s.turn(1, Role::User, true, "a");
        assert_eq!(s.list(1), mac);
        assert_eq!(s.turn(1, Role::User, false, "b"), Some(OK));
        assert_eq!(s.ask(1, "mac"), Some(OK));
        assert_eq!(s.work[0].asked.entries, [said(Role::User, "ab")]);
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

    /// The service with this file, and one connection.
    fn with_file(text: &str) -> Service {
        let mut s = Service::with_turns(&[1]);
        s.listed = Rc::new(List::parse(text));
        s
    }

    /// The names of the entries that cannot be used, and what else is wrong.
    fn told(s: &mut Service) -> (Vec<String>, Option<String>) {
        let list = s.whole_list(1);
        let names = list.unusable.into_iter().map(|bad| bad.name);
        (names.collect(), list.trouble)
    }

    #[test]
    fn the_list_tells_why_an_entry_is_unusable() {
        let mut s = with_file(LISTED);
        let list = s.whole_list(1);
        assert_eq!(list.models.len(), 1);
        let [bad] = &list.unusable[..] else {
            panic!("{list:?}");
        };
        assert_eq!(bad.name, "bad");
        assert_eq!(bad.why, "bad: plain http is not allowed for this address");
        assert_eq!(list.trouble, None);
        // It is what an `Ask` is told.
        let why = bad.why.clone();
        assert_eq!(s.ask(1, "bad"), Some(OK));
        assert_eq!(s.next(1), Some(Ok(Piece::Failed(why))));
        // Without a file nothing is wrong.
        s.listed = Rc::new(Ok(List::default()));
        assert_eq!(told(&mut s), (vec![], None));
    }

    #[test]
    fn an_unreadable_file_is_told_in_the_list() {
        let mut s = with_file("[model\n");
        let list = s.whole_list(1);
        assert_eq!((list.models, list.unusable), (vec![], vec![]));
        let why = "the list of models cannot be read at line 1";
        assert_eq!(list.trouble.as_deref(), Some(why));
    }

    #[test]
    fn a_default_that_does_not_exist_is_told() {
        let mut s = with_file(&LISTED.replace("default = \"mac\"", "default = \"pc\""));
        let list = s.whole_list(1);
        assert!(list.models.len() == 1 && !list.models[0].default);
        let why = "the default model, pc, is not in the list";
        assert_eq!(list.trouble.as_deref(), Some(why));
        // One that is there and cannot be used has its reason with its name, and whoever asks for
        // the default is told that.
        let mut s = with_file(&LISTED.replace("default = \"mac\"", "default = \"bad\""));
        let why = "the default model, bad, cannot be used";
        assert_eq!(told(&mut s), (vec!["bad".into()], Some(why.into())));
        let list = s.whole_list(1);
        let reason = "bad: plain http is not allowed for this address";
        assert_eq!(list.unusable[0].why, reason);
        assert_eq!(s.ask(1, ""), Some(OK));
        assert_eq!(s.next(1), Some(Ok(failed(reason))));
        // And one that is nothing a model could be called.
        let mut s = with_file("default = 5");
        let why = "the list of models: default is not a text";
        assert_eq!(told(&mut s), (vec![], Some(why.into())));
    }

    /// `n` entries, `m0` and so on, that cannot be used.
    fn broken(n: usize) -> String {
        (0..n).map(|i| format!("[model.m{i}]\n")).collect()
    }

    /// One reason at a time, and the weightiest: the file, its default, a name that is none, and too
    /// many entries. Each step takes away what the one before told of.
    #[test]
    fn the_weightiest_trouble_is_told() {
        let entries = format!(
            "[model.\"Mac\"]\n[model.\"my pc\"]\n{}",
            broken(MODELS_MAX + 1)
        );
        let no_name = "a model's name is 1 to 32 small letters, digits and hyphens";
        let trouble = |text: &str| told(&mut with_file(text)).1.unwrap_or_default();
        assert_eq!(
            trouble(&format!("default = \"pc\"\n{entries}[")),
            "the list of models cannot be read at line 37"
        );
        assert_eq!(
            trouble(&format!("default = \"pc\"\n{entries}")),
            "the default model, pc, is not in the list"
        );
        // Of two such names the default's, or else the first one's.
        assert_eq!(
            trouble(&format!("default = \"my pc\"\n{entries}")),
            format!("the list of models, line 3: {no_name}")
        );
        assert_eq!(
            trouble(&entries),
            format!("the list of models, line 1: {no_name}")
        );
        assert_eq!(
            trouble(&broken(MODELS_MAX + 1)),
            "the list of models has more entries than can be shown"
        );
        assert_eq!(trouble(&broken(MODELS_MAX)), "");
    }

    #[test]
    fn models_come_first_where_there_is_no_room_for_all() {
        let good = |i| {
            format!(
                "[model.g{i}]\nkind = \"chat-completions\"\naddress = \"https://a.test\"\n\
                 place = \"p\"\n"
            )
        };
        let goods: String = (0..MODELS_MAX - 2).map(good).collect();
        let mut s = with_file(&format!("{}{goods}", broken(4)));
        assert_eq!(s.list(1).len(), MODELS_MAX - 2);
        let more = "the list of models has more entries than can be shown";
        let first = vec!["m0".to_owned(), "m1".to_owned()];
        assert_eq!(told(&mut s), (first, Some(more.into())));
        // A model past the limit is one that cannot be used, and has no room.
        let goods: String = (0..=MODELS_MAX).map(good).collect();
        let mut s = with_file(&goods);
        assert_eq!(s.list(1).len(), MODELS_MAX);
        assert_eq!(told(&mut s), (vec![], Some(more.into())));
        // If that one is the default, its reason stands with no entry, so it is told here.
        let mut s = with_file(&format!("default = \"g{MODELS_MAX}\"\n{goods}"));
        let why = "g32: only 32 models can be listed";
        assert_eq!(told(&mut s), (vec![], Some(why.into())));
    }

    /// Whatever stands there as a name, a client does not get it.
    #[test]
    fn a_name_that_is_none_is_not_repeated() {
        for name in ["SECRET", "SECRET key", "SECRET\\u001b[31m", ""] {
            for default in ["", &format!("default = \"{name}\"\n")] {
                let text = format!("{default}[model.\"{name}\"]\n[model.\"{name}SECRET\"]\n");
                let mut s = with_file(&text);
                s.send(1, bare(LIST));
                let reply = s.reply().unwrap();
                assert!(!reply.windows(6).any(|part| part == b"SECRET"), "{text}");
                let (unusable, trouble) = told(&mut s);
                assert_eq!(unusable, [""; 0]);
                let where_it_is = "the list of models, line ";
                assert!(trouble.unwrap().starts_with(where_it_is), "{text}");
            }
        }
    }

    #[test]
    fn the_longest_reasons_reach_the_client() {
        let long = "é".repeat(WHY_MAX / 2);
        let name = |i: usize| format!("{i:a>NAME_MAX$}");
        let unusable = |name: String, why: String| Unusable { name, why };
        let bad = (0..MODELS_MAX).map(|i| unusable(name(i), long.clone()));
        let mut s = Service::with_turns(&[1]);
        s.listed = Rc::new(Ok(List::of_bad(bad.collect())));
        let list = s.whole_list(1);
        assert_eq!(list.unusable.len(), MODELS_MAX);
        for (i, bad) in list.unusable.iter().enumerate() {
            assert_eq!((&bad.name, &bad.why), (&name(i), &long));
        }
        // One that is longer is cut, as the reason of a `Failed` is.
        let bad = vec![unusable("m".into(), "x".repeat(WHY_MAX + 1))];
        s.listed = Rc::new(Ok(List::of_bad(bad)));
        assert_eq!(s.whole_list(1).unusable[0].why.len(), WHY_MAX);
        s.listed = Rc::new(Err("x".repeat(WHY_MAX + 1)));
        assert_eq!(s.whole_list(1).trouble.unwrap().len(), WHY_MAX);
    }

    #[test]
    fn a_changed_place_is_refused_before_anything_is_sent() {
        for (place, here) in [("Office", false), ("My Mac", true), ("my mac", false)] {
            for model in ["mac", ""] {
                let mut s = Service::with_turns(&[1]);
                assert_eq!(s.ask_at(1, model, place, here), Some(CHANGED));
                assert!(s.work.is_empty() && s.log.is_empty());
                over(&mut s, 1);
                s.holds_nothing(&[1]);
            }
        }
        // Read as it is at the `Ask`, and not as it was when the models were listed.
        let mut s = Service::with_turns(&[1, 2]);
        assert_eq!(s.list(1)[0].place, "My Mac");
        s.listed = Rc::new(List::parse(&LISTED.replace("My Mac", "Office")));
        assert_eq!(s.ask_at(1, "mac", "My Mac", false), Some(CHANGED));
        assert_eq!(s.ask_at(2, "mac", "Office", false), Some(OK));
        assert_eq!(s.work.len(), 1);
    }

    #[test]
    fn a_model_on_this_computer_is_announced_by_its_name() {
        let listed = LISTED
            .replace("10.0.2.2", "127.0.0.1")
            .replace("My Mac", "The test server");
        let mut s = Service::with_turns(&[1, 2, 3]);
        s.listed = Rc::new(List::parse(&listed));
        assert_eq!(s.ask_at(1, "", "The test server", true), Some(OK));
        assert!(s.work[0].entry.here);
        assert_eq!(s.ask_at(2, "", "Another server", true), Some(CHANGED));
        assert_eq!(s.ask_at(3, "", "The test server", false), Some(CHANGED));
        assert_eq!(s.work.len(), 1);
    }

    /// A list with one model, `m`, whose place never changes.
    fn one(address: &str, more: &str) -> Listed {
        Rc::new(List::parse(&format!(
            "[model.m]\nkind = \"chat-completions\"\naddress = \"{address}\"\nplace = \"Office\"\n{more}"
        )))
    }

    /// Asks as somebody who saw the list `before`, when the list is `after`.
    fn told_before(before: &Listed, after: &Listed) -> (Service, Option<Status>) {
        let mut s = Service::with_turns(&[1]);
        s.listed = before.clone();
        let told = s.list(1).remove(0);
        s.listed = after.clone();
        let now = &s.list(1)[0];
        assert_eq!((&now.place, now.here), (&told.place, told.here));
        let status = s.ask_as_told(1, &told);
        (s, status)
    }

    /// The words that the person read are the same. Only what is behind them is not.
    #[test]
    fn another_server_behind_the_same_words_is_refused() {
        const M: &str = "model = \"m\"";
        const PLAIN: &str = "model = \"m\"\nplain_http = true";
        for [before, after] in [
            // Another host, one more letter in it, another port, another path.
            [("https://a.test/v1", M), ("https://b.test/v1", M)],
            [("https://a.test/v1", M), ("https://aa.test/v1", M)],
            [("https://a.test/v1", M), ("https://a.test:8443/v1", M)],
            [("https://a.test/v1", M), ("https://a.test/v2", M)],
            [("https://a.test/v1", M), ("https://a.test", M)],
            // What is before the border of two parts goes behind it.
            [("https://a.test:80/v1", M), ("https://a.test:8/0/v1", M)],
            // The same server without encryption, and another port of this computer.
            [("https://127.0.0.1:80", M), ("http://127.0.0.1:80", PLAIN)],
            [
                ("http://localhost:80", PLAIN),
                ("http://localhost:81", PLAIN),
            ],
            [
                ("http://localhost:80", PLAIN),
                ("http://127.0.0.1:80", PLAIN),
            ],
            // Another model of the same server, and whichever it has.
            [
                ("https://a.test/v1", M),
                ("https://a.test/v1", "model = \"n\""),
            ],
            [("https://a.test/v1", M), ("https://a.test/v1", "")],
        ] {
            for [before, after] in [[before, after], [after, before]] {
                let what = format!("{before:?}, then {after:?}");
                let [before, after] = [before, after].map(|(address, more)| one(address, more));
                let (mut s, status) = told_before(&before, &after);
                assert_eq!(status, Some(CHANGED), "{what}");
                assert!(s.work.is_empty() && s.log.is_empty(), "{what}");
                over(&mut s, 1);
                s.close(1);
                // Whoever looks again can ask.
                s.questions.open(1, 1).unwrap();
                let told = s.list(1).remove(0);
                assert_eq!(s.turn(1, Role::User, false, "hi"), Some(OK));
                assert_eq!(s.ask_as_told(1, &told), Some(OK), "{what}");
                assert_eq!(s.work.len(), 1);
            }
        }
    }

    /// A question to the default has no name, but the person was told of one model, and where it is.
    #[test]
    fn the_default_is_the_one_that_was_told() {
        let listed = |default: &str, address: &str| -> Listed {
            let entry = |name: &str, address: &str| {
                format!(
                    "[model.{name}]\nkind = \"chat-completions\"\naddress = \"{address}\"\n\
                     place = \"Office\"\nmodel = \"m\"\n"
                )
            };
            let (m, n) = (entry("m", address), entry("n", "https://n.test/v1"));
            Rc::new(List::parse(&format!("default = \"{default}\"\n{m}{n}")))
        };
        for (default, address, status) in [
            ("m", "https://a.test/v1", OK),
            // Its address is another one, and then another entry is the default, at the same place.
            ("m", "https://b.test/v1", CHANGED),
            ("n", "https://a.test/v1", CHANGED),
        ] {
            let mut s = Service::with_turns(&[1]);
            s.listed = listed("m", "https://a.test/v1");
            let mut told = s.list(1).remove(0);
            assert!(told.default);
            told.name.clear();
            s.listed = listed(default, address);
            assert_eq!(s.ask_as_told(1, &told), Some(status), "{default} {address}");
            assert_eq!(s.work.len(), usize::from(status == OK));
        }
    }

    #[test]
    fn an_entry_that_is_written_anew_is_the_same() {
        let before = one("https://a.test/v1", "model = \"m\"");
        let entry = "[model.m]\nplace = \"Office\"\n  model = 'm' # as before\n\
                     address = \"HTTPS://a.test:443/v1/\"\nkind = \"chat-completions\"\n";
        let other = "[model.a]\nkind = \"chat-completions\"\naddress = \"https://b.test/v1\"\n\
                     place = \"Afar\"\n";
        for after in [
            entry.to_owned(),
            format!("default = \"m\"\n{entry}{other}"),
            // It has no meaning for `https`.
            format!("{entry}plain_http = true\n"),
            // What it can do, and not where it is.
            format!("{entry}tools = true\ncalled = \"Q\"\n"),
        ] {
            let after = Rc::new(List::parse(&after));
            let (s, status) = told_before(&before, &after);
            assert_eq!(status, Some(OK), "{after:?}");
            assert_eq!(s.work.len(), 1);
        }

        // Also if there was no list for a while.
        let mut s = Service::with_turns(&[1]);
        let told = s.list(1).remove(0);
        for gone in [Ok(List::default()), Err("it cannot be read".into())] {
            s.listed = Rc::new(gone);
            assert_eq!(s.list(1), []);
        }
        s.listed = Rc::new(List::parse(LISTED));
        assert_eq!(s.ask_as_told(1, &told), Some(OK));
    }

    /// Another setting is no other server, so whoever was told of the model may ask it. The question
    /// has what the file says when it is asked, and keeps that.
    #[test]
    fn a_question_has_the_settings_of_its_time() {
        let effort = |effort: &str| {
            let more = format!("model = \"m\"\neffort = \"{effort}\"");
            one("https://a.test/v1", &more)
        };
        let (mut s, status) =
            told_before(&one("https://a.test/v1", "model = \"m\""), &effort("low"));
        assert_eq!(status, Some(OK));
        s.listed = effort("medium");
        s.questions.open(2, 2).unwrap();
        assert_eq!(s.turn(2, Role::User, false, "hi"), Some(OK));
        assert_eq!(s.ask(2, "m"), Some(OK));
        let sent = s.work.iter().map(|work| work.entry.settings.effort);
        assert_eq!(sent.collect::<Vec<_>>(), [Some("low"), Some("medium")]);
    }

    #[test]
    fn a_mark_from_before_a_restart_is_refused() {
        let told = Service::with_turns(&[1]).list(1).remove(0);
        let mut s = Service::with_turns(&[1]);
        assert_eq!(s.ask_as_told(1, &told), Some(CHANGED));
        assert!(s.work.is_empty() && s.log.is_empty());
        over(&mut s, 1);
    }

    #[test]
    fn a_mark_that_the_model_does_not_have_is_refused() {
        let both = format!(
            "{LISTED}[model.other]\nkind = \"chat-completions\"\n\
             address = \"http://10.0.2.2:8081/v1\"\nmodel = \"m\"\n\
             place = \"My Mac\"\nplain_http = true\n"
        );
        let mut s = with_file(&both);
        let listed = s.list(1);
        let (mac, other) = (&listed[0], &listed[1]);
        // One bit after the other is wrong, then what somebody may try, then a mark that is good for
        // another model.
        let mut wrong: Vec<u64> = (0..u64::BITS).map(|bit| mac.mark ^ 1 << bit).collect();
        wrong.extend([0, 1, u64::MAX, !mac.mark, mac.mark.swap_bytes(), other.mark]);
        for (conn, mark) in (2..).zip(wrong) {
            assert_ne!(mark, mac.mark);
            s.questions.open(conn, 1).unwrap();
            assert_eq!(s.turn(conn, Role::User, false, "hi"), Some(OK));
            let told = Model {
                mark,
                ..mac.clone()
            };
            assert_eq!(s.ask_as_told(conn, &told), Some(CHANGED), "{mark:x}");
            s.close(conn);
        }
        assert!(s.work.is_empty() && s.log.is_empty());
        assert_eq!(s.ask_as_told(1, mac), Some(OK));
    }

    /// Whoever announced a place still learns that the model is gone, or why it cannot be asked.
    #[test]
    fn a_place_does_not_hide_a_reason() {
        let mut s = Service::with_turns(&[1, 2]);
        assert_eq!(s.ask_at(1, "none", "My Mac", false), Some(NOT_FOUND));
        assert_eq!(s.ask_at(2, "bad", "Before", false), Some(OK));
        assert!(matches!(s.next(2), Some(Ok(Piece::Failed(_)))));
        assert!(s.work.is_empty());
    }

    #[test]
    fn without_a_place_a_question_goes_as_before() {
        for listed in [
            LISTED.into(),
            LISTED.replace("My Mac", "Office"),
            LISTED.replace("8081", "8082"),
        ] {
            let mut s = with_file(&listed);
            assert_eq!(s.ask(1, "mac"), Some(OK));
            assert_eq!(s.work.len(), 1);
        }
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
        for (ordinal, bytes) in [(ASK, asking("", None)), (NEXT, bare(NEXT))] {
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
        // What the worker still brings goes nowhere.
        s.put(0, text("a"));
        s.end(0, Some(END));
        assert_eq!(s.replies, []);
        assert_eq!(s.log, ["llmd: mac: 2 bytes, 1 bytes, 0 s, cancelled"]);
        over(&mut s, 1);
        s.holds_nothing(&[1]);
    }

    /// However an answer was given up, its user may have as many as before while its worker still runs.
    #[test]
    fn after_a_stop_the_next_question_is_taken() {
        let stops: [fn(&mut Service); 4] = [
            |s| s.close(1),
            |s| assert_eq!(s.turn(1, Role::User, false, "a"), Some(INVALID)),
            |s| {
                assert_eq!(s.next(1), None);
                s.wait(SILENCE);
                assert!(matches!(s.piece(), Some(Ok(Piece::Failed(_)))));
            },
            |s| s.wait(UNREAD),
        ];
        for (at, stop) in stops.into_iter().enumerate() {
            let mut s = Service::with_turns(&[1]);
            assert_eq!(s.ask(1, ""), Some(OK));
            stop(&mut s);
            assert!(s.work[0].pipe.cancelled(), "{at}");
            for conn in 2..2 + ANSWERS_PER_USER as u64 {
                assert_eq!(s.asks(conn, 1), Some(OK), "{at}");
            }
            assert_eq!(s.asks(9, 1), Some(BUSY), "{at}");
        }
    }

    /// Whoever asks and stops in a loop while no worker ends is stopped at the fourth, and has not
    /// taken the last place from the others.
    #[test]
    fn stopping_again_and_again_leaves_a_place_for_others() {
        let mut s = Service::new();
        for conn in 1..=3 {
            assert_eq!(s.asks(conn, 1), Some(OK), "{conn}");
            s.close(conn);
            assert!(s.work[conn as usize - 1].pipe.cancelled());
        }
        assert_eq!(s.asks(4, 1), Some(BUSY));
        assert_eq!(s.asks(5, 2), Some(OK));
        // All four are taken now. The first worker that ends makes room for the first user again.
        assert_eq!(s.asks(6, 1), Some(BUSY));
        s.end(0, None);
        assert_eq!(s.asks(7, 1), Some(OK));
        assert_eq!(s.asks(8, 1), Some(BUSY));
        for at in 1..5 {
            s.end(at, None);
        }
        s.holds_nothing(&[4, 5, 6, 7, 8]);
    }

    /// There are never more workers than the memory is for, whoever stops how often.
    #[test]
    fn asking_and_stopping_in_a_loop_has_a_limit() {
        for (users, most) in [(1, WORKERS_PER_USER), (3, ANSWERS_TOTAL)] {
            let mut s = Service::new();
            let (mut ended, mut seen) = (0, 0);
            for conn in 1..100 {
                let _ = s.asks(conn, conn as u32 % users);
                s.close(conn);
                seen = seen.max(s.work.len() - ended);
                // Now and then a worker comes to its end.
                if conn % 3 == 0 {
                    s.end(ended, None);
                    ended += 1;
                }
            }
            assert_eq!(seen, most, "{users}");
            for at in ended..s.work.len() {
                s.end(at, None);
            }
            s.holds_nothing(&[]);
        }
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
        assert_eq!(s.ask(8, ""), Some(OK));
        fill(&mut s, 9, 1, whole);
        assert_eq!(s.ask(9, ""), Some(BUSY));
        fill(&mut s, 10, 1, whole);
        s.end(0, Some(END));
        s.end(1, Some(END));
        s.holds_nothing(&[1, 3, 4, 5, 6, 7, 8, 9, 10]);
    }

    #[test]
    fn answers_have_slots() {
        let mut s = Service::new();
        assert_eq!(s.asks(1, 1), Some(OK));
        assert_eq!(s.asks(2, 1), Some(OK));
        assert_eq!(s.asks(3, 1), Some(BUSY));
        over(&mut s, 3);
        assert_eq!(s.asks(4, 2), Some(OK));
        assert_eq!(s.asks(5, 3), Some(OK));
        assert_eq!(s.asks(6, 4), Some(BUSY));
        // A client that left does not free the slot for others. The end of its worker does, and
        // before a client can know of the end: it may ask again at once.
        s.close(1);
        assert_eq!(s.asks(7, 4), Some(BUSY));
        s.end(0, None);
        assert_eq!(s.asks(8, 4), Some(OK));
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
        for ordinal in [LIST, DETAILS] {
            s.send(1, short(ordinal));
            assert_eq!(s.status(), Some(BAD_MESSAGE));
        }
        s.send(1, short(LIST + 0x100));
        assert_eq!(s.status(), Some(UNSUPPORTED));
        assert_eq!(s.ask(1, ""), Some(OK));
        s.send(1, short(NEXT));
        assert_eq!(s.status(), Some(BAD_MESSAGE));
        assert!(s.work[0].pipe.cancelled());
        over(&mut s, 1);
        for ordinal in [TURN, ASK, TOOL, CALLED, RESULT] {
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
            assert_eq!(s.log, ["llmd: mac: 2 bytes, 3 bytes, 0 s, cancelled"]);
            // An end comes once.
            s.end(0, Some(END));
            assert_eq!(s.log.len(), 1);
            s.holds_nothing(&[]);
        }
    }

    #[test]
    fn the_log_tells_how_an_answer_ended() {
        for (last, result) in [
            (END, "whole"),
            (Piece::End { cut_short: true }, "cut short"),
            (failed("SECRET"), "failed"),
        ] {
            let mut s = Service::with_turns(&[1]);
            s.ask(1, "");
            s.end(0, Some(last.clone()));
            assert_eq!(
                s.log,
                [format!("llmd: mac: 2 bytes, 0 bytes, 0 s, {result}")]
            );
            assert_eq!(s.next(1), Some(Ok(last)));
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
        // The time that `sumi_proto::llm` promises.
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
                "llmd: mac: 2 bytes, 0 bytes, 3 s, cancelled",
                "llmd: mac: 2 bytes, 3 bytes, 3 s, cancelled"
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
                let role = [Role::User, Role::Assistant, Role::System][random(8) as usize / 3];
                match random(16) {
                    12 => drop(s.tool(conn, ["a", "b"][random(2) as usize])),
                    13 | 14 => drop(s.called(conn, random(4) as u16)),
                    15 => drop(s.result(conn, random(4) as u16, random(4) == 0, "abc")),
                    0..4 => s.send_turn(conn, role, random(4) == 0, "abc"),
                    4..6 => s.send_ask(conn, ["", "bad", "none"][random(5) as usize / 2]),
                    6..9 => s.send_next(conn),
                    9 => {
                        let mut bytes = bare(LIST + random(9) as u32);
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

    #[test]
    fn a_question_with_calls_and_results() {
        let mut s = Service::new();
        s.questions.open(1, 1).unwrap();
        assert_eq!(s.tool(1, "windows"), Some(OK));
        assert_eq!(s.tool(1, "look"), Some(OK));
        assert_eq!(s.turn(1, Role::User, false, "hi"), Some(OK));
        // Two calls of one answer, whose results come in another order, one of them in parts.
        assert_eq!(s.turn(1, Role::Assistant, false, ""), Some(OK));
        assert_eq!(s.called(1, 7), Some(OK));
        assert_eq!(s.called(1, 2), Some(OK));
        assert_eq!(s.result(1, 2, true, "on"), Some(OK));
        assert_eq!(s.result(1, 2, false, "e"), Some(OK));
        assert_eq!(s.result(1, 7, false, "two"), Some(OK));
        assert_eq!(s.turn(1, Role::Assistant, false, "a"), Some(OK));
        assert_eq!(s.called(1, 1), Some(OK));
        assert_eq!(s.result(1, 1, false, ""), Some(OK));
        assert_eq!(s.ask(1, ""), Some(OK));
        let asked = &s.work[0].asked;
        let names: Vec<_> = asked.tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["windows", "look"]);
        assert_eq!(
            asked.entries,
            [
                said(Role::User, "hi"),
                said(Role::Assistant, ""),
                chat::Entry::Calls(vec![call(7), call(2)]),
                chat::Entry::Result(2, "one".into()),
                chat::Entry::Result(7, "two".into()),
                said(Role::Assistant, "a"),
                chat::Entry::Calls(vec![call(1)]),
                chat::Entry::Result(1, String::new()),
            ]
        );
        s.end(0, Some(END));
        // Tools of 10 and 7 bytes, calls of 4, and the texts.
        assert_eq!(s.log, ["llmd: mac: 38 bytes, 0 bytes, 0 s, whole"]);
        s.holds_nothing(&[1]);
    }

    /// The order of tools, calls and results. Each step is refused after those before it.
    #[test]
    fn a_result_without_its_call_is_refused() {
        type Step = fn(&mut Service) -> Option<Status>;
        const USER: Step = |s| s.turn(1, Role::User, false, "a");
        const MODEL: Step = |s| s.turn(1, Role::Assistant, false, "a");
        const TOOL: Step = |s| s.tool(1, "a");
        const CALL: Step = |s| s.called(1, 1);
        const OTHER: Step = |s| s.called(1, 2);
        const RESULT: Step = |s| s.result(1, 1, false, "a");
        const OTHERS: Step = |s| s.result(1, 2, false, "a");
        const PART: Step = |s| s.result(1, 1, true, "a");
        const ASK: Step = |s| s.ask(1, "");
        let cases: [(&[Step], Step); 20] = [
            // No call, another one, one of an earlier answer, and a second result.
            (&[], RESULT),
            (&[USER, MODEL], RESULT),
            (&[USER, MODEL, CALL], OTHERS),
            (&[USER, MODEL, CALL, USER], RESULT),
            (&[USER, MODEL, CALL, MODEL, OTHER], RESULT),
            (&[USER, MODEL, CALL, RESULT], RESULT),
            (&[USER, MODEL, CALL, OTHER, RESULT, OTHERS], RESULT),
            // A result that goes on, and what is not its next part.
            (&[USER, MODEL, CALL, OTHER, PART], OTHERS),
            (&[USER, MODEL, CALL, PART], USER),
            (&[USER, MODEL, CALL, PART], ASK),
            // A call that belongs to no answer, comes after a result, or has a number again.
            (&[], CALL),
            (&[USER], CALL),
            (&[|s| s.turn(1, Role::Assistant, true, "a")], CALL),
            (&[USER, MODEL, CALL, RESULT], OTHER),
            (&[USER, MODEL, CALL], CALL),
            (&[USER, MODEL, CALL, RESULT, MODEL], CALL),
            // A tool after a turn, one name twice, and tools without a question.
            (&[USER], TOOL),
            (&[TOOL], TOOL),
            (&[TOOL], ASK),
            (&[|s| s.turn(1, Role::User, true, "a")], RESULT),
        ];
        for (at, (before, step)) in cases.into_iter().enumerate() {
            let mut s = Service::new();
            s.questions.open(1, 1).unwrap();
            for before in before {
                assert_eq!(before(&mut s), Some(OK), "{at}");
            }
            assert_eq!(step(&mut s), Some(INVALID), "{at}");
            over(&mut s, 1);
            assert!(s.work.is_empty());
            s.holds_nothing(&[1]);
        }
        // Once the question was asked there is no more of any.
        for step in [TOOL, CALL, RESULT] {
            let mut s = Service::with_turns(&[1]);
            assert_eq!(s.ask(1, ""), Some(OK));
            assert_eq!(step(&mut s), Some(INVALID));
            assert!(s.work[0].pipe.cancelled());
        }
    }

    #[test]
    fn a_schema_that_is_no_object_ends_the_question() {
        for schema in ["", "[]", "{", "\"SECRET\"", "{} {}"] {
            let mut s = Service::new();
            s.questions.open(1, 1).unwrap();
            let bad = tool("a", "t", schema);
            assert_eq!(s.sent(1, |buf| bad.encode(buf)), Some(INVALID), "{schema}");
            over(&mut s, 1);
            assert!(s.log.is_empty());
            s.holds_nothing(&[1]);
        }
    }

    #[test]
    fn tools_count_in_the_length() {
        // As much as tools can be, which is less than a question.
        let schema = format!("{{\"a\":\"{}\"}}", "s".repeat(SCHEMA_MAX - 8));
        let text = "t".repeat(TOOL_TEXT_MAX);
        let mut s = Service::new();
        s.questions.open(1, 1).unwrap();
        for i in 0..TOOLS_MAX {
            let tool = tool(&format!("{i:02}"), &text, &schema);
            assert_eq!(s.sent(1, |buf| tool.encode(buf)), Some(OK));
        }
        let mut left = QUESTION_MAX - TOOLS_MAX * (2 + TOOL_TEXT_MAX + SCHEMA_MAX);
        // A call of 4 bytes and its result count too. The rest is one turn.
        assert_eq!(s.turn(1, Role::Assistant, false, ""), Some(OK));
        assert_eq!(s.called(1, 1), Some(OK));
        assert_eq!(s.result(1, 1, false, "abc"), Some(OK));
        left -= 7;
        while left > 0 {
            let part = "a".repeat(left.min(TURN_TEXT_MAX));
            left -= part.len();
            assert_eq!(s.turn(1, Role::User, true, &part), Some(OK));
        }
        assert_eq!(s.turn(1, Role::User, true, ""), Some(OK));
        assert_eq!(s.turn(1, Role::User, false, "a"), Some(INVALID));
        over(&mut s, 1);
        // All of it was counted for the user, and is not any more.
        assert_eq!(s.questions.waiting.add(1, WAITING_PER_USER), Ok(()));
        s.questions.waiting.remove(1, WAITING_PER_USER);

        // One tool more than there may be.
        s.questions.open(2, 1).unwrap();
        for i in 0..TOOLS_MAX {
            assert_eq!(s.tool(2, &format!("t{i}")), Some(OK));
        }
        assert_eq!(s.tool(2, "more"), Some(INVALID));
        // One call more after one turn, and in all.
        s.questions.open(3, 1).unwrap();
        s.turn(3, Role::Assistant, false, "");
        for number in 0..CALLS_MAX as u16 {
            assert_eq!(s.called(3, number), Some(OK));
        }
        assert_eq!(s.called(3, 99), Some(INVALID));
        s.questions.open(4, 1).unwrap();
        for number in 0..QUESTION_CALLS_MAX as u16 {
            if number % 10 == 0 {
                assert_eq!(s.turn(4, Role::Assistant, false, ""), Some(OK));
            }
            assert_eq!(s.called(4, number), Some(OK));
        }
        assert_eq!(s.called(4, 999), Some(INVALID));
        s.holds_nothing(&[1, 2, 3, 4]);
    }

    /// The time starts with the first tool, whose bytes are held from then on.
    #[test]
    fn tools_that_are_not_asked_with_are_dropped() {
        let mut s = Service::new();
        s.questions.open(1, 1).unwrap();
        assert_eq!(s.tool(1, "a"), Some(OK));
        assert_eq!(s.questions.next_wake(), Some(s.now + UNASKED));
        s.wait(UNASKED / 2);
        assert_eq!(s.turn(1, Role::User, false, "a"), Some(OK));
        s.wait(UNASKED / 2);
        over(&mut s, 1);
        s.holds_nothing(&[1]);
    }

    /// The server calls a tool all the same.
    #[test]
    fn a_client_without_tools_gets_no_call() {
        const STREAM: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"a\",\"tool_calls\":\
            [{\"index\":0,\"function\":{\"name\":\"ab\",\"arguments\":\"{}\"}}]},\
            \"finish_reason\":\"tool_calls\"}]}\n\n";
        for tools in [false, true] {
            let mut s = Service::new();
            s.questions.open(1, 1).unwrap();
            if tools {
                assert_eq!(s.tool(1, "ab"), Some(OK));
            }
            s.turn(1, Role::User, false, "hi");
            assert_eq!(s.ask(1, ""), Some(OK));
            let offered = s.work[0].asked.offers_tools();
            let mut told = Vec::new();
            let mut reader = chat::Reader::new(offered, |piece| {
                told.push(piece);
                true
            });
            let _ = std::io::Write::write(&mut reader, STREAM);
            let last = told.pop();
            told.into_iter().for_each(|piece| s.put(0, piece));
            s.end(0, last);
            let mut came = Vec::new();
            while came.last() != Some(&END) {
                came.push(s.next(1).unwrap().unwrap());
            }
            came.retain(|piece| *piece != Piece::Thinking);
            let expected = match tools {
                false => vec![text("a"), END],
                true => vec![text("a"), Piece::Call(call(1)), END],
            };
            assert_eq!(came, expected);
        }
    }

    #[test]
    fn details_are_told_at_any_time() {
        let listed = LISTED.replace(
            "[model.bad]",
            "tools = true\ncalled = \"Qwen\"\n[model.bad]",
        );
        let mut s = Service::with_turns(&[1]);
        let plain = Details {
            name: "mac".into(),
            tools: false,
            called: None,
        };
        // One that cannot be asked has none.
        assert_eq!(s.details(1), [plain]);
        s.listed = Rc::new(List::parse(&listed));
        let mac = [Details {
            name: "mac".into(),
            tools: true,
            called: Some("Qwen".into()),
        }];
        assert_eq!(s.details(1), mac);
        assert_eq!(s.turn(1, Role::User, true, "a"), Some(OK));
        assert_eq!(s.details(1), mac);
        assert_eq!(s.turn(1, Role::User, false, "a"), Some(OK));
        assert_eq!(s.ask(1, ""), Some(OK));
        assert_eq!(s.details(1), mac);
        s.end(0, Some(END));
        assert_eq!(s.next(1), Some(Ok(END)));
        assert_eq!(s.details(1), mac);
        s.listed = Rc::new(Err("line 1".into()));
        assert_eq!(s.details(1), []);
    }
}
