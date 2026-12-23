//! A worker: the thread that puts one question to a model's server, and reads the answer into the
//! [`Pipe`]. It may wait at every step, which the service's loop may not.
//!
//! **What a client is told.** A client knows a model by its place, and not where that is. So what
//! went wrong is told as `cannot reach My Mac: Connection refused`: with the place, in our own words
//! or the server's, and never with a host's name or address. The words of `sumi_http`'s `connect`
//! have both, so [`Sockets`] keeps words of its own. **Nothing here logs.**

use std::io;
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use llmd::chat::{self, ModelList, Reader};
use llmd::models::Entry;
use llmd::pipe::{Pipe, Put};
use llmd::why_without;
use rustls::ClientConfig;
use sumi_http::connect::{self, Connection, Network};
use sumi_http::{Failure, Post, Response, Secure, Url};
use sumi_proto::llm::Piece;

use crate::questions::{SILENCE, Work, failed};

/// How long one address may take to connect, and then each wait of the TLS handshake. Finding the
/// addresses of a name has a limit of its own in `std`, 12 s.
const CONNECT: Duration = Duration::from_secs(10);

/// What `llmd` calls itself to a server.
const AGENT: &str = concat!("sumi-llmd/", env!("CARGO_PKG_VERSION"));

/// Does `work`. `wake` tells the loop that the pipe has a piece, and must not lose that. `ended` is
/// called once, at the end, with the answer's last piece, also if this panics: none then. After a
/// cancel there may be one or none, and it is for nobody. The connection is closed by then.
pub fn run(work: Work, wake: impl Fn(), ended: impl FnOnce(Option<Piece>)) {
    let mut end = End {
        pipe: work.pipe.clone(),
        last: None,
        ended: Some(ended),
    };
    end.last = answer(work, &wake);
}

/// The end of a worker, however it comes.
struct End<F: FnOnce(Option<Piece>)> {
    pipe: Arc<Pipe>,
    last: Option<Piece>,
    ended: Option<F>,
}

impl<F: FnOnce(Option<Piece>)> Drop for End<F> {
    fn drop(&mut self) {
        // It has a clone of the socket, which keeps the connection open.
        drop(self.pipe.take_break());
        if let Some(ended) = self.ended.take() {
            ended(self.last.take());
        }
    }
}

/// Asks, and puts the answer in the pipe up to its last piece, which it returns. After a cancel that
/// is none, or how the broken connection failed.
fn answer(work: Work, wake: &impl Fn()) -> Option<Piece> {
    let Work {
        entry,
        turns,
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
            Err(last) => return last,
        },
    };
    let mut body = chat::request(&model, &turns);
    // The body has it all again, and stays as long as the answer comes.
    drop(turns);
    body.shrink_to_fit();
    let mut server = match reach(&mut network, &entry.address) {
        Ok(server) => server,
        Err(last) => return last,
    };

    let mut last = None;
    let mut reader = Reader::new(|piece| {
        match &piece {
            Piece::End { .. } | Piece::Failed(_) => {
                last = Some(piece);
                return false;
            }
            Piece::Text(text) => {
                told.fetch_add(text.len(), Ordering::Relaxed);
            }
            Piece::Thinking => {}
        }
        let put = pipe.put(piece);
        if put == Put::Wake {
            wake();
        }
        put != Put::Refused
    })
    .hiding(&entry.address.host().label());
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
/// piece, and none after a cancel.
fn reach<'a>(
    network: &mut Sockets<'a>,
    url: &Url,
) -> Result<Connection<Sockets<'a>>, Option<Piece>> {
    let Ok(server) = connect::connect(network, url, CONNECT) else {
        return Err(Some(failed(&network.why)));
    };
    if let Err(e) = network.connected() {
        return Err(Some(went_wrong(network.entry, &connect::why(&e))));
    }
    if network.pipe.cancelled() {
        return Err(None);
    }
    Ok(server)
}

/// Asks the server what it calls its only model, on a connection of its own. That is closed again
/// when this returns, and nothing of the question was sent on it. The error is as [`reach`]'s.
///
/// A cancel that breaks the connection can look like the end of the list. [`reach`] sees it before
/// the question is sent.
fn only_model(network: &mut Sockets) -> Result<String, Option<Piece>> {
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
    Err(Some(went_wrong(entry, &why)))
}

/// The last piece when the server gives no answer but another status.
fn refused(entry: &Entry, response: &Response) -> Piece {
    let reason = fit_to_read(&response.reason, entry);
    let told = format!("{} answered {} {reason}", entry.place, response.status);
    failed(told.trim_end())
}

/// The last piece when something failed: `why`, which may be a server's words.
fn went_wrong(entry: &Entry, why: &str) -> Piece {
    failed(&format!("{}: {}", entry.place, fit_to_read(why, entry)))
}

/// `words`, which may be a server's, without anything that tells where `entry` is.
fn fit_to_read(words: &str, entry: &Entry) -> String {
    why_without(words, &entry.address.host().label())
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
        let why = fit_to_read(why, self.entry);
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

    /// The connection is ready for its request. A model may now think for long. The loop counts the
    /// server's silence by its pieces, and this is only for a server of which no byte comes.
    fn connected(&mut self) -> io::Result<()> {
        // Dropped here, so that the connection can close.
        if let Some(socket) = self.socket.take() {
            socket.set_read_timeout(Some(SILENCE))?;
            socket.set_write_timeout(Some(SILENCE))?;
        }
        Ok(())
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
            self.why = format!("{}: {}", self.entry.place, fit_to_read(why, self.entry));
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;

    use llmd::models::{Found, List};
    use sumi_proto::llm::{Role, WHY_MAX};

    use super::*;

    /// Long enough for any machine: only a failure takes it.
    const LONG: Duration = Duration::from_secs(60);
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
            turns: vec![(Role::User, "hi".into())],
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
    /// What it was sent comes when the other end has closed, and before that no other connection is
    /// served. The listener is for [`asked_no_more`].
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

    /// Runs `work` here; its last piece.
    fn last(work: Work) -> Option<Piece> {
        let mut told = None;
        run(work, || {}, |last| told = Some(last));
        told.expect("a worker tells its end")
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

    #[test]
    fn a_failure_names_the_place_only() {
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
                "My Mac answered 302 See (address)",
            ),
            (
                "HTTP/1.1 200 OK\r\n\r\ndata: {\"error\":{\"message\":\"no m on localhost at 127.0.0.1\"}}\n\n",
                "My Mac: no m on (address) at (address)",
            ),
            (
                "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\ndata: 1",
                "My Mac: the answer ended early",
            ),
        ] {
            assert_eq!(told(answer), why);
        }
        // A name at the place where `sumi_http` cuts a long reason.
        let long = format!("HTTP/1.1 404 {}\r\n\r\n", "localhost ".repeat(100));
        assert!(told(&long).len() <= WHY_MAX);
        assert!(!told(&long).contains("localho"), "{}", told(&long));
        // What a short one ends in is the server's.
        assert_eq!(
            told("HTTP/1.1 503 Loading model...\r\n\r\n"),
            "My Mac answered 503 Loading model..."
        );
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

    /// The list has all of its length, or the end of the connection as its end.
    #[test]
    fn a_model_without_a_name_is_the_servers_only_one() {
        let (head, list) = LIST.split_once("\r\n\r\n").unwrap();
        let sized = format!("{head}\r\nContent-Length: {}\r\n\r\n{list}", list.len());
        let (address, got, listener) = servers(&[&sized, &format!("{OK}data: [DONE]\n\n")]);
        assert_eq!(
            last(unnamed(&address)),
            Some(Piece::End { cut_short: false })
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
                "My Mac: asked for its models, it answered 404 No (address)",
            ),
            (
                "HTTP/1.1 307 Go\r\nLocation: /models\r\nContent-Length: 0\r\n\r\n".into(),
                "My Mac: asked for its models, it answered 307 Go",
            ),
            (
                "HTTP/1.1 200 OK\r\nContent-Length: localhost\r\n\r\n".into(),
                "My Mac: asked for its models: a bad Content-Length: (address)",
            ),
        ] {
            let (address, got, listener) = servers(&[&answer]);
            assert_eq!(last(unnamed(&address)), Some(Piece::Failed(why.into())));
            let asked = got.recv_timeout(LONG).unwrap();
            assert!(asked.starts_with("GET /v1/models "), "{asked}");
            asked_no_more(&listener);
        }
    }

    /// The place takes room before a server's words, so what is left of a name that was cut first is
    /// no word that could still be found.
    #[test]
    fn an_errors_words_are_told_without_the_start_of_the_host() {
        let start = "a ".repeat(508);
        let (address, _got) = server(&format!("{OK}data: {{\"error\":\"{start}localhost\"}}\n\n"));
        let mut work = work(&address);
        work.entry.place = "P".into();
        let told = format!("P: {start}(addr");
        assert_eq!(told.len(), WHY_MAX);
        assert_eq!(last(work), Some(Piece::Failed(told)));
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
    fn a_host_is_found_as_a_word() {
        let mut entry = work("http://localhost/v1").entry;
        entry.address = sumi_http::Url::parse("https://GPU/v1").unwrap();
        for (words, shown) in [
            ("gpu", "(address)"),
            ("no Gpu, no 'GPU'.", "no (address), no '(address)'."),
            ("é gpu.corp", "é (address).corp"),
            ("gpus my-gpu gpu_0", "gpus my-gpu gpu_0"),
        ] {
            assert_eq!(fit_to_read(words, &entry), shown);
        }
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

    /// A cancel while the server is silent: breaking the connection ends the worker.
    #[test]
    fn a_break_ends_a_waiting_worker() {
        let (address, got) = server("");
        let work = work(&address);
        let pipe = work.pipe.clone();
        let (ended, end) = channel();
        thread::spawn(move || run(work, || {}, |_| ended.send(()).unwrap()));
        let breaks = loop {
            if let Some(breaks) = pipe.take_break() {
                break breaks;
            }
            thread::yield_now();
        };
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
            let (ended, end) = channel();
            thread::spawn(move || run(work, || {}, |_| ended.send(()).unwrap()));
            let breaks = loop {
                if let Some(breaks) = pipe.take_break() {
                    break breaks;
                }
                thread::yield_now();
            };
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

    /// On Sumi a panic ends the whole program, and `init` starts it again. Where it does not, the
    /// slot must still come free, and the connection be closed.
    #[test]
    fn a_worker_that_panics_tells_its_end() {
        let (address, got) = server(&format!(
            "{OK}data: {{\"choices\":[{{\"delta\":{{\"content\":\"a\"}}}}]}}\n\n"
        ));
        let work = work(&address);
        let pipe = work.pipe.clone();
        let mut ends = Vec::new();
        let panics = || panic!("for the test");
        let result = catch_unwind(AssertUnwindSafe(|| {
            run(work, panics, |last| ends.push(last));
        }));
        assert!(result.is_err());
        assert_eq!(ends, [None]);
        assert!(pipe.take_break().is_none());
        got.recv_timeout(LONG).unwrap();
    }
}
