//! A worker: the thread that puts one question to a model's server, and reads the answer into the
//! [`Pipe`]. It may wait at every step, which the service's loop may not.
//!
//! **What a client is told.** A client knows a model by its place. So what went wrong is told as
//! `cannot reach My Mac: Connection refused`: with the place, in our own words or the server's. The
//! words of `sumi_http`'s `connect` start with the URL instead, so [`Sockets`] keeps words of its
//! own. **Nothing here logs.**

use std::io;
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rustls::ClientConfig;
use sumi_http::connect::{self, Connection, Network};
use sumi_http::{Failure, Post, Response, Secure, Url};
use sumi_proto::llm::Piece;

use crate::chat::{self, ModelList, Reader};
use crate::models::Entry;
use crate::pipe::{Pipe, Put};
use crate::questions::{SILENCE, Work, failed};

/// How long one address may take to connect, and then each wait of the TLS handshake. Finding the
/// addresses of a name has a limit of its own in `std`, 12 s.
const CONNECT: Duration = Duration::from_secs(10);

/// What `llmd` calls itself to a server.
const AGENT: &str = concat!("sumi-llmd/", env!("CARGO_PKG_VERSION"));

/// Does `work`. `wake` tells the loop that the pipe has a piece, and must not lose that. `ended` is
/// called once, at the end, with the answer's last piece. After a cancel there may be one or none,
/// and it is for nobody. The connection is closed by then.
pub fn run(work: Work, wake: impl Fn(), ended: impl FnOnce(Option<Piece>)) {
    let pipe = work.pipe.clone();
    let last = answer(work, &wake);
    // It has a clone of the socket, which keeps the connection open.
    drop(pipe.take_break());
    ended(last);
}

/// Asks, and puts the answer in the pipe up to its last piece, which it returns. After a cancel that
/// is none, or how it failed.
fn answer(work: Work, wake: &impl Fn()) -> Option<Piece> {
    let Work {
        entry,
        asked,
        pipe,
        told,
        ..
    } = work;
    let mut network = Sockets::new(&entry, &pipe);
    if entry.address.secure()
        && let Err(why) = network.trust(None)
    {
        return Some(went_wrong(&entry, &why));
    }
    let model = match &entry.model {
        Some(model) => model.clone(),
        None => match only_model(&mut network) {
            Ok(model) => model,
            Err(last) => return Some(last),
        },
    };
    let mut body = chat::request(&model, &entry.settings, &asked);
    let tools = asked.offers_tools();
    // The body has it all again, and stays as long as the answer comes.
    drop(asked);
    body.shrink_to_fit();
    let mut server = match reach(&mut network, &entry.address) {
        Ok(server) => server,
        Err(last) => return Some(last),
    };

    let mut last = None;
    let mut reader = Reader::new(tools, |piece| {
        match &piece {
            Piece::End { .. } | Piece::Failed(_) => {
                last = Some(piece);
                return false;
            }
            Piece::Text(text) => {
                told.fetch_add(text.len(), Ordering::Relaxed);
            }
            Piece::Call(call) => {
                told.fetch_add(call.name.len() + call.arguments.len(), Ordering::Relaxed);
            }
            Piece::Thinking | Piece::BrokenCall => {}
        }
        let put = pipe.put(piece);
        if put == Put::Wake {
            wake();
        }
        put != Put::Refused
    });
    let post = Post {
        agent: AGENT,
        content_type: "application/json",
        accept: "text/event-stream",
        body: &body,
    };
    match sumi_http::post(&mut server, &entry.address, &post, &mut reader) {
        // The reader has had the last piece, or nobody wants more.
        Err(Failure::Output(_)) => {}
        Ok(response) if (200..300).contains(&response.status) => reader.finish(),
        Ok(response) => return Some(refused(&entry, &response)),
        Err(Failure::Failed(why) | Failure::CutShort(why)) => {
            return Some(went_wrong(&entry, &why));
        }
    }
    match last {
        Some(Piece::Failed(why)) => Some(went_wrong(&entry, &why)),
        last => last,
    }
}

/// A connection to `url`, one of the entry's two, ready for a request. The error is the answer's last
/// piece, which nobody reads after a cancel.
fn reach<'a>(network: &mut Sockets<'a>, url: &Url) -> Result<Connection<Sockets<'a>>, Piece> {
    let Ok(server) = connect::connect(network, url, CONNECT) else {
        return Err(failed(&network.why));
    };
    match network.connected() {
        Ok(()) => Ok(server),
        Err(e) => Err(went_wrong(network.entry, &connect::why(&e))),
    }
}

/// Asks the server what it calls its only model, on a connection of its own. That is closed again
/// when this returns, and nothing of the question was sent on it. The error is as [`reach`]'s.
///
/// A cancel that breaks the connection can look like the end of the list. [`reach`] sees it before
/// the question is sent.
fn only_model(network: &mut Sockets) -> Result<String, Piece> {
    let entry = network.entry;
    let mut server = reach(network, &entry.list)?;
    let mut list = ModelList::default();
    let accept = "application/json";
    let got = sumi_http::get_as(&mut server, &entry.list, AGENT, accept, &mut list);
    drop(server);
    // It has a clone of the socket, which keeps the connection open.
    drop(network.pipe.take_break());

    let why = match got {
        Ok(response) if (200..300).contains(&response.status) => match list.only() {
            Ok(model) => return Ok(model),
            Err(why) => why.into(),
        },
        Ok(Response { status, reason, .. }) => {
            format!("asked for its models, it answered {status} {reason}")
        }
        Err(Failure::Output(_)) => chat::LIST_TOO_LONG.into(),
        Err(Failure::Failed(why) | Failure::CutShort(why)) => {
            format!("asked for its models: {why}")
        }
    };
    Err(went_wrong(entry, &why))
}

/// The last piece when the server gives no answer but another status.
fn refused(entry: &Entry, response: &Response) -> Piece {
    let Response { status, reason, .. } = response;
    failed(&format!("{} answered {status} {reason}", entry.place))
}

/// The last piece when something failed: `why`, which may be a server's words.
fn went_wrong(entry: &Entry, why: &str) -> Piece {
    failed(&format!("{}: {why}", entry.place))
}

/// The network, for one answer. It looks for a cancel before and after every step.
struct Sockets<'a> {
    entry: &'a Entry,
    pipe: &'a Pipe,
    /// Whom to trust, once that is known.
    trusted: Option<Arc<ClientConfig>>,
    /// The connection, for its time limits: TLS hides it.
    socket: Option<TcpStream>,
    /// Why there is no connection, for the client.
    why: String,
}

impl<'a> Sockets<'a> {
    fn new(entry: &'a Entry, pipe: &'a Pipe) -> Self {
        Sockets {
            entry,
            pipe,
            trusted: None,
            socket: None,
            why: String::new(),
        }
    }

    /// An error once the answer was cancelled. Nobody reads its words.
    fn go_on(&self) -> io::Result<()> {
        if self.pipe.cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        Ok(())
    }

    fn cannot_reach(&mut self, why: &str) {
        self.why = format!("cannot reach {}: {why}", self.entry.place);
    }

    fn open(&mut self, to: SocketAddrV4, limit: Duration) -> io::Result<TcpStream> {
        let stream = TcpStream::connect_timeout(&to.into(), limit)?;
        stream.set_read_timeout(Some(limit))?;
        stream.set_write_timeout(Some(limit))?;
        self.socket = Some(stream.try_clone()?);
        let breaks = stream.try_clone()?;
        self.pipe.connected(Box::new(move || {
            // An error means that it is broken already.
            let _ = breaks.shutdown(Shutdown::Both);
        }));
        Ok(stream)
    }

    /// The connection is ready for its request, unless the answer was cancelled. A model may now
    /// think for long. The loop counts the server's silence by its pieces, and this is only for a
    /// server of which no byte comes.
    fn connected(&mut self) -> io::Result<()> {
        // Dropped here, so that the connection can close.
        if let Some(socket) = self.socket.take() {
            socket.set_read_timeout(Some(SILENCE))?;
            socket.set_write_timeout(Some(SILENCE))?;
        }
        // A cancel comes a moment before the helper breaks the connection. A question that is sent
        // in between would still reach the server.
        self.go_on()
    }
}

impl Network for Sockets<'_> {
    type Stream = TcpStream;
    type Secure = Secure<TcpStream>;

    fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>> {
        self.go_on()?;
        let found = connect::resolve(name);
        match &found {
            Ok(addrs) if !addrs.is_empty() => {}
            Err(e)
                if !matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                self.cannot_reach("Host name lookup failure");
            }
            _ => self.cannot_reach("Unknown host"),
        }
        found
    }

    fn connect(&mut self, to: SocketAddrV4, limit: Duration) -> io::Result<TcpStream> {
        self.go_on()?;
        let stream = self.open(to, limit);
        if let Err(e) = &stream {
            self.cannot_reach(&connect::why(e));
        }
        self.go_on()?;
        stream
    }

    fn trust(&mut self, _: Option<&Path>) -> Result<(), String> {
        self.trusted = Some(sumi_tls::client_config().map_err(|e| e.to_string())?);
        Ok(())
    }

    fn secure(&mut self, stream: TcpStream, host: &str) -> Result<Self::Secure, String> {
        let trusted = self.trusted.clone().ok_or("nobody is trusted")?;
        sumi_http::secure(stream, trusted, host).inspect_err(|why| {
            self.why = format!("{}: {why}", self.entry.place);
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;
    use std::time::Instant;

    use sumi_proto::llm::{Call, Role, Tool, WHY_MAX};

    use super::*;
    use crate::chat::Asked;
    use crate::models::{Found, List};

    /// Long enough for any machine: only a failure takes it.
    const LONG: Duration = Duration::from_secs(10);
    const OK: &str = "HTTP/1.1 200 OK\r\n\r\n";

    fn work(address: &str) -> Work {
        work_for(address, "model = \"m\"\n")
    }

    /// A question to an entry that does not name its model.
    fn unnamed(address: &str) -> Work {
        work_for(address, "")
    }

    fn work_for(address: &str, model: &str) -> Work {
        let listed = format!(
            "[model.mac]\nkind = \"chat-completions\"\naddress = \"{address}\"\n{model}\
             place = \"My Mac\"\nplain_http = true\n"
        );
        let list = List::parse(&listed).unwrap();
        let Found::Good(entry) = list.find("mac") else {
            panic!("{listed}");
        };
        Work {
            conn: 1,
            entry: entry.clone(),
            asked: Asked {
                tools: Vec::new(),
                entries: vec![chat::Entry::Said(Role::User, "hi".into())],
            },
            pipe: Arc::new(Pipe::default()),
            told: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// A server for one connection, as [`servers`].
    fn server(answer: &str) -> (String, Receiver<String>) {
        let (address, got, _) = servers(&[answer]);
        (address, got)
    }

    /// A server that sends each connection the next of `answers`, and then waits for the other end.
    /// With `Connection: close` in an answer it ends its own side first. What it was sent comes
    /// when the other end has closed, and before that no other connection is served. The listener
    /// is for [`asked_no_more`].
    fn servers(answers: &[&str]) -> (String, Receiver<String>, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let more = listener.try_clone().unwrap();
        let address = format!(
            "http://localhost:{}/v1",
            listener.local_addr().unwrap().port()
        );
        let answers: Vec<String> = answers.iter().map(|&answer| answer.into()).collect();
        let (closed, got) = channel();
        thread::spawn(move || {
            for answer in answers {
                let (mut client, _) = listener.accept().unwrap();
                let mut sent = Vec::new();
                let mut buf = [0; 4096];
                while !sent.ends_with(b"}")
                    && !(sent.starts_with(b"GET ") && sent.ends_with(b"\r\n\r\n"))
                {
                    match client.read(&mut buf) {
                        Ok(n) if n > 0 => sent.extend(&buf[..n]),
                        // It was broken off before all of the question had come.
                        _ => break,
                    }
                }
                let _ = client.write_all(answer.as_bytes());
                if answer.contains("Connection: close\r\n") {
                    let _ = client.shutdown(Shutdown::Write);
                }
                // The end, or an error if the other end left with something unread.
                while client.read(&mut buf).is_ok_and(|n| n > 0) {}
                let _ = closed.send(String::from_utf8(sent).unwrap());
            }
        });
        (address, got, more)
    }

    /// Nobody has connected but for what the server's answers were for, all of which it sent.
    fn asked_no_more(listener: &TcpListener) {
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    }

    /// Runs `work`; what comes is its last piece. It has a thread of its own, since one that waits
    /// for a server's answer in vain would hold the test for minutes.
    fn started(work: Work) -> Receiver<Option<Piece>> {
        let (ended, end) = channel();
        thread::spawn(move || run(work, || {}, |last| drop(ended.send(last))));
        end
    }

    /// The last piece of `work`.
    fn last(work: Work) -> Option<Piece> {
        let end = started(work).recv_timeout(LONG);
        end.expect("a worker tells its end")
    }

    /// How to break the worker's connection, once it has one.
    fn connected(pipe: &Pipe) -> Box<dyn FnOnce() + Send> {
        let until = Instant::now() + LONG;
        loop {
            if let Some(breaks) = pipe.take_break() {
                return breaks;
            }
            assert!(Instant::now() < until, "it does not connect");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// What a client is told when a server answers with `answer`.
    fn told(answer: &str) -> String {
        let (address, _got) = server(answer);
        match last(work(&address)) {
            Some(Piece::Failed(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_answer_comes_through() {
        let (address, got) = server(&format!(
            "{OK}data: {{\"choices\":[{{\"delta\":{{\"content\":\"Zo \"}}}}]}}\n\n\
             data: {{\"choices\":[{{\"delta\":{{\"content\":\"é\"}},\"finish_reason\":\"stop\"}}]}}\n\n"
        ));
        let work = work(&address);
        let (pipe, told) = (work.pipe.clone(), work.told.clone());
        let wakes = AtomicUsize::new(0);
        let mut last = None;
        let wake = || {
            wakes.fetch_add(1, Ordering::Relaxed);
        };
        // The server never closes the connection, so the worker did when it tells its end.
        run(work, wake, |piece| {
            last = piece;
            got.recv_timeout(LONG).unwrap();
        });
        assert_eq!(last, Some(Piece::End { cut_short: false }));
        // The last piece is not in the pipe: that is for the loop.
        assert_eq!(pipe.take(), Some(Piece::Text("Zo é".into())));
        assert_eq!(pipe.take(), None);
        assert_eq!(wakes.into_inner(), 1);
        assert_eq!(told.load(Ordering::Relaxed), "Zo é".len());
        assert!(pipe.take_break().is_none());
    }

    #[test]
    fn the_question_is_sent() {
        let (address, got) = server(&format!("{OK}data: [DONE]\n\n"));
        assert_eq!(last(work(&address)), Some(Piece::End { cut_short: false }));
        let sent = got.recv_timeout(LONG).unwrap();
        assert!(sent.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
        for part in [
            "\r\nUser-Agent: sumi-llmd/0.1.0\r\n",
            "\r\nContent-Type: application/json\r\n",
            "\r\nAccept: text/event-stream\r\n",
            r#"{"content":"hi","role":"user"}"#,
        ] {
            assert!(sent.contains(part), "{part}: {sent}");
        }
    }

    /// A call comes through the pipe, for who offered a tool. For who did not it is no part of the
    /// answer, and an error of the server's is one.
    #[test]
    fn a_call_goes_to_who_offered_tools() {
        const CALL: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"a\",\"tool_calls\":[{\"index\":0,\
                            \"function\":{\"name\":\"look\",\"arguments\":\"{}\"}}]}}]}\n\n";
        const DONE: &str = "data: [DONE]\n\n";
        const ERROR: &str = "data: {\"error\":\"SECRET\"}\n\n";
        let end = || Some(Piece::End { cut_short: false });
        let failure = || Some(Piece::Failed("My Mac: SECRET".into()));
        let call = Piece::Call(Call {
            number: 1,
            name: "look".into(),
            arguments: "{}".into(),
        });
        for (tools, then, given, last, bytes) in [
            (true, DONE, Some(call), end(), 7),
            (true, ERROR, Some(Piece::BrokenCall), end(), 1),
            (false, DONE, None, end(), 1),
            (false, ERROR, None, failure(), 1),
        ] {
            let (address, _got) = server(&format!("{OK}{CALL}{then}"));
            let mut work = work(&address);
            if tools {
                work.asked.tools.push(Tool {
                    name: "look".into(),
                    text: "Looks.".into(),
                    schema: "{}".into(),
                });
            }
            let (pipe, told) = (work.pipe.clone(), work.told.clone());
            assert_eq!(self::last(work), last, "{tools} {then}");
            let mut came: Vec<_> = std::iter::from_fn(|| pipe.take()).collect();
            came.retain(|piece| *piece != Piece::Thinking);
            let text = Piece::Text("a".into());
            assert_eq!(
                came,
                [Some(text), given]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
            );
            // The size for the log has the call too.
            assert_eq!(told.load(Ordering::Relaxed), bytes);
        }
    }

    /// Each setting of the entry is in the question, and nothing of one that the entry does not have.
    #[test]
    fn the_settings_of_the_entry_are_sent() {
        const NONE: &str = r#"{"max_tokens":8192,"messages":[{"content":"hi","role":"user"}],"model":"m","stream":true}"#;
        const ALL: &str = r#"{"max_tokens":8192,"messages":[{"content":"hi","role":"user"}],"model":"m","reasoning_effort":"low","stream":true,"temperature":0.8,"top_k":20,"top_p":0.95}"#;
        let all = "effort = \"low\"\ntemperature = 0.80\ntop_p = 0.95\ntop_k = 20\n";
        for (more, body) in [("", NONE), (all, ALL)] {
            let (address, got) = server(&format!("{OK}data: [DONE]\n\n"));
            let work = work_for(&address, &format!("model = \"m\"\n{more}"));
            assert_eq!(last(work), Some(Piece::End { cut_short: false }));
            let sent = got.recv_timeout(LONG).unwrap();
            assert_eq!(sent.split_once("\r\n\r\n").unwrap().1, body);
        }
    }

    #[test]
    fn a_failure_names_the_place() {
        for (answer, why) in [
            (
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
                "My Mac answered 404 Not Found",
            ),
            (
                "HTTP/1.1 500\r\nContent-Length: 0\r\n\r\n",
                "My Mac answered 500",
            ),
            // A question goes to no other server.
            (
                "HTTP/1.1 302 See LOCALHOST\r\nLocation: http://127.0.0.1:1/\r\n\r\n",
                "My Mac answered 302 See LOCALHOST",
            ),
            (
                "HTTP/1.1 200 OK\r\n\r\ndata: {\"error\":{\"message\":\"no m on localhost at 127.0.0.1\"}}\n\n",
                "My Mac: no m on localhost at 127.0.0.1",
            ),
            (
                "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\ndata: 1",
                "My Mac: the answer ended early",
            ),
            // A model that stopped, in words of `llmd` that do not say that nobody was reached.
            (
                "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"a\"},\
                 \"finish_reason\":\"content_filter\",\"stop_reason\":\"SECRET\"}]}\n\n",
                "My Mac: the server's filter stopped the answer",
            ),
            (
                "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"finish_reason\":\"error\"}]}\n\n",
                "My Mac: the server reported an error",
            ),
            (
                "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"finish_reason\":\"abort\"}]}\n\n",
                "My Mac: the answer ended early",
            ),
            // An error with the status 200, and no stream.
            (
                "HTTP/1.1 200 OK\r\nContent-Length: 30\r\n\r\n{\"error\":\"no m on localhost\"}\n",
                "My Mac: no m on localhost",
            ),
        ] {
            assert_eq!(told(answer), why);
        }
        // The place takes room before a long one.
        let long = format!("{OK}data: {{\"error\":\"{}\"}}\n\n", "a".repeat(WHY_MAX));
        assert_eq!(told(&long), format!("My Mac: {}", "a".repeat(WHY_MAX - 8)));
    }

    const LIST: &str = "HTTP/1.1 200 OK\r\n\r\n{\"object\":\"list\",\"data\":\
        [{\"id\":\"/models/Q 3\",\"object\":\"model\",\"loaded\":true}]}";

    #[test]
    fn a_model_with_a_name_is_asked_at_once() {
        let (address, got, listener) = servers(&[&format!("{OK}data: [DONE]\n\n")]);
        assert_eq!(last(work(&address)), Some(Piece::End { cut_short: false }));
        let sent = got.recv_timeout(LONG).unwrap();
        assert!(sent.starts_with("POST "), "{sent}");
        assert!(sent.contains(r#""model":"m""#), "{sent}");
        asked_no_more(&listener);
    }

    /// The list ends where its length says, or with the connection.
    #[test]
    fn a_model_without_a_name_is_the_servers_only_one() {
        let (head, list) = LIST.split_once("\r\n\r\n").unwrap();
        for end in [
            format!("Content-Length: {}", list.len()),
            "Connection: close".into(),
        ] {
            let list = format!("{head}\r\n{end}\r\n\r\n{list}");
            let (address, got, listener) = servers(&[&list, &format!("{OK}data: [DONE]\n\n")]);
            assert_eq!(
                last(unnamed(&address)),
                Some(Piece::End { cut_short: false }),
                "{end}"
            );
            let asked = got.recv_timeout(LONG).unwrap();
            let host = address.strip_prefix("http://").unwrap();
            let host = host.strip_suffix("/v1").unwrap();
            // All of it: there is no word of the question in it.
            assert_eq!(
                asked,
                format!(
                    "GET /v1/models HTTP/1.1\r\nHost: {host}\r\nUser-Agent: sumi-llmd/0.1.0\r\n\
                     Accept: application/json\r\nConnection: close\r\n\r\n"
                )
            );
            let sent = got.recv_timeout(LONG).unwrap();
            assert!(sent.starts_with("POST /v1/chat/completions "), "{sent}");
            assert!(sent.contains(r#""model":"/models/Q 3""#), "{sent}");
            asked_no_more(&listener);
        }
    }

    /// Whatever the server says in place of one model, it does not get the question.
    #[test]
    fn without_one_model_nothing_is_asked() {
        const UNREADABLE: &str = "My Mac: the server's list of its models cannot be read";
        let long = format!("{{\"data\":[{{\"id\":\"a\"}}]}}{}", " ".repeat(256 * 1024));
        let sized = |body: &str| {
            let length = body.len();
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{body}")
        };
        for (answer, why) in [
            (sized(r#"{"data":[]}"#), "My Mac: the server has no model"),
            (
                sized(r#"{"data":[{"id":"secret-a"},{"id":"secret-b"}]}"#),
                "My Mac: the server has several models, so model in /etc/models.toml has to name one",
            ),
            (sized("localhost"), UNREADABLE),
            (sized(r#"{"data":[{"id":7}]}"#), UNREADABLE),
            (sized(r#"{"data":[{"id":""}]}"#), UNREADABLE),
            (
                sized(&long),
                "My Mac: the server's list of its models is too long, so model in /etc/models.toml \
                 has to name one",
            ),
            (
                "HTTP/1.1 404 No localhost\r\nContent-Length: 0\r\n\r\n".into(),
                "My Mac: asked for its models, it answered 404 No localhost",
            ),
            (
                "HTTP/1.1 307 Go\r\nLocation: /models\r\nContent-Length: 0\r\n\r\n".into(),
                "My Mac: asked for its models, it answered 307 Go",
            ),
            (
                "HTTP/1.1 200 OK\r\nContent-Length: localhost\r\n\r\n".into(),
                "My Mac: asked for its models: a bad Content-Length: localhost",
            ),
        ] {
            let (address, got, listener) = servers(&[&answer]);
            assert_eq!(last(unnamed(&address)), Some(Piece::Failed(why.into())));
            let asked = got.recv_timeout(LONG).unwrap();
            assert!(asked.starts_with("GET /v1/models "), "{asked}");
            asked_no_more(&listener);
        }
    }

    #[test]
    fn a_server_that_is_not_there() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert_eq!(
            last(work(&format!("http://127.0.0.1:{port}/v1"))),
            Some(Piece::Failed(
                "cannot reach My Mac: Connection refused".into()
            ))
        );
        // A name that no name service has to be asked about.
        let work = work("http://localhost/v1");
        let mut network = Sockets::new(&work.entry, &work.pipe);
        assert!(network.resolve("\0").is_err());
        assert_eq!(network.why, "cannot reach My Mac: Unknown host");
    }

    /// This Mac has none of Sumi's certificates, so nobody is trusted and nothing is sent.
    #[test]
    fn nobody_to_trust_means_no_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let Some(Piece::Failed(why)) = last(work(&format!("https://localhost:{port}/v1"))) else {
            panic!("a reason");
        };
        assert!(why.starts_with("My Mac: "), "{why}");
        assert!(listener.accept().is_err());
    }

    #[test]
    fn a_cancelled_answer_is_not_asked() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let work = work(&format!("http://127.0.0.1:{port}/v1"));
        work.pipe.cancel();
        let pipe = work.pipe.clone();
        last(work);
        assert!(listener.accept().is_err());
        assert!(pipe.take_break().is_none());
    }

    /// Nobody broke the connection, so the worker reads on until the first text. That is for nobody,
    /// and there is no last piece. Its place depends on being told of the end all the same.
    #[test]
    fn a_worker_without_a_last_piece_tells_its_end() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (asked, question) = channel();
        let (cancelled, go_on) = channel();
        thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut sent = Vec::new();
            while !sent.ends_with(b"}") {
                let mut buf = [0; 4096];
                let n = client.read(&mut buf).unwrap();
                assert!(n > 0);
                sent.extend(&buf[..n]);
            }
            asked.send(()).unwrap();
            go_on.recv_timeout(LONG).unwrap();
            let event = "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n";
            client.write_all(format!("{OK}{event}").as_bytes()).unwrap();
            // Until the worker has closed.
            while client.read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
        });
        let work = work(&format!("http://127.0.0.1:{port}/v1"));
        let pipe = work.pipe.clone();
        let end = started(work);
        // The worker is past its last look for a cancel then.
        question.recv_timeout(LONG).unwrap();
        pipe.cancel();
        cancelled.send(()).unwrap();
        assert_eq!(end.recv_timeout(LONG), Ok(None));
    }

    /// The question is sent next, so this is the last look for a cancel.
    #[test]
    fn a_cancelled_connection_is_not_ready() {
        let work = work("http://127.0.0.1:1/v1");
        let mut network = Sockets::new(&work.entry, &work.pipe);
        assert!(network.connected().is_ok());
        work.pipe.cancel();
        assert!(network.connected().is_err());
    }

    /// A cancel while the server is silent: breaking the connection ends the worker.
    #[test]
    fn a_break_ends_a_waiting_worker() {
        let (address, got) = server("");
        let work = work(&address);
        let pipe = work.pipe.clone();
        let end = started(work);
        let breaks = connected(&pipe);
        assert!(end.try_recv().is_err());
        pipe.cancel();
        breaks();
        end.recv_timeout(LONG).unwrap();
        got.recv_timeout(LONG).unwrap();
    }

    /// A cancel while the list of models is awaited. The second server has sent all of it, and the
    /// connection that is broken then looks like its end.
    #[test]
    fn a_break_ends_a_worker_that_waits_for_the_models() {
        for answer in ["", LIST] {
            let (address, got, listener) = servers(&[answer]);
            let work = unnamed(&address);
            let pipe = work.pipe.clone();
            let end = started(work);
            let breaks = connected(&pipe);
            // Time for the list to be read. Without it the test only shows less.
            thread::sleep(Duration::from_millis(50));
            assert!(end.try_recv().is_err());
            pipe.cancel();
            breaks();
            end.recv_timeout(LONG).unwrap();
            let asked = got.recv_timeout(LONG).unwrap();
            assert!(asked.starts_with("GET /v1/models "), "{asked}");
            asked_no_more(&listener);
        }
    }
}
