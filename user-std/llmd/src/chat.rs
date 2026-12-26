//! Chat completions: the question as JSON, and the answer as a stream of events (`text/event-stream`),
//! each with a piece of the answer as JSON. Also the server's list of its models ([`ModelList`]), for
//! an entry that does not say what the server calls its model.
//!
//! A model can call tools if the question offered some. Its calls come in fragments, which are put
//! together here ([`Reader`]). Nobody here runs one, or looks whether its arguments make sense.
//!
//! **What the server sends is counted.** A line, an event, the answer and all of it together have
//! limits, so a server that never ends is left at some point. Bytes alone do not bound the memory: a
//! small JSON object takes a hundred times its text. So an event is also refused for its number of
//! parts ([`PARTS_MAX`]), before it is parsed.
//!
//! A line of the stream ends with LF or CR LF. A CR alone, which the format allows too, is no
//! line end here.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::mem;

use serde_json::{Value, json};
use sumi_proto::llm::{
    ANSWER_MAX, ARGUMENTS_MAX, CALLS_MAX, Call, PIECE_MAX, Piece, Role, TOOL_NAME_MAX, Tool,
};

use crate::models::Settings;
use crate::why;

/// The most tokens a model is asked to make, thinking included.
pub const TOKENS_MAX: u32 = 8192;
/// The longest line of the stream, and the most data of one event, in bytes.
pub const LINE_MAX: usize = 256 * 1024;
/// The most bytes that are read for one answer, thinking and all else included.
pub const STREAM_MAX: usize = 32 * 1024 * 1024;
/// The most bytes that are read of a server's list of its models.
pub const LIST_MAX: usize = 256 * 1024;
/// The longest name of a model that is taken from such a list, in bytes: room for the path of a
/// file. It goes into the question, and `llmd` may have only so much memory.
const ID_MAX: usize = 4096;
/// Why there is no whole answer when the body has ended.
const EARLY: &str = "the answer ended early";
/// Why there is no whole answer when the server names no reason that can be told.
const NO_REASON: &str = "the server reported an error";
/// The same when the server did not let the model go on.
const FILTERED: &str = "the server's filter stopped the answer";
/// Why a list that is not read to its end names no model, for the person who asks.
pub const LIST_TOO_LONG: &str = "the server's list of its models is too long, so model in \
                                 /etc/models.toml has to name one";

/// The most `{`, `[` and `,` outside strings in one event. Every object, array and further value has
/// one of them, so this bounds how many the parser makes. Without it 256 KiB of objects of one key,
/// each over 600 bytes once parsed, take up to 33 MB, which is all that `llmd` may have. With it
/// reading the worst event takes 1.9 MB at its peak, text and copies included (measured on a 64-bit
/// host). An ordinary event has a dozen or so.
pub const PARTS_MAX: usize = 1024;

/// The data of the stream's last event.
const DONE: &[u8] = b"[DONE]";
/// U+FEFF, which may stand once before the stream and means nothing.
const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();

/// What a model is asked: the tools that it may call, and the conversation, oldest first. `llmd` puts
/// it together from the messages of [`sumi_proto::llm`], which has the order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    pub tools: Vec<Tool>,
    pub entries: Vec<Entry>,
}

impl Asked {
    /// Whether the client knows calls. Only then it gets any.
    #[must_use]
    pub fn offers_tools(&self) -> bool {
        !self.tools.is_empty()
    }
}

/// A part of a conversation.
#[derive(Clone, PartialEq, Eq)]
pub enum Entry {
    Said(Role, String),
    /// The calls that the assistant made in the [`Entry::Said`] before them.
    Calls(Vec<Call>),
    /// What came of the call with this number.
    Result(u16, String),
}

impl fmt::Debug for Entry {
    /// Whose it is, and how long.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Entry::Said(role, text) => write!(f, "Said({role:?}, {} bytes)", text.len()),
            Entry::Calls(calls) => write!(f, "Calls({calls:?})"),
            Entry::Result(number, text) => write!(f, "Result({number}, {} bytes)", text.len()),
        }
    }
}

/// Whether `text` can be the schema of a tool: one JSON object, and not of too many parts.
#[must_use]
pub fn is_schema(text: &str) -> bool {
    object(text.as_bytes(), "").is_ok()
}

/// The body of the request that asks `model`, as the server calls it, to answer what was `asked`. Of
/// `settings` and of tools it has what is there: some servers refuse a request with a key that they do
/// not know, `null` too.
#[must_use]
pub fn request(model: &str, settings: &Settings, asked: &Asked) -> Vec<u8> {
    let id = |number: u16| format!("c{number}");
    let mut messages: Vec<Value> = Vec::with_capacity(asked.entries.len());
    for entry in &asked.entries {
        match entry {
            Entry::Said(role, text) => {
                let role = match role {
                    Role::System => "system",
                    Role::User => "user",
                    Role::Assistant => "assistant",
                };
                messages.push(json!({"role": role, "content": text}));
            }
            Entry::Calls(calls) => {
                let calls = calls.iter().map(|call| {
                    let function = json!({"name": call.name, "arguments": call.arguments});
                    json!({"id": id(call.number), "type": "function", "function": function})
                });
                // `Questions` takes calls only after a turn.
                if let Some(turn) = messages.last_mut() {
                    turn["tool_calls"] = calls.collect();
                }
            }
            Entry::Result(number, text) => messages.push(json!({
                "role": "tool",
                "tool_call_id": id(*number),
                "content": text,
            })),
        }
    }
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "max_tokens": TOKENS_MAX,
    });
    let Settings {
        effort,
        temperature,
        top_p,
        top_k,
    } = *settings;
    for (key, value) in [
        ("reasoning_effort", effort.map(Value::from)),
        ("temperature", temperature.map(|n| n.number().into())),
        ("top_p", top_p.map(|n| n.number().into())),
        ("top_k", top_k.map(Value::from)),
    ] {
        if let Some(value) = value {
            body[key] = value;
        }
    }
    let mut body = body.to_string();
    if asked.offers_tools() {
        // A schema goes as the client wrote it: parsed and printed, its keys would be in another
        // order, and the model reads them in the order they have.
        let tools = asked.tools.iter().map(|tool| {
            let (name, text) = (json!(tool.name), json!(tool.text));
            format!(
                r#"{{"type":"function","function":{{"name":{name},"description":{text},"parameters":{}}}}}"#,
                tool.schema
            )
        });
        let tools = tools.collect::<Vec<_>>().join(",");
        let tools = format!(r#","tools":[{tools}]"#);
        // Before the end of the object. A long body must not take twice its size for this.
        body.reserve_exact(tools.len());
        body.insert_str(body.len() - 1, &tools);
    }
    body.into_bytes()
}

/// A server's list of its models: a `Write` for [`sumi_http::get_as`], which keeps what comes. A write
/// past [`LIST_MAX`] bytes fails, and the reason is [`LIST_TOO_LONG`].
#[derive(Default)]
pub struct ModelList(Vec<u8>);

impl ModelList {
    /// What the server calls its only model, once all of the list has come.
    ///
    /// # Errors
    ///
    /// Why there is no such name, for the person who asks. It holds no words of the server's.
    pub fn only(self) -> Result<String, &'static str> {
        const UNREADABLE: &str = "the server's list of its models cannot be read";
        // As an event, before it is parsed.
        if parts(&self.0) > PARTS_MAX {
            return Err(LIST_TOO_LONG);
        }
        let list: Value = serde_json::from_slice(&self.0).map_err(|_| UNREADABLE)?;
        match list["data"].as_array().map(Vec::as_slice) {
            Some([]) => Err("the server has no model"),
            Some([model]) => match words(&model["id"]) {
                id if id.trim().is_empty() || id.len() > ID_MAX => Err(UNREADABLE),
                id => Ok(id.into()),
            },
            Some(_) => {
                Err("the server has several models, so model in /etc/models.toml has to name one")
            }
            None => Err(UNREADABLE),
        }
    }
}

impl Write for ModelList {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.0.len() + buf.len() > LIST_MAX {
            return Err(io::Error::other("no more of the list is read"));
        }
        self.0.extend(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads the server's event stream: a `Write` for [`sumi_http::post`]. It gives `give` the pieces as
/// they come, each fit to be sent: text of at most [`PIECE_MAX`] bytes, and one `End` or `Failed`,
/// after which nothing is given. If `give` gives false, that was the last call too.
///
/// The write with which that is over fails, and so does every later one. `post` then ends with
/// `Failure::Output`, also for a whole answer, and there is nothing left to tell. So the caller can
/// close the connection at once: a server that keeps it open, or goes on, holds nobody.
///
/// **With tools** it also gives the model's calls, after all the text, when the answer ends. What it
/// cannot read as a call is a [`Piece::BrokenCall`], and then no call is given: one without a name or
/// past a limit, one that the end of the body or of the model's tokens cut, and also an `error` event
/// in the stream, whatever it says. Some servers read the model's calls themselves, and say in that way
/// that they could not. Their words for it differ, so they are not looked at, and an error of another
/// kind is told as a broken call too. A `finish_reason` of `error` stays a [`Piece::Failed`].
///
/// If `post` ends without a failure, the body ended before the answer did, or right at its last
/// word. [`Reader::finish`] tells which.
pub struct Reader<F: FnMut(Piece) -> bool> {
    give: F,
    /// The question offered tools.
    tools: bool,
    /// The calls so far, by the server's index. Their numbers are given at the end.
    calls: BTreeMap<u64, Call>,
    /// The last piece was given.
    over: bool,
    /// How many bytes were written here.
    came: usize,
    /// How many bytes of text were given.
    told: usize,
    /// No line has ended yet.
    first: bool,
    /// The body is a JSON object and no stream. All of it is in `data`.
    plain: bool,
    /// The start of a line whose end has not come.
    line: Vec<u8>,
    /// The data of an event whose end has not come, each line of it with a line end.
    data: Vec<u8>,
}

impl<F: FnMut(Piece) -> bool> Reader<F> {
    /// A reader for the answer to a question that offered `tools`, or none.
    pub fn new(tools: bool, give: F) -> Self {
        Reader {
            give,
            tools,
            calls: BTreeMap::new(),
            over: false,
            came: 0,
            told: 0,
            first: true,
            plain: false,
            line: Vec::new(),
            data: Vec::new(),
        }
    }

    /// For when all of the body has come: gives what the last event holds, and the last piece if
    /// none was given. That is `Failed` unless the last event ends the answer. For a body that is a
    /// JSON object and no stream it has the error in there, if there is one.
    pub fn finish(mut self) {
        // The last event may lack its line end, or the blank line after it. One that is not whole
        // cannot be read, and then the answer has ended early.
        let line = mem::take(&mut self.line);
        if !line.is_empty() {
            self.end_line(&line);
        }
        if self.plain {
            let body = mem::take(&mut self.data);
            return match object(&body, EARLY) {
                Ok(body) => self.fail(error(&body).as_deref().unwrap_or(EARLY)),
                Err(told) => self.fail(told),
            };
        }
        self.end_event(EARLY);
        self.end_early();
    }

    /// The body has ended before the answer did. In the middle of a call that is a broken call.
    fn end_early(&mut self) {
        if self.calls.is_empty() {
            self.fail(EARLY);
        } else {
            self.broken_call(false);
        }
    }

    /// Takes a line, or a part of one, with its line end if that has come.
    fn add(&mut self, part: &[u8]) {
        if self.line.len() + part.len() > LINE_MAX {
            return self.fail("the server sent a line that is too long");
        }
        self.line.extend(part);
        if part.ends_with(b"\n") {
            let line = mem::take(&mut self.line);
            self.end_line(&line);
        }
    }

    /// Reads a whole line: a field, a comment (`:` first), or the end of an event.
    fn end_line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let mut line = line.strip_suffix(b"\r").unwrap_or(line);
        if mem::take(&mut self.first) {
            line = line.strip_prefix(BYTE_ORDER_MARK).unwrap_or(line);
            // No line of a stream begins so. Some servers tell an error in this way, with a status
            // that says that all is well.
            self.plain = line.starts_with(b"{");
        }
        if self.plain {
            return self.add_data(line);
        }
        if line.is_empty() {
            return self.end_event("the server's answer cannot be read");
        }
        if line.starts_with(b":") {
            // Some servers send nothing else while the model reads a long question. As much as
            // thinking, it says that they are at work.
            return self.give(Piece::Thinking);
        }
        let mut parts = line.splitn(2, |&b| b == b':');
        if parts.next() != Some(b"data") {
            return;
        }
        let value = parts.next().unwrap_or_default();
        self.add_data(value.strip_prefix(b" ").unwrap_or(value));
    }

    /// Keeps a line of an event's data.
    fn add_data(&mut self, value: &[u8]) {
        if self.data.len() + value.len() >= LINE_MAX {
            return self.fail("the server sent an event that is too long");
        }
        self.data.extend(value);
        self.data.push(b'\n');
    }

    /// Reads the event whose data has come, and gives up with `unreadable` if it is no JSON object.
    fn end_event(&mut self, unreadable: &str) {
        let data = mem::take(&mut self.data);
        let data = data.trim_ascii();
        if data.is_empty() {
            return;
        }
        if data == DONE {
            return self.end(false);
        }
        let event = match object(data, unreadable) {
            Ok(event) => event,
            Err(told) if told == EARLY => return self.end_early(),
            Err(told) => return self.fail(told),
        };
        if self.tools && has_error(&event) {
            return self.broken_call(false);
        }
        if let Some(told) = error(&event) {
            return self.fail(&told);
        }
        // What is missing, or of another type, reads as null here and as no text below.
        let choice = &event["choices"][0];
        let delta = &choice["delta"];
        let thinks = |key| !words(&delta[key]).is_empty();
        if thinks("reasoning_content") || thinks("reasoning") {
            self.give(Piece::Thinking);
        }
        self.text(words(&delta["content"]));
        if self.tools && !self.add_to_calls(&delta["tool_calls"]) {
            return self.broken_call(false);
        }
        // The answer ends here. `[DONE]`, and what a server may send before it, is not needed.
        match words(&choice["finish_reason"]) {
            "" => {}
            // Only this one is a limit. With the others the model, or the server, gave up.
            "length" => self.end(true),
            "content_filter" => self.fail(FILTERED),
            "error" => self.fail(NO_REASON),
            "abort" => self.fail(EARLY),
            // `stop`, and what a server has beside it, such as `tool_calls`.
            _ => self.end(false),
        }
    }

    /// Gives `text`, up to the answer's limit.
    fn text(&mut self, text: &str) {
        let room = ANSWER_MAX - self.told;
        let full = text.len() >= room;
        let mut text = &text[..text.floor_char_boundary(room)];
        self.told += text.len();
        while !text.is_empty() {
            let (piece, rest) = text.split_at(text.floor_char_boundary(PIECE_MAX));
            self.give(Piece::Text(piece.into()));
            text = rest;
        }
        if full {
            self.end(true);
        }
    }

    /// Adds the fragments of calls in one event. False if they are none, or past a limit.
    fn add_to_calls(&mut self, fragments: &Value) -> bool {
        let fragments = match fragments {
            Value::Null => return true,
            Value::Array(fragments) => fragments,
            _ => return false,
        };
        for fragment in fragments {
            let Some(index) = fragment["index"].as_u64() else {
                return false;
            };
            if self.calls.len() == CALLS_MAX && !self.calls.contains_key(&index) {
                return false;
            }
            let call = self.calls.entry(index).or_insert_with(|| Call {
                number: 0,
                name: String::new(),
                arguments: String::new(),
            });
            let function = &fragment["function"];
            for (more, text, max) in [
                (&function["name"], &mut call.name, TOOL_NAME_MAX),
                (&function["arguments"], &mut call.arguments, ARGUMENTS_MAX),
            ] {
                let more = match more {
                    Value::Null => "",
                    Value::String(more) => more,
                    _ => return false,
                };
                if more.len() > max - text.len() {
                    return false;
                }
                text.push_str(more);
            }
            // A long call has no text for a while.
            self.give(Piece::Thinking);
        }
        true
    }

    /// Gives the calls, and the end of the answer.
    fn end(&mut self, cut_short: bool) {
        // Of an answer that was cut short nobody knows whether the last call is whole.
        let nameless = self.calls.values().any(|call| call.name.is_empty());
        if nameless || cut_short && !self.calls.is_empty() {
            return self.broken_call(cut_short);
        }
        for (number, call) in (1..).zip(mem::take(&mut self.calls).into_values()) {
            self.give(Piece::Call(Call { number, ..call }));
        }
        self.last(Piece::End { cut_short });
    }

    /// Ends the answer with a call that cannot be read.
    fn broken_call(&mut self, cut_short: bool) {
        self.give(Piece::BrokenCall);
        self.last(Piece::End { cut_short });
    }

    /// Gives up, and says why.
    fn fail(&mut self, why: &str) {
        self.last(Piece::Failed(why.into()));
    }

    fn last(&mut self, piece: Piece) {
        self.give(piece);
        self.over = true;
    }

    /// Every piece goes through here: none after the last, or once `give` gave false.
    fn give(&mut self, piece: Piece) {
        if !self.over {
            self.over = !(self.give)(piece);
        }
    }
}

/// The JSON object in `data`. The error is what to tell the person, `unreadable` if it is none.
fn object<'a>(data: &[u8], unreadable: &'a str) -> Result<Value, &'a str> {
    if parts(data) > PARTS_MAX {
        return Err("the server sent an event with too many parts");
    }
    match serde_json::from_slice(data) {
        Ok(object @ Value::Object(_)) => Ok(object),
        _ => Err(unreadable),
    }
}

/// Whether a server tells an error in `event`. Some send `false` or null with every event that has none.
fn has_error(event: &Value) -> bool {
    !matches!(event["error"], Value::Null | Value::Bool(false))
}

/// The error that a server tells in `event`, if there is one: its words, fit to read.
fn error(event: &Value) -> Option<String> {
    if !has_error(event) {
        return None;
    }
    let error = &event["error"];
    let told = why(error.as_str().unwrap_or(words(&error["message"])));
    Some(if told.is_empty() {
        NO_REASON.into()
    } else {
        told
    })
}

/// How many `{`, `[` and `,` there are outside the strings of `json`, which may be broken: up to where
/// it is, this finds the strings that the parser does.
fn parts(json: &[u8]) -> usize {
    let (mut parts, mut in_string, mut escaped) = (0, false, false);
    for byte in json {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if in_string => escaped = true,
            b'"' => in_string = !in_string,
            b'{' | b'[' | b',' if !in_string => parts += 1,
            _ => {}
        }
    }
    parts
}

/// The text `value` is, or none.
fn words(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

impl<F: FnMut(Piece) -> bool> Write for Reader<F> {
    /// Takes all of `buf` or fails, and not with [`io::ErrorKind::Interrupted`], which would mean
    /// "again".
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.came = self.came.saturating_add(buf.len());
        if self.came > STREAM_MAX {
            self.fail("the server sent too much");
        }
        for part in buf.split_inclusive(|&b| b == b'\n') {
            if self.over {
                break;
            }
            self.add(part);
        }
        if self.over {
            return Err(io::Error::other("no more of the answer is read"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io::{ErrorKind, Read};

    use sumi_http::{Failure, Post, Url, post};
    use sumi_proto::llm::WHY_MAX;

    use super::*;
    use crate::models::{Found, List};

    const STREAM: &str = concat!(
        ": keep-alive\n\n",
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Zo \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"é\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    const END: Piece = Piece::End { cut_short: false };
    const CUT_SHORT: Piece = Piece::End { cut_short: true };

    fn text(text: &str) -> Piece {
        Piece::Text(text.into())
    }

    fn failed(why: &str) -> Piece {
        Piece::Failed(why.into())
    }

    /// A conversation without tools.
    fn turns(turns: &[(Role, &str)]) -> Asked {
        let said = |&(role, text): &(Role, &str)| Entry::Said(role, text.into());
        Asked {
            tools: Vec::new(),
            entries: turns.iter().map(said).collect(),
        }
    }

    /// An event with `content` as the next text.
    fn said(content: &str) -> String {
        let event = json!({"choices": [{"delta": {"content": content}}]});
        format!("data: {event}\n\n")
    }

    /// What a reader gives for `writes` and a finish, and whether every write was taken.
    fn read<'a>(writes: impl IntoIterator<Item = &'a [u8]>) -> (Vec<Piece>, bool) {
        read_as(false, writes)
    }

    /// The same for a question that offered `tools`, or none.
    fn read_as<'a>(tools: bool, writes: impl IntoIterator<Item = &'a [u8]>) -> (Vec<Piece>, bool) {
        let mut pieces = Vec::new();
        let mut reader = Reader::new(tools, |piece| {
            pieces.push(piece);
            true
        });
        let taken = writes.into_iter().all(|w| match reader.write(w) {
            Ok(n) => n == w.len(),
            Err(e) => {
                assert_ne!(e.kind(), ErrorKind::Interrupted);
                // It stays that way.
                assert!(reader.write(b"\n").is_err());
                false
            }
        });
        reader.finish();
        (pieces, taken)
    }

    fn pieces(stream: &str) -> Vec<Piece> {
        read([stream.as_bytes()]).0
    }

    #[test]
    fn request_is_a_streaming_chat() {
        let model = "Qwen3.8 \"27B\"";
        let body = request(model, &Settings::default(), &turns(&[(Role::User, "hi")]));
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "model": "Qwen3.8 \"27B\"",
                "messages": [{"role": "user", "content": "hi"}],
                "stream": true,
                "max_tokens": 8192,
            })
        );

        let turns = turns(&[
            (Role::System, "be \"short\"\n"),
            (Role::User, "é\u{1b}"),
            (Role::Assistant, ""),
        ]);
        let body: Value =
            serde_json::from_slice(&request(model, &Settings::default(), &turns)).unwrap();
        assert_eq!(
            body["messages"],
            json!([
                {"role": "system", "content": "be \"short\"\n"},
                {"role": "user", "content": "é\u{1b}"},
                {"role": "assistant", "content": ""},
            ])
        );
    }

    /// The bytes themselves: a server keeps what it has read of a conversation only if nothing of it
    /// changes.
    #[test]
    fn a_request_has_only_the_settings_that_are_there() {
        let model = |more: &str| {
            let list = List::parse(&format!(
                "[model.m]\nkind = \"chat-completions\"\naddress = \"https://a.test/v1\"\n\
                 place = \"Office\"\n{more}"
            ));
            match list.unwrap().find("m") {
                Found::Good(entry) => entry.settings,
                other => panic!("{more}: {other:?}"),
            }
        };
        let turns = turns(&[(Role::User, "hi")]);
        for (more, effort, rest) in [
            ("", "", ""),
            ("effort = \"none\"", r#""reasoning_effort":"none","#, ""),
            ("temperature = 0", "", r#","temperature":0.0"#),
            ("top_p = 1", "", r#","top_p":1.0"#),
            ("top_k = 1000", "", r#","top_k":1000"#),
            (
                "top_k = 20\ntop_p = 0.95\ntemperature = 0.8\neffort = \"medium\"",
                r#""reasoning_effort":"medium","#,
                r#","temperature":0.8,"top_k":20,"top_p":0.95"#,
            ),
        ] {
            let body = String::from_utf8(request("q", &model(more), &turns)).unwrap();
            assert_eq!(
                body,
                format!(
                    r#"{{"max_tokens":8192,"messages":[{{"content":"hi","role":"user"}}],"model":"q",{effort}"stream":true{rest}}}"#
                )
            );
        }
    }

    #[test]
    fn only_a_single_model_has_its_name_taken() {
        const UNREADABLE: Result<&str, &str> =
            Err("the server's list of its models cannot be read");
        const SEVERAL: Result<&str, &str> =
            Err("the server has several models, so model in /etc/models.toml has to name one");
        let only = |list: &str| {
            let mut models = ModelList::default();
            // In pieces, as from a connection.
            for piece in list.as_bytes().chunks(100) {
                models.write_all(piece).unwrap();
            }
            models.only()
        };
        let longest = "/".repeat(ID_MAX);
        let long = |id: &str| json!({"data": [{"id": id}]}).to_string();
        for (list, name) in [
            // As mlx-vlm 0.7.9 answers, but for the name.
            (
                r#"{"object":"list","data":[{"id":"/m/é \"4bit\"","object":"model","loaded":true}]}"#,
                Ok("/m/é \"4bit\""),
            ),
            (r#"{"data":[]}"#, Err("the server has no model")),
            (r#"{"data":[{"id":"a"},{"id":"b"}]}"#, SEVERAL),
            // Which one is meant is not guessed.
            (r#"{"data":[{"id":"a"},{}]}"#, SEVERAL),
            (r#"{"data":[{"id":""}]}"#, UNREADABLE),
            (r#"{"data":[{"id":" \n"}]}"#, UNREADABLE),
            (r#"{"data":[{"id":7}]}"#, UNREADABLE),
            (r#"{"data":[{"name":"a"}]}"#, UNREADABLE),
            (r#"{"data":["a"]}"#, UNREADABLE),
            (r#"{"data":{"id":"a"}}"#, UNREADABLE),
            (r#"{"error":"no"}"#, UNREADABLE),
            (r#"[{"id":"a"}]"#, UNREADABLE),
            (r#"{"data":[{"id":"a"}]"#, UNREADABLE),
            ("<html>", UNREADABLE),
            ("", UNREADABLE),
            (&long(&longest), Ok(&longest)),
            (&long(&format!("{longest}/")), UNREADABLE),
        ] {
            let got = only(list);
            assert_eq!(got.as_deref().map_err(|why| *why), name, "{list:.80}");
        }
        // Small on the wire, and large once it is parsed.
        let many = "0,".repeat(PARTS_MAX);
        let many = format!(r#"{{"data":[{{"id":"a","b":[{many}0]}}]}}"#);
        assert_eq!(only(&many), Err(LIST_TOO_LONG));
    }

    #[test]
    fn a_list_of_models_has_a_limit() {
        let text = r#"{"data":[{"id":"a"}]}"#;
        let mut list = ModelList::default();
        list.write_all(text.as_bytes()).unwrap();
        let rest = " ".repeat(LIST_MAX - text.len());
        list.write_all(rest.as_bytes()).unwrap();
        assert!(list.write_all(b" ").is_err());
        assert_eq!(list.only(), Ok("a".into()));
    }

    #[test]
    fn an_answer_in_any_pieces() {
        let expected = [
            Piece::Thinking,
            Piece::Thinking,
            text("Zo "),
            text("é"),
            END,
        ];
        let expected = (expected.to_vec(), false);
        for stream in [STREAM.to_string(), STREAM.replace('\n', "\r\n")] {
            let bytes = stream.as_bytes();
            for at in 0..=bytes.len() {
                let (one, two) = bytes.split_at(at);
                assert_eq!(read([one, two]), expected, "cut at {at}");
            }
            assert_eq!(read(bytes.chunks(1)), expected);
        }
    }

    #[test]
    fn a_stream_may_be_written_in_other_ways() {
        let one = |event: &str| [event, "\n\ndata: [DONE]\n\n"].concat();
        for event in [
            // Without the space, and with other fields.
            "data:{\"choices\":[{\"delta\":{\"content\":\"a\"}}]}",
            "event: message\nid: 5\ndata: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\nretry:",
            // In several lines, which are one text with line ends.
            "data: {\"choices\":\ndata: [{\"delta\":\ndata\ndata:{\"content\":\"a\"}}]}",
            // Of more than one choice the first counts.
            "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}},{\"delta\":{\"content\":\"b\"}}]}",
            // Blank lines, and an event without data.
            "\n\n\ndata:\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n",
        ] {
            assert_eq!(pieces(&one(event)), [text("a"), END], "{event}");
        }
        // Only a field with the whole name `data` is data.
        assert_eq!(pieces(&one("database: x\n data: x\nDATA: x")), [END]);
        // The connection may end right after the last word.
        assert_eq!(
            pieces(&format!("{}data: [DONE]", said("a"))),
            [text("a"), END]
        );
        assert_eq!(
            pieces(&format!("{}data: [DONE]\r\n", said("a"))),
            [text("a"), END]
        );
    }

    #[test]
    fn events_that_say_nothing_give_nothing() {
        for event in [
            r#"{"choices":[]}"#,
            r#"{"choices":[],"usage":{"total_tokens":5}}"#,
            r#"{"choices":null,"error":null}"#,
            r#"{"choices":[],"error":false}"#,
            r#"{}"#,
            r#"{"choices":[{"delta":{"role":"assistant","content":null}}]}"#,
            r#"{"choices":[{"delta":{"content":"","reasoning":""},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":null,"finish_reason":""}]}"#,
            r#"{"choices":[{"delta":{"content":5}}]}"#,
            r#"{"choices":[7]}"#,
            r#"{"choices":{"0":7}}"#,
        ] {
            let stream = format!("data: {event}\n\ndata: [DONE]\n\n");
            assert_eq!(pieces(&stream), [END], "{event}");
        }
    }

    #[test]
    fn thinking_is_told_but_not_what() {
        for key in ["reasoning", "reasoning_content"] {
            let event = json!({"choices": [{"delta": {key: "secret", "content": "a"}}]});
            assert_eq!(
                pieces(&format!("data: {event}\n\ndata: [DONE]\n\n")),
                [Piece::Thinking, text("a"), END]
            );
        }
        // Both names for the same: one piece.
        let event = r#"{"choices":[{"delta":{"reasoning":"a","reasoning_content":"a"}}]}"#;
        assert_eq!(
            pieces(&format!("data: {event}\n\ndata: [DONE]\n\n")),
            [Piece::Thinking, END]
        );
    }

    /// A comment is all that comes from some servers while the model reads a long question. It is
    /// not told what it says, and it may stand within an event.
    #[test]
    fn a_comment_is_a_sign_of_life() {
        let event = said("a");
        let (one, two) = event.split_at(event.len() - 1);
        for (stream, told) in [
            (
                format!(": keep-alive\n\n{event}"),
                [Piece::Thinking, text("a")],
            ),
            (format!(":\r\n{event}"), [Piece::Thinking, text("a")]),
            (format!("{one}: 1\n{two}"), [Piece::Thinking, text("a")]),
            (format!("{event}: 1\n"), [text("a"), Piece::Thinking]),
        ] {
            let mut came = pieces(&format!("{stream}data: [DONE]\n\n"));
            assert_eq!(came.pop(), Some(END), "{stream}");
            assert_eq!(came, told, "{stream}");
        }
    }

    #[test]
    fn how_an_answer_ended_is_told() {
        for (reason, end) in [
            ("stop", END),
            ("tool_calls", END),
            ("a reason of its own", END),
            ("length", CUT_SHORT),
            (
                "content_filter",
                failed("the server's filter stopped the answer"),
            ),
            ("error", failed("the server reported an error")),
            ("abort", failed("the answer ended early")),
        ] {
            // Some servers say more here. It is not told.
            let event = json!({"choices": [{
                "delta": {},
                "finish_reason": reason,
                "stop_reason": "SECRET",
                "content_filter_results": {"message": "SECRET"},
            }]});
            let nothing = format!("data: {event}\n\n");
            assert_eq!(read([nothing.as_bytes()]), (vec![end.clone()], false));
            let finish = format!("{}data: {event}\n\n", said("a"));
            // The answer has ended there: that write fails, and what comes after it, in the same
            // write or not at all, changes nothing.
            for rest in [
                "",
                "data: [DONE]\n\n",
                "data: {\"choices\":[],\"usage\":{}}\n\ndata: [DONE]\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"error\":\"late\"}\n\n",
                "data: {broken\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n",
            ] {
                assert_eq!(
                    read([[&finish, rest].concat().as_bytes()]),
                    (vec![text("a"), end.clone()], false),
                    "{reason}, then {rest}"
                );
            }
        }
    }

    #[test]
    fn an_error_in_the_stream_is_told() {
        let long = "é".repeat(WHY_MAX);
        for (error, told) in [
            (json!("no memory"), "no memory"),
            (json!({"message": "no memory", "code": 5}), "no memory"),
            (json!("no\n\u{1b}memory"), "no memory"),
            (json!({"message": long}), &long[..WHY_MAX]),
            (json!(""), "the server reported an error"),
            (json!({"code": 5}), "the server reported an error"),
            (json!({}), "the server reported an error"),
            (json!({"message": null}), "the server reported an error"),
            (json!(true), "the server reported an error"),
        ] {
            let event = json!({"error": error, "choices": [{"delta": {"content": "b"}}]});
            let stream = format!("{}data: {event}\n\n{}", said("a"), said("c"));
            assert_eq!(
                read([stream.as_bytes()]),
                (vec![text("a"), failed(told)], false)
            );
        }
    }

    #[test]
    fn an_end_without_an_end_is_a_failure() {
        let early = || failed("the answer ended early");
        assert_eq!(pieces(""), [early()]);
        let whole = STREAM
            .find("data: {\"choices\":[{\"delta\":{\"content\":\"é")
            .unwrap();
        for at in [whole, whole + 1, whole + 30] {
            assert_eq!(
                pieces(&STREAM[..at]),
                [Piece::Thinking, Piece::Thinking, text("Zo "), early()]
            );
        }
        // Whole events, which do not say that the answer has ended.
        for event in [said("a"), said("a").trim_end().into()] {
            assert_eq!(pieces(&event), [text("a"), early()]);
        }
        // An answer that is no event stream.
        let plain = r#"{"choices":[{"message":{"content":"a"}}]}"#;
        assert_eq!(pieces(plain), [early()]);
        assert_eq!(pieces(&format!("{plain}\n\n")), [early()]);
    }

    /// Some servers tell an error with the status 200, as one JSON object in place of a stream.
    #[test]
    fn an_error_without_a_stream_is_told() {
        for (body, told) in [
            (r#"{"error":"no memory"}"#, "no memory"),
            (
                "{\r\n  \"error\": {\r\n\r\n    \"message\": \"no\\nmemory\"\r\n  }\r\n}\r\n",
                "no memory",
            ),
            (
                "\u{feff}{\"error\":{\"message\":\"no memory\"}}",
                "no memory",
            ),
            (r#"{"error":{"code":5}}"#, "the server reported an error"),
            // No error is told, or it cannot be read: as any body that is no stream.
            (r#"{"error":null}"#, EARLY),
            (
                r#"{"choices":[{"message":{"content":"a"},"finish_reason":"stop"}]}"#,
                EARLY,
            ),
            (r#"{"error":"no mem"#, EARLY),
            (r#"{"error":"a"} {"error":"b"}"#, EARLY),
            ("error: no memory", EARLY),
            (r#"["error"]"#, EARLY),
        ] {
            for at in [0, 1, body.len() / 2] {
                let at = body.floor_char_boundary(at);
                let (one, two) = body.as_bytes().split_at(at);
                assert_eq!(read([one, two]), (vec![failed(told)], true), "{body}");
            }
        }
        // It has the limits of an event.
        let parts = format!("{{\"error\":\"a\",\"b\":[{}0]}}", "0,".repeat(PARTS_MAX));
        let told = "the server sent an event with too many parts";
        assert_eq!(pieces(&parts), [failed(told)]);
        let long = format!("{{\n{}", "\"a\":0,\n".repeat(LINE_MAX / 7));
        assert_eq!(
            read(long.as_bytes().chunks(1000)),
            (
                vec![failed("the server sent an event that is too long")],
                false
            )
        );
        // Only where the stream would begin: within one such a line means nothing, as before.
        let stream = format!("{}{{\"error\":\"no\"}}\ndata: [DONE]\n\n", said("a"));
        assert_eq!(pieces(&stream), [text("a"), END]);
    }

    /// The last event may lack the blank line, or its line end too.
    #[test]
    fn a_last_event_counts_where_the_body_ends() {
        let last = r#"data: {"choices":[{"delta":{"content":"b"},"finish_reason":"length"}]}"#;
        for end in ["", "\n", "\r\n"] {
            assert_eq!(
                pieces(&format!("{}{last}{end}", said("a"))),
                [text("a"), text("b"), CUT_SHORT]
            );
        }
        let last = r#"data: {"error":"no memory"}"#;
        assert_eq!(
            pieces(&format!("{}{last}", said("a"))),
            [text("a"), failed("no memory")]
        );
    }

    #[test]
    fn broken_json_is_a_failure() {
        // Deeper than the parser goes, and not too many parts.
        let deep = "[".repeat(1000);
        for data in ["{", "5", "[]", "\"a\"", "null", "[DONE] ]", "{} {}", &deep] {
            let stream = format!("{}data: {data}\n\n{}", said("a"), said("b"));
            assert_eq!(
                read([stream.as_bytes()]),
                (
                    vec![text("a"), failed("the server's answer cannot be read")],
                    false
                ),
                "{}",
                &data[..data.len().min(20)]
            );
        }
        // Text that is not UTF-8, and half of a pair of UTF-16.
        for content in [&b"\xff"[..], b"\\ud83d"] {
            let stream = [b"data: {\"a\":\"", content, b"\"}\n\n"].concat();
            assert_eq!(
                read([&stream[..]]).0,
                [failed("the server's answer cannot be read")]
            );
        }
    }

    #[test]
    fn a_line_too_long_is_refused() {
        let refused = (
            vec![failed("the server sent a line that is too long")],
            false,
        );
        let longest = format!(":{}\n", "a".repeat(LINE_MAX - 2));
        assert_eq!(longest.len(), LINE_MAX);
        assert_eq!(
            read([longest.as_bytes(), b"data: [DONE]\n\n"]).0,
            [Piece::Thinking, END]
        );
        assert_eq!(read([format!("a{longest}").as_bytes()]), refused);
        // It is refused before its end has come, however it comes.
        let endless = vec![b'a'; LINE_MAX + 1];
        assert_eq!(read([&endless[..]]), refused);
        assert_eq!(read(endless.chunks(1000)), refused);
        // A comment without an end, too: it is no sign of life before its end.
        let comment = [b":", &endless[1..]].concat();
        assert_eq!(read(comment.chunks(1000)), refused);

        // An event of many lines has the same limit, also one of empty ones.
        for (line, kept) in [
            (format!("data: {}\n", "a".repeat(999)), 1000),
            ("data:\n".into(), 1),
        ] {
            let event = line.repeat(LINE_MAX / kept + 1);
            assert_eq!(
                read(event.as_bytes().chunks(16 * 1024)),
                (
                    vec![failed("the server sent an event that is too long")],
                    false
                )
            );
        }
    }

    #[test]
    fn an_event_has_its_limit_of_data() {
        // In two lines, as one line cannot hold that much. Joined, they have a line end between them.
        let event = |data: usize| {
            let end = r#""choices":[{"delta":{"content":"a"}}]}"#;
            let pad = "a".repeat(data - end.len() - r#"{"p":"","#.len() - 1);
            let start = format!(r#"{{"p":"{pad}","#);
            assert_eq!(start.len() + 1 + end.len(), data);
            format!("data: {start}\ndata: {end}\n\ndata: [DONE]\n\n")
        };
        assert_eq!(pieces(&event(LINE_MAX - 1)), [text("a"), END]);
        assert_eq!(
            pieces(&event(LINE_MAX)),
            [failed("the server sent an event that is too long")]
        );
    }

    #[test]
    fn a_stream_has_its_limit_of_bytes() {
        const LAST: &[u8] = b"\ndata: [DONE]\n\n";
        let comment = [&b":"[..], &[b'a'; 64 * 1024 - 2], b"\n"].concat();
        let read_all = |bytes: usize| {
            let mut left = bytes - LAST.len();
            let mut writes = Vec::new();
            while left > 0 {
                let n = left.min(comment.len());
                writes.push(&comment[..n]);
                left -= n;
            }
            writes.push(LAST);
            assert_eq!(writes.iter().map(|w| w.len()).sum::<usize>(), bytes);
            read(writes).0.pop()
        };
        assert_eq!(read_all(STREAM_MAX), Some(END));
        assert_eq!(
            read_all(STREAM_MAX + 1),
            Some(failed("the server sent too much"))
        );
    }

    #[test]
    fn an_answer_has_its_limit_of_text() {
        for (bytes, end) in [(ANSWER_MAX - 1, END), (ANSWER_MAX, CUT_SHORT)] {
            let (one, two) = (
                "a".repeat(ANSWER_MAX / 2),
                "a".repeat(bytes - ANSWER_MAX / 2),
            );
            let mut came = pieces(&format!("{}{}data: [DONE]\n\n", said(&one), said(&two)));
            assert_eq!(came.pop(), Some(end), "{bytes}");
            let told: usize = came
                .iter()
                .map(|piece| match piece {
                    Piece::Text(text) => text.len(),
                    other => panic!("{other:?}"),
                })
                .sum();
            assert_eq!(told, bytes);
        }
    }

    /// Small objects take far more memory than the bytes that hold them.
    #[test]
    fn an_event_of_too_many_parts_is_refused() {
        let nested = |depth: usize| format!("{}0{}", "{\"\":".repeat(depth), "}".repeat(depth));
        let refused = (
            vec![failed("the server sent an event with too many parts")],
            false,
        );
        for unit in [nested(1), nested(20), nested(120), "[]".into(), "0".into()] {
            let units = vec![unit.as_str(); LINE_MAX / (unit.len() + 1) - 10].join(",");
            let event = format!("data: {{\"a\":[{units}]}}\n\n");
            assert!(event.len() <= LINE_MAX);
            assert_eq!(read([event.as_bytes()]), refused, "{}", &event[..30]);
            // Also where it is no JSON in the end.
            let event = format!("data: {{\"a\":[{units}\n\n");
            assert_eq!(read([event.as_bytes()]), refused, "{}", &event[..30]);
        }
        // Deep alone is not many.
        let event = format!("data: {}\n\ndata: [DONE]\n\n", nested(120));
        assert_eq!(pieces(&event), [END]);
    }

    #[test]
    fn an_event_has_its_limit_of_parts() {
        // Three objects, two arrays, the comma before `a`, and one comma fewer than numbers.
        let event = |numbers: usize| {
            format!(
                "data: {{\"choices\":[{{\"delta\":{{\"content\":\"a\"}}}}],\"a\":[{}]}}\n\ndata: [DONE]\n\n",
                vec!["0"; numbers].join(",")
            )
        };
        let marks = |numbers: usize| 6 + numbers - 1;
        let most = PARTS_MAX - 5;
        assert_eq!(marks(most), PARTS_MAX);
        assert_eq!(pieces(&event(most)), [text("a"), END]);
        assert_eq!(
            pieces(&event(most + 1)),
            [failed("the server sent an event with too many parts")]
        );
    }

    /// The text of an answer may hold anything, as program code does.
    #[test]
    fn marks_in_a_text_are_no_parts() {
        for code in ["{[,]}", "\\", "\"", "\\\"{,", "\",\"[\\", "\n{\u{1}é,"] {
            // Written with escapes it is up to six times as long.
            let code = code.repeat(LINE_MAX / 32);
            let mut came = pieces(&format!("{}data: [DONE]\n\n", said(&code)));
            assert_eq!(came.pop(), Some(END));
            let joined: String = came
                .into_iter()
                .map(|piece| match piece {
                    Piece::Text(text) => text,
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(joined, code);
        }
        // An escaped quote does not end a string, and an escaped backslash escapes nothing.
        let commas = ",".repeat(PARTS_MAX + 1);
        for event in [
            format!(r#"{{"a":"\"{commas}"}}"#),
            format!(r#"{{"a\\":"{commas}\\"}}"#),
        ] {
            assert_eq!(
                pieces(&format!("data: {event}\n\ndata: [DONE]\n\n")),
                [END],
                "{}",
                &event[..12]
            );
        }
    }

    #[test]
    fn a_byte_order_mark_is_dropped_once() {
        const BOM: &[u8] = "\u{feff}".as_bytes();
        let expected = (vec![Piece::Thinking, text("Zo "), text("é"), END], false);
        // Without the comment that `STREAM` starts with, so that the first event is at stake.
        let events = STREAM.strip_prefix(": keep-alive\n\n").unwrap();
        let stream = [BOM, events.as_bytes()].concat();
        for at in 0..=8 {
            let (one, two) = stream.split_at(at);
            assert_eq!(read([one, two]), expected, "cut at {at}");
        }
        assert_eq!(read(stream.chunks(1)), expected);
        // Before an empty line.
        assert_eq!(read([BOM, b"\r\n", events.as_bytes()]), expected);
        // A second one, or one later on, is a part of a name that is not known.
        let without_first = (vec![text("Zo "), text("é"), END], false);
        assert_eq!(read([BOM, &stream]), without_first);
        assert_eq!(read([b"\n", &stream[..]]), without_first);
    }

    #[test]
    fn a_long_text_comes_in_pieces_that_can_be_sent() {
        // `é` lies across the end of each piece.
        let long = format!("a{}", "é".repeat(PIECE_MAX));
        let mut came = pieces(&format!("{}data: [DONE]\n\n", said(&long)));
        assert_eq!(came.pop(), Some(END));
        assert_eq!(came.len(), 3);
        let mut joined = String::new();
        for piece in came {
            let Piece::Text(text) = piece else {
                panic!("{piece:?}");
            };
            assert!(!text.is_empty() && text.len() <= PIECE_MAX);
            joined.push_str(&text);
        }
        assert_eq!(joined, long);
    }

    #[test]
    fn an_endless_answer_stops_at_its_limit() {
        // Of three bytes, so that a letter lies across the limit.
        let event = said(&"€".repeat(500));
        let mut told = 0;
        let mut last = Vec::new();
        let mut reader = Reader::new(false, |piece| {
            match piece {
                Piece::Text(text) => told += text.len(),
                piece => last.push(piece),
            }
            true
        });
        let events = (0..1000)
            .take_while(|_| reader.write(event.as_bytes()).is_ok())
            .count();
        assert!(reader.write(b"data: [DONE]\n\n").is_err());
        reader.finish();
        assert_eq!(events, ANSWER_MAX / 1500);
        assert_eq!(told, ANSWER_MAX - 1);
        assert_eq!(last, [CUT_SHORT]);

        // One that reaches the limit exactly is cut short too, whatever the server says of it.
        let half = said(&"a".repeat(ANSWER_MAX / 2));
        let (came, taken) = read([half.as_bytes(), half.as_bytes(), b"data: [DONE]\n\n"]);
        assert_eq!((came.last(), taken), (Some(&CUT_SHORT), false));
        assert_eq!(came.iter().filter(|piece| **piece == CUT_SHORT).count(), 1);
    }

    #[test]
    fn endless_thinking_stops_at_the_byte_limit() {
        let thinking = json!({"choices": [{"delta": {"reasoning": "a".repeat(200_000)}}]});
        for event in [
            format!("data: {thinking}\n\n"),
            format!(": {}\n", "a".repeat(200_000)),
        ] {
            let (mut thoughts, mut last) = (0, Vec::new());
            let mut reader = Reader::new(false, |piece| {
                match piece {
                    Piece::Thinking => thoughts += 1,
                    piece => last.push(piece),
                }
                true
            });
            let events = (0..1000)
                .take_while(|_| reader.write(event.as_bytes()).is_ok())
                .count();
            reader.finish();
            assert_eq!(events, STREAM_MAX / event.len());
            assert_eq!(thoughts, events);
            assert_eq!(last, [failed("the server sent too much")]);
        }
    }

    #[test]
    fn a_reader_stops_when_nobody_listens() {
        for stop_at in 1..=4 {
            let mut given = 0;
            let mut reader = Reader::new(false, |_| {
                given += 1;
                given < stop_at
            });
            assert!(reader.write(STREAM.as_bytes()).is_err());
            assert!(reader.write(STREAM.as_bytes()).is_err());
            reader.finish();
            assert_eq!(given, stop_at);
        }
    }

    /// A server that sends its answer in pieces, whatever it is asked.
    struct Server {
        answer: VecDeque<String>,
        /// Whether it closes the connection then. Who waits for more of one that does not would
        /// wait for ever, which fails the test.
        closes: bool,
    }

    impl Read for Server {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.answer.pop_front() {
                Some(piece) => {
                    buf[..piece.len()].copy_from_slice(piece.as_bytes());
                    Ok(piece.len())
                }
                None if self.closes => Ok(0),
                None => panic!("waits for a server that says nothing more"),
            }
        }
    }

    impl Write for Server {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The reader as the output of a real `post`: a failed write ends it, and is not tried again. So
    /// a server that never closes its connection cannot hold the caller once the answer has ended.
    #[test]
    fn a_post_ends_when_the_reader_does() {
        let ask = |stream: &str, closes: bool, listens: bool| {
            // Each event comes by itself.
            let mut answer = VecDeque::from(["HTTP/1.1 200 OK\r\n\r\n".to_string()]);
            answer.extend(stream.split_inclusive("\n\n").map(str::to_owned));
            let mut server = Server { answer, closes };
            let mut came = Vec::new();
            let mut reader = Reader::new(false, |piece| {
                came.push(piece);
                listens
            });
            let sent = Post {
                agent: "test",
                content_type: "application/json",
                accept: "text/event-stream",
                body: b"{}",
            };
            let url = Url::parse("http://localhost/v1").unwrap();
            let result = post(&mut server, &url, &sent, &mut reader);
            if result.is_ok() {
                reader.finish();
            }
            (result, came)
        };
        let whole = [
            Piece::Thinking,
            Piece::Thinking,
            text("Zo "),
            text("é"),
            END,
        ];
        let without_done = STREAM.strip_suffix("data: [DONE]\n\n").unwrap();
        let only_done = format!("{}data: [DONE]\n\n", said("a"));
        for (stream, listens, told) in [
            (STREAM, true, &whole[..]),
            (without_done, true, &whole),
            (&only_done, true, &[text("a"), END]),
            (STREAM, false, &whole[..1]),
            (
                "data: {\"error\":\"no memory\"}\n\n",
                true,
                &[failed("no memory")],
            ),
        ] {
            let (result, came) = ask(stream, false, listens);
            assert!(matches!(result, Err(Failure::Output(_))), "{result:?}");
            assert_eq!(came, told);
        }

        // The body ended and the answer had not: only here is `finish` needed.
        let (result, came) = ask(&said("a"), true, true);
        assert_eq!(result.unwrap().bytes, said("a").len() as u64);
        assert_eq!(came, [text("a"), failed("the answer ended early")]);
    }

    /// Damaged streams never panic. Whatever is given can be sent, and there is one last piece.
    #[test]
    fn damaged_streams_are_only_refused() {
        // xorshift64*: deterministic, so a failure reproduces.
        let mut seed = 4001u64;
        let mut random = |n: usize| {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) % n as u64) as usize
        };
        let mut buf = vec![0; 32 * 1024];
        for _ in 0..20_000 {
            let mut stream = STREAM.as_bytes().to_vec();
            for _ in 0..1 + random(6) {
                if stream.is_empty() {
                    break;
                }
                let at = random(stream.len());
                match random(4) {
                    0 => stream[at] = random(256) as u8,
                    1 => stream[at] = b"\n\r:{}[]\",\\"[random(10)],
                    2 => drop(stream.remove(at)),
                    _ => stream.truncate(at + 1),
                }
            }
            let (came, _) = read(stream.chunks(1 + random(40)));
            for piece in &came {
                piece.encode(&mut buf).expect("every piece can be sent");
            }
            let last = |p: &Piece| matches!(p, Piece::End { .. } | Piece::Failed(_));
            assert_eq!(came.iter().position(last), Some(came.len() - 1));
        }
    }

    fn call(number: u16, name: &str, arguments: &str) -> Call {
        Call {
            number,
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    /// The bytes that went out before there were tools.
    #[test]
    fn without_tools_the_request_is_the_same_bytes() {
        let asked = turns(&[
            (Role::System, "be short"),
            (Role::User, "one"),
            (Role::Assistant, "1"),
            (Role::User, "tw\"o"),
        ]);
        let body = request("q", &Settings::default(), &asked);
        assert_eq!(
            String::from_utf8(body).unwrap(),
            concat!(
                r#"{"max_tokens":8192,"messages":[{"content":"be short","role":"system"},"#,
                r#"{"content":"one","role":"user"},{"content":"1","role":"assistant"},"#,
                r#"{"content":"tw\"o","role":"user"}],"model":"q","stream":true}"#,
            )
        );
    }

    #[test]
    fn tools_calls_and_results_as_a_server_wants_them() {
        let schema = r#"{"type": "object", "properties": {"window": {"type": "string"}}, "required": ["window"]}"#;
        let tool = |name: &str, text: &str, schema: &str| Tool {
            name: name.into(),
            text: text.into(),
            schema: schema.into(),
        };
        let mut asked = turns(&[(Role::User, "hi"), (Role::Assistant, "")]);
        asked.tools = vec![
            tool("windows", "Lists \"all\".", "{}"),
            tool("look", "é", schema),
        ];
        asked.entries.extend([
            Entry::Calls(vec![
                call(3, "windows", "{}"),
                call(4, "look", r#"{"window":"@abc1"}"#),
            ]),
            Entry::Result(3, "5 \"windows\"".into()),
            Entry::Result(4, "Orders".into()),
            Entry::Said(Role::Assistant, "One more.".into()),
            Entry::Calls(vec![call(5, "windows", "")]),
            Entry::Result(5, String::new()),
        ]);
        let settings = Settings {
            top_k: Some(20),
            ..Settings::default()
        };
        let text = String::from_utf8(request("q", &settings, &asked)).unwrap();
        let body: Value = serde_json::from_str(&text).unwrap();
        let made = |id: &str, name: &str, arguments: &str| json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments}});
        assert_eq!(
            body,
            json!({
                "model": "q",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "", "tool_calls": [
                        made("c3", "windows", "{}"),
                        made("c4", "look", "{\"window\":\"@abc1\"}"),
                    ]},
                    {"role": "tool", "tool_call_id": "c3", "content": "5 \"windows\""},
                    {"role": "tool", "tool_call_id": "c4", "content": "Orders"},
                    {"role": "assistant", "content": "One more.", "tool_calls": [
                        made("c5", "windows", ""),
                    ]},
                    {"role": "tool", "tool_call_id": "c5", "content": ""},
                ],
                "stream": true,
                "max_tokens": 8192,
                "top_k": 20,
                "tools": [
                    {"type": "function", "function": {
                        "name": "windows", "description": "Lists \"all\".", "parameters": {},
                    }},
                    {"type": "function", "function": {
                        "name": "look", "description": "é",
                        "parameters": serde_json::from_str::<Value>(schema).unwrap(),
                    }},
                ],
            })
        );
        // A model reads the arguments in the order that the client gave them.
        assert!(
            text.contains(&format!("\"parameters\":{schema}}}")),
            "{text}"
        );

        // The next question of the same loop begins with the same bytes, up to where its messages go on.
        let (before, _) = text.split_once("],\"model\"").unwrap();
        asked.entries.push(Entry::Said(Role::User, "more".into()));
        let longer = String::from_utf8(request("q", &settings, &asked)).unwrap();
        assert!(longer.starts_with(before));
    }

    #[test]
    fn a_schema_is_one_object() {
        for good in ["{}", " {\"a\":[1,{}]}\n"] {
            assert!(is_schema(good), "{good}");
        }
        let many = format!("{{\"a\":[{}0]}}", "0,".repeat(PARTS_MAX));
        for bad in ["", "[]", "5", "null", "{", "{}{}", "{},", "\"{}\"", &many] {
            assert!(!is_schema(bad), "{bad:.20}");
        }
    }

    /// An event with these pieces of calls.
    fn parts(calls: Value) -> String {
        let event = json!({"choices": [{"delta": {"content": null, "tool_calls": calls}}]});
        format!("data: {event}\n\n")
    }

    /// An event that ends the answer for `reason`.
    fn finish(reason: &str) -> String {
        let event = json!({"choices": [{"delta": {}, "finish_reason": reason}]});
        format!("data: {event}\n\n")
    }

    /// What a client that offered tools gets of `stream`, without the signs of life.
    fn called(stream: &str) -> Vec<Piece> {
        let (mut came, _) = read_as(true, [stream.as_bytes()]);
        came.retain(|piece| *piece != Piece::Thinking);
        came
    }

    #[test]
    fn fragments_become_one_call() {
        let stream = [
            said("I look."),
            parts(
                json!([{"index": 0, "id": "x", "type": "function", "function": {"name": "look", "arguments": ""}}]),
            ),
            parts(json!([{"index": 0, "function": {"arguments": "{\"win"}}])),
            // The second call begins in the middle of the first, and after it.
            parts(json!([{"index": 4, "id": "y", "function": {"name": "windows"}}])),
            parts(json!([
                {"index": 0, "function": {"name": null, "arguments": "dow\":"}},
                {"index": 4, "function": {"arguments": "{}"}},
            ])),
            said(" And more."),
            parts(json!([{"index": 0, "function": {"arguments": "\"é\"}"}}])),
        ]
        .concat();
        let whole = [
            text("I look."),
            text(" And more."),
            Piece::Call(call(1, "look", "{\"window\":\"é\"}")),
            Piece::Call(call(2, "windows", "{}")),
            END,
        ];
        for end in [
            finish("tool_calls"),
            finish("stop"),
            "data: [DONE]\n\n".into(),
        ] {
            let stream = [stream.as_str(), &end].concat();
            assert_eq!(called(&stream), whole);
            // Wherever the connection cuts it.
            let (came, _) = read_as(true, stream.as_bytes().chunks(1));
            let calls = came.into_iter().filter(|piece| *piece != Piece::Thinking);
            assert_eq!(calls.collect::<Vec<_>>(), whole);
        }
        // Each piece of a call says that the model is at work: a long one has no text.
        let (came, _) = read_as(true, [stream.as_bytes()]);
        let signs = came.iter().filter(|piece| **piece == Piece::Thinking);
        assert_eq!(signs.count(), 6);
        // By the index, and not by which came first.
        let turned = [
            parts(json!([{"index": 1, "function": {"name": "b", "arguments": "{}"}}])),
            parts(json!([{"index": 0, "function": {"name": "a", "arguments": "{}"}}])),
            finish("tool_calls"),
        ];
        let turned = called(&turned.concat());
        assert_eq!(
            turned[..2],
            [
                Piece::Call(call(1, "a", "{}")),
                Piece::Call(call(2, "b", "{}"))
            ]
        );
        // None and null are no call.
        for none in [json!([]), json!(null)] {
            let stream = [parts(none), said("a"), finish("stop")].concat();
            let (came, _) = read_as(true, [stream.as_bytes()]);
            assert_eq!(came, [text("a"), END]);
        }
    }

    /// Who offered no tools gets what came before there were any.
    #[test]
    fn without_tools_a_call_is_nothing() {
        let stream = [
            said("a"),
            parts(json!([{"index": 0, "function": {"name": "look", "arguments": "{}"}}])),
            parts(json!("no call")),
            finish("tool_calls"),
        ];
        assert_eq!(pieces(&stream.concat()), [text("a"), END]);
    }

    fn half_a_call() -> String {
        parts(json!([{"index": 0, "function": {"name": "look", "arguments": "{\"w"}}]))
    }

    #[test]
    fn an_error_in_the_stream_with_tools_is_a_broken_call() {
        for error in [
            json!("Generation ended with an incomplete tool call."),
            json!({"message": "no memory"}),
            json!({"code": 5}),
            json!(true),
        ] {
            let event = format!("data: {}\n\n", json!({"error": error}));
            for (before, given) in [
                (String::new(), vec![]),
                (said("a"), vec![text("a")]),
                (half_a_call(), vec![]),
            ] {
                let stream = [before.as_str(), &event, &said("late")].concat();
                let expected = [given, vec![Piece::BrokenCall, END]].concat();
                assert_eq!(called(&stream), expected, "{error}");
            }
        }
        // No error, as without tools.
        let none = "data: {\"error\":false,\"choices\":[]}\n\n";
        assert_eq!(called(&[none, &finish("stop")].concat()), [END]);
        // Nor is it a call if there never was a stream, or the server's filter stopped the model.
        assert_eq!(called("{\"error\":\"no memory\"}"), [failed("no memory")]);
        assert_eq!(called(&finish("content_filter")), [failed(FILTERED)]);
    }

    #[test]
    fn the_same_error_without_tools_is_a_failure() {
        let words = "Generation ended with an incomplete tool call.";
        let event = format!("data: {}\n\n", json!({"error": words}));
        let stream = [said("a"), half_a_call(), event].concat();
        assert_eq!(pieces(&stream), [text("a"), failed(words)]);
    }

    #[test]
    fn a_call_that_is_too_long_is_broken() {
        let one = |name: &str, arguments: &str| {
            let half = arguments.len() / 2;
            [
                parts(
                    json!([{"index": 0, "function": {"name": name, "arguments": arguments[..half]}}]),
                ),
                parts(json!([{"index": 0, "function": {"arguments": arguments[half..]}}])),
                finish("tool_calls"),
            ]
            .concat()
        };
        let (name, long) = ("n".repeat(TOOL_NAME_MAX), "a".repeat(ARGUMENTS_MAX));
        assert_eq!(
            called(&one(&name, &long)),
            [Piece::Call(call(1, &name, &long)), END]
        );
        let broken = [Piece::BrokenCall, END];
        assert_eq!(called(&one(&(name.clone() + "n"), "{}")), broken);
        assert_eq!(called(&one(&name, &(long + "a"))), broken);
        let many = |calls: usize| {
            let part = |i| json!({"index": i, "function": {"name": "n", "arguments": "{}"}});
            let all: Vec<_> = (0..calls).map(part).collect();
            called(&[parts(all.into()), finish("tool_calls")].concat())
        };
        assert_eq!(many(CALLS_MAX).len(), CALLS_MAX + 1);
        assert_eq!(many(CALLS_MAX + 1), broken);
        // It is over there: a server that goes on for ever is not listened to.
        let endless =
            parts(json!([{"index": 0, "function": {"name": "n", "arguments": "a".repeat(1000)}}]));
        let mut writes = 0;
        let mut last = Vec::new();
        let mut reader = Reader::new(true, |piece| {
            if piece != Piece::Thinking {
                last.push(piece);
            }
            true
        });
        while writes < 100 && reader.write(endless.as_bytes()).is_ok() {
            writes += 1;
        }
        reader.finish();
        assert_eq!((writes, last), (4, broken.to_vec()));
    }

    /// Nothing is guessed: what is no call, or half of one, is broken, and the whole ones beside it
    /// are not given.
    #[test]
    fn half_a_call_is_broken() {
        let whole = parts(json!([{"index": 0, "function": {"name": "a", "arguments": "{}"}}]));
        let broken = [Piece::BrokenCall, END];
        for part in [
            json!([{"index": 1, "function": {"arguments": "{}"}}]),
            json!([{"index": 1, "function": {"name": "", "arguments": "{}"}}]),
            json!([{"index": 1}]),
            json!([{"function": {"name": "a", "arguments": "{}"}}]),
            json!([{"index": -1, "function": {"name": "a"}}]),
            json!([{"index": 1, "function": {"name": 5}}]),
            json!([{"index": 1, "function": {"name": "a", "arguments": {"window": "b"}}}]),
            json!(["a"]),
            json!("a"),
            json!({"index": 1}),
        ] {
            let stream = [whole.as_str(), &parts(part.clone()), &finish("tool_calls")].concat();
            assert_eq!(called(&stream), broken, "{part}");
        }
        // The body ends in the middle: after an event, and within one.
        assert_eq!(called(&half_a_call()), broken);
        let cut = [half_a_call(), "data: {\"choices\":[{\"del".into()].concat();
        assert_eq!(called(&cut), broken);
        // Without a call that is an answer that ended early, as before.
        assert_eq!(called(&said("a")), [text("a"), failed(EARLY)]);
        // The model came to its limit, perhaps within the call.
        assert_eq!(
            called(&[half_a_call(), finish("length")].concat()),
            [Piece::BrokenCall, CUT_SHORT]
        );
        assert_eq!(called(&finish("length")), [CUT_SHORT]);
    }

    /// As [`damaged_streams_are_only_refused`], with a call in the stream.
    #[test]
    fn damaged_calls_are_only_refused() {
        let mut seed = 4002u64;
        let mut random = |n: usize| {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) % n as u64) as usize
        };
        let whole = [
            &said("a"),
            &half_a_call(),
            &half_a_call(),
            &finish("tool_calls"),
        ]
        .map(String::as_str)
        .concat();
        let mut buf = vec![0; 32 * 1024];
        let (mut calls, mut broken) = (0, 0);
        for _ in 0..20_000 {
            let mut stream = whole.as_bytes().to_vec();
            for _ in 0..1 + random(3) {
                let at = random(stream.len());
                match random(3) {
                    0 => stream[at] = random(256) as u8,
                    1 => stream[at] = b"\n:{}[]\",0"[random(9)],
                    _ => drop(stream.remove(at)),
                }
            }
            let (came, _) = read_as(true, [&stream[..]]);
            for piece in &came {
                piece.encode(&mut buf).expect("every piece can be sent");
            }
            let last = |p: &Piece| matches!(p, Piece::End { .. } | Piece::Failed(_));
            assert_eq!(came.iter().position(last), Some(came.len() - 1));
            calls += usize::from(came.iter().any(|p| matches!(p, Piece::Call(_))));
            broken += usize::from(came.contains(&Piece::BrokenCall));
        }
        assert!(calls > 100 && broken > 100, "{calls} {broken}");
    }

    #[test]
    fn debug_shows_no_words_of_a_question() {
        let mut asked = turns(&[(Role::User, "SECRET")]);
        asked.entries.extend([
            Entry::Calls(vec![call(1, "SECRET", "SECRET")]),
            Entry::Result(1, "SECRET".into()),
        ]);
        let shown = format!("{asked:?}");
        assert!(
            shown.contains("Result") && !shown.contains("SECRET"),
            "{shown}"
        );
    }
}
