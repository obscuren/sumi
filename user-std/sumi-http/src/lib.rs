//! HTTP/1.1, the client's side (phase 11 spec §5.6), as much of it as Sumi's own programs need: a
//! [`Url`], one request on one connection ([`get`], [`get_as`], [`post`]), and redirects
//! ([`fetch`]). For `https` the connection is [`secure`]'s. These work over any [`Read`] and
//! [`Write`], so they know nothing of sockets; [`connect`] leads from a URL to a connection.
//!
//! **The server is not trusted.** What it sends is read a line or a buffer at a time, and a
//! line has a limit, so nothing it claims reserves memory or makes a read longer. Only the body
//! has no limit: it goes to the output as it comes. Text of the server's that is meant for the
//! person passes through [`plain`] or [`plain_words`], and a [`Url`], also one from a `Location`,
//! holds only visible ASCII, so it can neither add lines to a request nor drive a terminal.
//!
//! How an answer is read where the standard (RFC 9112) leaves a choice:
//! - Contradictions are refused, not resolved: a `Transfer-Encoding` beside a
//!   `Content-Length`, or two different `Content-Length`s or `Location`s. The same one twice is
//!   taken.
//! - `chunked` is the only `Transfer-Encoding`. Chunk extensions and trailers are ignored.
//! - 1xx answers are passed over, together within the limit for headers; but 101, which was
//!   not asked for, is final.
//! - A 204 has no body, whatever its headers say. The body of an answer that is not 2xx is not
//!   read. 206, a part that was not asked for, is refused.
//! - Without a length or chunks, the end of the connection is the end of the body. Over `http`
//!   an early one cannot be told from it. TLS has an end of its own: without that the body is not
//!   whole. One whose length is known needs no such end.

use std::fmt;
use std::io::{self, BufRead, BufReader, ErrorKind, IoSlice, Read, Write};
use std::sync::Arc;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};

use crate::connect::why;
use crate::host_port::{Target, parse_port, parse_target, whole};

pub mod connect;
pub mod host_port;

/// The most bytes of the status line and headers, those of 1xx answers included.
const HEAD_MAX: usize = 8 * 1024;
/// The most bytes of a chunk's size line, with its extensions.
const CHUNK_LINE_MAX: usize = 1024;
/// The most digits of a chunk's size: what 64 bits hold.
const CHUNK_DIGITS_MAX: usize = 16;
/// The bytes read from the connection at once.
const BUFFER: usize = 16 * 1024;
/// How many redirects are followed.
const REDIRECTS_MAX: usize = 5;
/// The most characters shown of a URL or of the server's text.
const SHOWN_MAX: usize = 200;
/// The most bytes of a host's name (RFC 1035 §2.3.4).
const HOST_MAX: usize = 253;

// URLs.

/// An `http://` or `https://` URL, all of it visible ASCII.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    secure: bool,
    host: Target,
    port: u16,
    /// The path, which starts with `/`, and the query: what the request asks for.
    path: String,
}

impl Url {
    /// Reads `text`. What follows a `#` is dropped, as it is not for the server.
    ///
    /// # Errors
    ///
    /// Why it cannot be fetched, for the person.
    pub fn parse(text: &str) -> Result<Url, String> {
        let shown = plain(text);
        if !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(format!(
                "{shown}: a URL cannot hold spaces, control characters or letters outside ASCII \
                 (a space is written %20)"
            ));
        }
        let (secure, rest) = match text.split_once("://") {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (false, rest),
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (true, rest),
            _ => return Err(format!("{shown}: not an http:// or https:// URL")),
        };
        let rest = without_fragment(rest);
        let (authority, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        if authority.contains('@') {
            return Err("a user name or password in a URL is not supported".into());
        }
        if authority.starts_with('[') {
            return Err("IPv6 addresses are not supported".into());
        }
        let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
        if host.is_empty() {
            return Err(format!("{shown}: no host in the URL"));
        }
        let good = |b: u8| b.is_ascii_alphanumeric() || b"-._".contains(&b);
        if host.len() > HOST_MAX || !host.bytes().all(good) {
            return Err(format!("{}: not a host name", plain(host)));
        }
        Ok(Url {
            secure,
            host: parse_target(host)?,
            port: if port.is_empty() {
                own_port(secure)
            } else {
                parse_port(&plain(port))?
            },
            path: if path.starts_with('/') {
                path.into()
            } else {
                format!("/{path}")
            },
        })
    }

    /// Whether it is an `https` one.
    #[must_use]
    pub fn secure(&self) -> bool {
        self.secure
    }

    #[must_use]
    pub fn host(&self) -> &Target {
        &self.host
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The path and the query.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    fn scheme(&self) -> &'static str {
        if self.secure { "https" } else { "http" }
    }

    /// The host, and the port unless it is the scheme's own.
    fn authority(&self) -> String {
        if self.port == own_port(self.secure) {
            self.host.label()
        } else {
            format!("{}:{}", self.host.label(), self.port)
        }
    }

    /// The URL that `reference`, a `Location`, means on a page of this one (RFC 3986 §5.2).
    fn join(&self, reference: &str) -> Result<Url, String> {
        let first = reference.split(['/', '?', '#']).next().unwrap_or_default();
        if first.contains(':') {
            return Url::parse(reference);
        }
        if reference.starts_with("//") {
            return Url::parse(&format!("{}:{reference}", self.scheme()));
        }
        let (own_path, own_query) = split_query(&self.path);
        let (path, query) = split_query(without_fragment(reference));
        let (path, query) = if path.is_empty() {
            let query = if query.is_empty() { own_query } else { query };
            (own_path.into(), query)
        } else if path.starts_with('/') {
            (without_dots(path), query)
        } else {
            let folder = own_path.rfind('/').map_or("/", |end| &own_path[..=end]);
            (without_dots(&format!("{folder}{path}")), query)
        };
        let (scheme, authority) = (self.scheme(), self.authority());
        Url::parse(&format!("{scheme}://{authority}{path}{query}"))
    }
}

/// The port of `https`, or of `http`.
fn own_port(secure: bool) -> u16 {
    if secure { 443 } else { 80 }
}

/// For the person: a long one is cut ([`plain`]).
impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (scheme, authority) = (self.scheme(), self.authority());
        f.write_str(&plain(&format!("{scheme}://{authority}{}", self.path)))
    }
}

fn without_fragment(text: &str) -> &str {
    text.split('#').next().unwrap_or(text)
}

/// The path of `text`, and its query with the `?`.
fn split_query(text: &str) -> (&str, &str) {
    text.split_at(text.find('?').unwrap_or(text.len()))
}

/// `path`, which starts with `/`, without its `.` and `..` segments.
fn without_dots(path: &str) -> String {
    let mut kept = Vec::new();
    let mut segments = path.split('/').skip(1).peekable();
    while let Some(segment) = segments.next() {
        match segment {
            "." => {}
            ".." => drop(kept.pop()),
            _ => kept.push(segment),
        }
        // A folder's name ends with its `/`.
        if segments.peek().is_none() && matches!(segment, "." | "..") {
            kept.push("");
        }
    }
    format!("/{}", kept.join("/"))
}

/// The name a page is saved under: the path's last part as it is written, or `fetch.out` where
/// that is no name of a file. It never leads out of the folder it is used in.
#[must_use]
pub fn file_name(url: &Url) -> String {
    let (path, _) = split_query(&url.path);
    match path.rsplit('/').next() {
        None | Some("" | "." | "..") => "fetch.out".into(),
        Some(name) => name.into(),
    }
}

/// Text of the server's, or a URL, for a terminal: on one line, at most [`SHOWN_MAX`] long, and
/// only visible ASCII and spaces, with `?` for anything else.
fn plain(text: &str) -> String {
    let show = |c| if (' '..='~').contains(&c) { c } else { '?' };
    if text.chars().nth(SHOWN_MAX).is_none() {
        return text.chars().map(show).collect();
    }
    let start = text.chars().take(SHOWN_MAX - 3).map(show);
    start.chain("...".chars()).collect()
}

/// The server's words, [`plain`], but a long text is cut between two of them, and one word that is
/// too long is left out. So a caller that looks for a name in them finds all of it or nothing, and
/// never shows its start.
fn plain_words(text: &str) -> String {
    if text.chars().nth(SHOWN_MAX).is_none() {
        return plain(text);
    }
    // One character more than fits, which may be the space behind the last word.
    let start: String = text.chars().take(SHOWN_MAX - 2).collect();
    let whole = start.rsplit_once(' ').map_or("", |(whole, _)| whole);
    format!("{}...", plain(whole.trim_end()))
}

// Answers.

/// An answer, its body read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    /// Where it came from.
    pub url: Url,
    pub status: u16,
    /// The server's words for the status, for a terminal; may be empty.
    pub reason: String,
    /// The `Location` header as it came.
    pub location: Option<String>,
    /// The bytes of the body, all of them written; 0 unless the status is 2xx.
    pub bytes: u64,
}

/// Why nothing, or not all, was fetched, for the person. The words can quote the server, a length
/// that is none for example, so a program that keeps answers private must not log them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// No connection, no answer that can be used, or a broken one.
    Failed(String),
    /// The connection ended before all of the body had come, whose length was known. What was
    /// written is its start.
    CutShort(String),
    /// The output took no more. Which output that is, the caller knows.
    Output(String),
}

/// What ends the reading of an answer early.
enum Stop {
    /// The end of the connection.
    Ended,
    /// Nothing came for as long as the connection waits.
    TimedOut,
    /// A failure of TLS, in `sumi_tls`'s words.
    Tls(String),
    /// Anything else, for the person.
    Broken(String),
    /// The output's failure.
    Output(String),
}

impl From<io::Error> for Stop {
    /// An error of the connection.
    fn from(e: io::Error) -> Stop {
        if let Some(why) = sumi_tls::explain(&e) {
            return Stop::Tls(why);
        }
        match e.kind() {
            // `rustls`'s, where the end came without TLS's own.
            ErrorKind::UnexpectedEof => Stop::Ended,
            // Which of the two a read limit gives depends on the system.
            ErrorKind::WouldBlock | ErrorKind::TimedOut => Stop::TimedOut,
            _ => Stop::Broken(why(&e)),
        }
    }
}

/// `why` as a [`Stop`].
fn broken<T>(why: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Broken(why.into()))
}

/// Does TLS's handshake with the server `host` on the new connection `s`: `config` says whom to
/// trust. How long the server may be silent is the connection's to limit.
///
/// # Errors
///
/// Why there is no secure connection, for the person.
pub fn secure<S: Read + Write>(
    mut s: S,
    config: Arc<ClientConfig>,
    host: &str,
) -> Result<Secure<S>, String> {
    let failed = |e: io::Error| match e.into() {
        Stop::Ended => "the secure connection failed: the server ended it".into(),
        Stop::TimedOut => "Operation timed out".into(),
        Stop::Tls(why) => why,
        Stop::Broken(why) | Stop::Output(why) => format!("the secure connection failed: {why}"),
    };
    let name = ServerName::try_from(host.to_owned())
        .map_err(|e| format!("the secure connection failed: {e}"))?;
    let mut tls = ClientConnection::new(config, name).map_err(|e| failed(io::Error::other(e)))?;
    while tls.is_handshaking() {
        tls.complete_io(&mut s).map_err(failed)?;
    }
    Ok(Secure(StreamOwned::new(tls, HalfOpen::new(s))))
}

/// A connection over TLS, its handshake done ([`secure`]). After a failed write it can still be
/// read.
pub struct Secure<S: Read + Write>(StreamOwned<ClientConnection, HalfOpen<S>>);

impl<S: Read + Write> Read for Secure<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl<S: Read + Write> Write for Secure<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.0.write(bytes)?;
        self.0.sock.sent()?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()?;
        self.0.sock.sent()
    }
}

/// What `rustls` has for a socket in [`Secure`]. Before each read `rustls` sends what it still
/// has, and where that fails it does not read. So the first write that fails is kept here for
/// [`HalfOpen::sent`], and what `rustls` writes from then on is dropped.
struct HalfOpen<S> {
    socket: S,
    /// Nothing more is sent.
    closed: bool,
    /// Why, until it was told.
    why: Option<io::Error>,
}

impl<S> HalfOpen<S> {
    fn new(socket: S) -> HalfOpen<S> {
        HalfOpen {
            socket,
            closed: false,
            why: None,
        }
    }

    /// Whether everything written so far went to the socket. The first time it did not, the error
    /// is the socket's own.
    fn sent(&mut self) -> io::Result<()> {
        match self.why.take() {
            Some(e) => Err(e),
            None if self.closed => Err(ErrorKind::BrokenPipe.into()),
            None => Ok(()),
        }
    }

    /// Does `write` unless one failed before. For a failed one it gives `dropped`, as if all had
    /// been taken.
    fn unless_closed<T>(
        &mut self,
        dropped: T,
        write: impl FnOnce(&mut S) -> io::Result<T>,
    ) -> io::Result<T> {
        if self.closed {
            return Ok(dropped);
        }
        match write(&mut self.socket) {
            Err(e) if e.kind() != ErrorKind::Interrupted => {
                self.closed = true;
                self.why = Some(e);
                Ok(dropped)
            }
            done => done,
        }
    }
}

impl<S: Read> Read for HalfOpen<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.read(buf)
    }
}

impl<S: Write> Write for HalfOpen<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.unless_closed(bytes.len(), |s| s.write(bytes))
    }

    /// `rustls` gives several records at once, which the socket is to send together.
    fn write_vectored(&mut self, pieces: &[IoSlice<'_>]) -> io::Result<usize> {
        let all = pieces.iter().map(|piece| piece.len()).sum();
        self.unless_closed(all, |s| s.write_vectored(pieces))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.unless_closed((), S::flush)
    }
}

/// A connection that is read again, once, where it gives [`ErrorKind::WouldBlock`] though no wait
/// is over. `rustls` does that after it refused a TLS 1.2 server a new handshake; asked for a
/// second one, it fails. A wait that is over is `TimedOut` on Sumi, and elsewhere a `WouldBlock`
/// with the system's own error number.
struct ReadOn<S>(S);

impl<S: Read> Read for ReadOn<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            Err(e) if e.kind() == ErrorKind::WouldBlock && e.raw_os_error().is_none() => {
                self.0.read(buf)
            }
            read => read,
        }
    }
}

/// Asks for `url` on the new connection `s`, and writes the body of a 2xx answer to `out`.
/// Nothing is written before the headers were read and found good. How long the server may be
/// silent is the connection's to limit.
///
/// # Errors
///
/// [`Failure`]. An answer with another status is none.
pub fn get<S: Read + Write>(
    s: &mut S,
    url: &Url,
    out: &mut impl Write,
) -> Result<Response, Failure> {
    let request = format!(
        "GET {} HTTP/1.1\r\n\
         Host: {}\r\n\
         User-Agent: sumi-fetch/0.1\r\n\
         Connection: close\r\n\r\n",
        url.path,
        url.authority()
    );
    ask(s, url, request.as_bytes(), out).map_err(|fault| match fault {
        Fault::Tls(why) => Failure::Failed(format!("{}: {why}", url.host.label())),
        Fault::Other(Failure::Failed(why)) => Failure::Failed(format!("{url}: {why}")),
        Fault::Other(Failure::CutShort(why)) => Failure::CutShort(format!("{url}: {why}")),
        Fault::Other(Failure::Output(why)) => Failure::Output(why),
    })
}

/// [`get`] for a program that names itself, by `agent`, and says what it takes, by `accept`. Both go
/// into the request as they are, so they are only ever the program's own.
///
/// # Errors
///
/// As [`post`]'s: the words do not say where the server is.
pub fn get_as<S: Read + Write>(
    s: &mut S,
    url: &Url,
    agent: &'static str,
    accept: &'static str,
    out: &mut impl Write,
) -> Result<Response, Failure> {
    let request = format!(
        "GET {} HTTP/1.1\r\n\
         Host: {}\r\n\
         User-Agent: {agent}\r\n\
         Accept: {accept}\r\n\
         Connection: close\r\n\r\n",
        url.path,
        url.authority()
    );
    ask(s, url, request.as_bytes(), out).map_err(Fault::without_place)
}

/// What [`post`] sends. The texts go into the request as they are, so they are only ever the
/// program's own.
pub struct Post<'a> {
    pub agent: &'static str,
    pub content_type: &'static str,
    pub accept: &'static str,
    pub body: &'a [u8],
}

/// Sends `post` to `url` on the new connection `s`. The body of a 2xx answer goes to `out` as it
/// comes, each piece before the next is waited for. A redirect is an answer like any other: it is
/// never followed.
///
/// A server may refuse a long request by its headers and close the connection. So the answer is
/// read even where the request could not be sent whole, and a refusal, any status but 2xx, is the
/// result. If the sending timed out, this may take the connection's limit a second time.
///
/// `out` must not fail with [`ErrorKind::Interrupted`]: that means "again", and it would get the
/// same piece again. Where only the connection's end ends the body, a connection that another
/// thread shuts down can look like a whole answer: who does that must remember it.
///
/// # Errors
///
/// As [`get`]'s, but the words do not say where the server is, neither its URL nor its address:
/// the caller may have a name of its own for it, and not every reader may know more.
pub fn post<S: Read + Write>(
    s: &mut S,
    url: &Url,
    post: &Post<'_>,
    out: &mut impl Write,
) -> Result<Response, Failure> {
    let mut request = format!(
        "POST {} HTTP/1.1\r\n\
         Host: {}\r\n\
         User-Agent: {}\r\n\
         Content-Type: {}\r\n\
         Accept: {}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        url.path,
        url.authority(),
        post.agent,
        post.content_type,
        post.accept,
        post.body.len()
    )
    .into_bytes();
    request.extend(post.body);
    ask(s, url, &request, out).map_err(Fault::without_place)
}

/// Why [`ask`] failed, without a word on whose failure it is.
enum Fault {
    /// A failure of TLS, which is the host's and not the URL's.
    Tls(String),
    Other(Failure),
}

impl Fault {
    /// The failure, for a caller that may not say where the server is.
    fn without_place(self) -> Failure {
        match self {
            Fault::Tls(why) => Failure::Failed(why),
            Fault::Other(failure) => failure,
        }
    }
}

/// Sends `request` for `url` on `s`, and reads the answer: the rest of [`get`], [`get_as`] and
/// [`post`]. Where the request did not go out whole, only a refusal is taken for its answer.
/// Without one the fault is that of the sending.
fn ask<S: Read + Write>(
    s: &mut S,
    url: &Url,
    request: &[u8],
    out: &mut impl Write,
) -> Result<Response, Fault> {
    let failed = |stop| {
        Fault::Other(Failure::Failed(match stop {
            Stop::Ended => "the server closed the connection within the headers".into(),
            Stop::TimedOut => "Operation timed out".into(),
            Stop::Tls(why) => return Fault::Tls(why),
            Stop::Broken(why) | Stop::Output(why) => why,
        }))
    };
    let unsent = s.write_all(request).and_then(|()| s.flush()).err();

    let mut from = BufReader::with_capacity(BUFFER, ReadOn(s));
    let head = read_head(&mut from);
    if let Some(e) = unsent
        && !matches!(&head, Ok(head) if !(200..300).contains(&head.status))
    {
        return Err(failed(e.into()));
    }
    let head = head.map_err(failed)?;
    if head.status == 206 {
        let why = "the server sent only a part of it (206)";
        return Err(failed(Stop::Broken(why.into())));
    }
    let mut bytes = 0;
    if (200..300).contains(&head.status) && head.status != 204 {
        read_body(&mut from, head.framing, out, &mut bytes).map_err(|stop| {
            let came = match head.framing {
                Framing::Length(all) => format!("{bytes} of {all} bytes"),
                _ => format!("{bytes} bytes"),
            };
            Fault::Other(match (stop, head.framing) {
                (Stop::Ended, Framing::Length(_)) => {
                    Failure::CutShort(format!("ended early, after {came}"))
                }
                (Stop::Ended, _) => Failure::Failed(format!("ended early, after {came}")),
                (Stop::TimedOut, _) => Failure::Failed(format!("timed out, after {came}")),
                (Stop::Output(why), _) => Failure::Output(why),
                (broken, _) => return failed(broken),
            })
        })?;
    }
    Ok(Response {
        url: url.clone(),
        status: head.status,
        reason: head.reason,
        location: head.location,
        bytes,
    })
}

/// How the end of a body is known.
#[derive(Clone, Copy)]
enum Framing {
    Length(u64),
    Chunked,
    /// By the end of the connection.
    Close,
}

/// The status line and the headers that matter.
struct Head {
    status: u16,
    reason: String,
    framing: Framing,
    location: Option<String>,
}

/// Reads the status line and headers of the final answer.
fn read_head(from: &mut impl BufRead) -> Result<Head, Stop> {
    let mut left = HEAD_MAX;
    loop {
        let head = read_one_head(from, &mut left)?;
        if head.status == 101 || head.status >= 200 {
            return Ok(head);
        }
    }
}

/// Reads the status line and headers of one answer, which may take `left` bytes.
fn read_one_head(from: &mut impl BufRead, left: &mut usize) -> Result<Head, Stop> {
    let mut line = || {
        let nothing_yet = *left == HEAD_MAX;
        match read_line(from, left) {
            Ok(Some(line)) => Ok(line),
            Ok(None) => broken(format!("the headers are longer than {HEAD_MAX} bytes")),
            Err(Stop::Ended) if nothing_yet && *left == HEAD_MAX => {
                broken("the server closed the connection without an answer")
            }
            Err(stop) => Err(stop),
        }
    };
    let Some((status, reason)) = parse_status(&line()?) else {
        return broken("not an HTTP/1 answer");
    };
    let (mut length, mut location, mut chunked) = (None, None, false);
    loop {
        let line = line()?;
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = parse_header(&line) else {
            return broken("a bad header line");
        };
        if name.eq_ignore_ascii_case("Content-Length") {
            let Some(bytes) = whole::<u64>(&value) else {
                return broken(format!("a bad Content-Length: {}", plain_words(&value)));
            };
            once(&mut length, bytes, "Content-Length")?;
        } else if name.eq_ignore_ascii_case("Location") {
            once(&mut location, value, "Location")?;
        } else if name.eq_ignore_ascii_case("Transfer-Encoding") {
            if chunked {
                return broken("more than one Transfer-Encoding header");
            }
            if !value.eq_ignore_ascii_case("chunked") {
                let coding = plain_words(&value);
                return broken(format!("Transfer-Encoding {coding} is not supported"));
            }
            chunked = true;
        }
    }
    let framing = match (length, chunked) {
        (Some(_), true) => {
            return broken("both a Content-Length and a Transfer-Encoding header");
        }
        (Some(length), false) => Framing::Length(length),
        (None, true) => Framing::Chunked,
        (None, false) => Framing::Close,
    };
    Ok(Head {
        status,
        reason,
        framing,
        location,
    })
}

/// Keeps the `value` of the header `name`, which may come again only with the same one.
fn once<T: PartialEq>(kept: &mut Option<T>, value: T, name: &str) -> Result<(), Stop> {
    if kept.as_ref().is_some_and(|kept| *kept != value) {
        return broken(format!("two different {name} headers"));
    }
    *kept = Some(value);
    Ok(())
}

/// `HTTP/1.1 200 OK`: the status, and the reason made plain ([`plain_words`]).
fn parse_status(line: &[u8]) -> Option<(u16, String)> {
    let line = String::from_utf8_lossy(line);
    let (minor, rest) = line.strip_prefix("HTTP/1.")?.split_once(' ')?;
    whole::<u8>(minor)?;
    let (status, reason) = rest.split_once(' ').unwrap_or((rest, ""));
    let status = whole(status).filter(|s| status.len() == 3 && *s >= 100)?;
    Some((status, plain_words(reason.trim_end())))
}

/// `Name: value`, without the space around the value. One that goes on on a second line, as
/// headers once could, is none.
fn parse_header(line: &[u8]) -> Option<(String, String)> {
    let line = String::from_utf8_lossy(line);
    let (name, value) = line.split_once(':')?;
    let good = !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic());
    good.then(|| (name.into(), value.trim_matches([' ', '\t']).into()))
}

/// Reads a line without its end, CR LF or LF, and takes its bytes from `left`; `None` if it is
/// longer than that.
fn read_line(from: &mut impl BufRead, left: &mut usize) -> Result<Option<Vec<u8>>, Stop> {
    let mut line = Vec::new();
    let result = from.take(*left as u64).read_until(b'\n', &mut line);
    // Also what came before an error.
    *left -= line.len();
    result?;
    if line.pop() != Some(b'\n') {
        return if *left == 0 {
            Ok(None)
        } else {
            Err(Stop::Ended)
        };
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(Some(line))
}

/// Copies the body to `out`, and counts its `bytes`, also when it does not come whole.
fn read_body(
    from: &mut impl BufRead,
    framing: Framing,
    out: &mut impl Write,
    bytes: &mut u64,
) -> Result<(), Stop> {
    match framing {
        Framing::Close => copy(from, u64::MAX, out, bytes).map(drop),
        Framing::Length(all) => match copy(from, all, out, bytes)? {
            0 => Ok(()),
            _ => Err(Stop::Ended),
        },
        Framing::Chunked => loop {
            let line = read_line(from, &mut { CHUNK_LINE_MAX })?;
            match line.as_deref().and_then(parse_chunk_size) {
                None => return broken("a bad chunk size"),
                // The rest is trailers, and the connection's end.
                Some(0) => return Ok(()),
                Some(size) if copy(from, size, out, bytes)? > 0 => return Err(Stop::Ended),
                Some(_) => {}
            }
            // The line end after the chunk.
            if read_line(from, &mut 2)?.is_none_or(|rest| !rest.is_empty()) {
                return broken("a chunk longer than its size");
            }
        },
    }
}

/// The size in a chunk's first line, in hexadecimal and before any extension.
fn parse_chunk_size(line: &[u8]) -> Option<u64> {
    let digits = line.split(|&b| b == b';').next()?.trim_ascii_end();
    if digits.len() > CHUNK_DIGITS_MAX || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u64::from_str_radix(str::from_utf8(digits).ok()?, 16).ok()
}

/// Copies up to `most` bytes to `out`, adding them to `bytes`: how many did not come before the
/// connection's end.
fn copy(
    from: &mut impl BufRead,
    most: u64,
    out: &mut impl Write,
    bytes: &mut u64,
) -> Result<u64, Stop> {
    let mut left = most;
    while left > 0 {
        let piece = match from.fill_buf() {
            Ok([]) => break,
            Ok(piece) => piece,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        let n = piece.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        out.write_all(&piece[..n])
            .map_err(|e| Stop::Output(crate::reason(&e)))?;
        from.consume(n);
        left -= n as u64;
        *bytes += n as u64;
    }
    Ok(left)
}

/// [`get`]s `url`, and where a redirect leads, up to five times, each on a connection of its own
/// from `connect`, whose error is told as it is. Only the last answer's body reaches `out`.
///
/// # Errors
///
/// As [`get`]'s, and for a redirect that is one too many, leads to neither `http` nor `https`, or
/// leads from `https` to `http`, where whoever controls the network could read or change the
/// rest. The second server is then asked nothing.
pub fn fetch<S: Read + Write>(
    url: &Url,
    mut connect: impl FnMut(&Url) -> Result<S, String>,
    out: &mut impl Write,
) -> Result<Response, Failure> {
    let mut url = url.clone();
    for _ in 0..=REDIRECTS_MAX {
        let mut connection = connect(&url).map_err(Failure::Failed)?;
        let response = get(&mut connection, &url, out)?;
        match &response.location {
            Some(to) if matches!(response.status, 301 | 302 | 303 | 307 | 308) => {
                let next = url
                    .join(to)
                    .map_err(|why| Failure::Failed(format!("{url}: a bad redirect: {why}")))?;
                if url.secure && !next.secure {
                    return Err(Failure::Failed(format!(
                        "{url}: refused a redirect to {next}, which is not encrypted"
                    )));
                }
                url = next;
            }
            _ => return Ok(response),
        }
    }
    Err(Failure::Failed("too many redirects".into()))
}

// Errors.

/// The words a tool prints for `e` (ruling L17): `not found`, `permission denied`, `not a
/// directory`, `is a directory`, `no space`, `exists`, `not empty`, else the error's own text in
/// lower case (without the Mac's ` (os error N)`).
#[must_use]
pub fn reason(e: &io::Error) -> String {
    match e.kind() {
        ErrorKind::NotFound => "not found".into(),
        ErrorKind::PermissionDenied => "permission denied".into(),
        ErrorKind::NotADirectory => "not a directory".into(),
        ErrorKind::IsADirectory => "is a directory".into(),
        ErrorKind::StorageFull => "no space".into(),
        ErrorKind::AlreadyExists => "exists".into(),
        ErrorKind::DirectoryNotEmpty => "not empty".into(),
        _ => {
            let text = e.to_string();
            let text = match text.rfind(" (os error ") {
                Some(i) if text.ends_with(')') => &text[..i],
                _ => &text,
            };
            text.to_lowercase()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    // Fakes.

    /// A connection whose server has `answer` to give, `piece` bytes a read, and then ends it,
    /// or fails it with `fails`.
    struct Server<'a> {
        answer: &'a [u8],
        piece: usize,
        fails: Option<ErrorKind>,
        got: Vec<u8>,
    }

    fn server(answer: &[u8]) -> Server<'_> {
        Server {
            answer,
            piece: usize::MAX,
            fails: None,
            got: Vec::new(),
        }
    }

    impl Read for Server<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.answer.len().min(self.piece).min(buf.len());
            if n == 0
                && let Some(kind) = self.fails
            {
                return Err(kind.into());
            }
            buf[..n].copy_from_slice(&self.answer[..n]);
            self.answer = &self.answer[n..];
            Ok(n)
        }
    }

    impl Write for Server<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.got.extend(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn web() -> Url {
        url("http://web.test/")
    }

    /// What a [`get`] of the answer gives, with the body.
    fn got(answer: &[u8]) -> (Result<Response, Failure>, Vec<u8>) {
        let mut out = Vec::new();
        let result = get(&mut server(answer), &web(), &mut out);
        (result, out)
    }

    /// Why a [`get`] of the answer failed, without the URL; it wrote nothing.
    fn refused(answer: &[u8]) -> String {
        match got(answer) {
            (Err(Failure::Failed(why)), out) if out.is_empty() => why
                .strip_prefix("http://web.test/: ")
                .unwrap_or_else(|| panic!("no URL: {why}"))
                .into(),
            other => panic!("{:?}: {other:?}", String::from_utf8_lossy(answer)),
        }
    }

    fn failed(why: &str) -> Result<Response, Failure> {
        Err(Failure::Failed(format!("http://web.test/: {why}")))
    }

    // URLs.

    #[test]
    fn url_parses() {
        for (text, host, port, path) in [
            ("http://example.com/", "example.com", 80, "/"),
            ("http://example.com", "example.com", 80, "/"),
            ("http://example.com:8080/a?b", "example.com", 8080, "/a?b"),
            ("http://10.0.2.2/x", "10.0.2.2", 80, "/x"),
            ("http://127.0.0.1:7000/x", "127.0.0.1", 7000, "/x"),
            ("HTTP://example.com:/a//b/", "example.com", 80, "/a//b/"),
            ("http://example.com?q=1/2", "example.com", 80, "/?q=1/2"),
            // What follows a # is the reader's, never the server's.
            ("http://example.com/a?b#c?d", "example.com", 80, "/a?b"),
            ("http://example.com#c", "example.com", 80, "/"),
            ("https://example.com/", "example.com", 443, "/"),
            ("https://example.com:8443/a?b", "example.com", 8443, "/a?b"),
            ("HTTPS://10.0.2.2:/x", "10.0.2.2", 443, "/x"),
        ] {
            let url = Url::parse(text).unwrap_or_else(|why| panic!("{text}: {why}"));
            assert_eq!(url.host().label(), host, "{text}");
            assert_eq!((url.port(), url.path()), (port, path), "{text}");
            let secure = text.to_lowercase().starts_with("https:");
            assert_eq!(url.secure(), secure, "{text}");
        }
        assert_eq!(url("http://10.0.2.2/").host(), &Target::Addr([10, 0, 2, 2]));
        assert_eq!(url("http://a:8080").to_string(), "http://a:8080/");
        assert_eq!(url("http://a:80/x?y").to_string(), "http://a/x?y");
        assert_eq!(url("https://a:8443/x").to_string(), "https://a:8443/x");
        assert_eq!(url("https://a:443/x?y").to_string(), "https://a/x?y");
        // Each has the other's port only when it is said.
        assert_eq!(url("https://a:80/").to_string(), "https://a:80/");
        assert_eq!(url("http://a:443/").to_string(), "http://a:443/");
    }

    #[test]
    fn url_refuses_the_rest() {
        for (text, why) in [
            (
                "ftp://example.com/",
                "ftp://example.com/: not an http:// or https:// URL",
            ),
            (
                "example.com/x",
                "example.com/x: not an http:// or https:// URL",
            ),
            ("", ": not an http:// or https:// URL"),
            ("https://", "https://: no host in the URL"),
            ("http://", "http://: no host in the URL"),
            ("http:///x", "http:///x: no host in the URL"),
            ("http://:80/", "http://:80/: no host in the URL"),
            ("http://a:65536/", "65536: not a port (1 to 65535)"),
            ("http://a:0/", "0: not a port (1 to 65535)"),
            ("http://a:b/", "b: not a port (1 to 65535)"),
            ("http://a:-1/", "-1: not a port (1 to 65535)"),
            ("http://10.0.2.300/", "10.0.2.300: 300 is more than 255"),
            ("http://a_b!/", "a_b!: not a host name"),
            ("http://[::1]/", "IPv6 addresses are not supported"),
            // The password is not repeated.
            (
                "http://me:secret@a/",
                "a user name or password in a URL is not supported",
            ),
        ] {
            assert_eq!(Url::parse(text), Err(why.into()), "{text}");
        }
    }

    /// A name too long to exist is not asked for, nor said in full.
    #[test]
    fn a_host_name_has_a_limit() {
        let longest = "x".repeat(253);
        assert_eq!(
            url(&format!("http://{longest}/")).host(),
            &Target::Name(longest.clone())
        );
        assert_eq!(
            Url::parse(&format!("http://{longest}x/")),
            Err(format!("{}...: not a host name", "x".repeat(197)))
        );
    }

    /// Nothing in a URL can end the request line, or reach the terminal.
    #[test]
    fn url_refuses_what_would_add_request_lines() {
        for (bad, shown) in [
            (" ", " "),
            ("\r\nX: y", "??X: y"),
            ("\n", "?"),
            ("\t", "?"),
            ("\0", "?"),
            ("\x1b[2J", "?[2J"),
            ("\x7f", "?"),
            ("\u{9b}2J", "?2J"),
            ("é", "?"),
        ] {
            for (start, end) in [("http://a/x", "z"), ("http://a", "/"), ("http", "://a/")] {
                assert_eq!(
                    Url::parse(&format!("{start}{bad}{end}")),
                    Err(format!(
                        "{start}{shown}{end}: a URL cannot hold spaces, control characters or \
                         letters outside ASCII (a space is written %20)"
                    )),
                );
            }
        }
    }

    #[test]
    fn no_file_name_saves_fetch_out() {
        for (text, name) in [
            ("http://example.com/", "fetch.out"),
            ("http://example.com", "fetch.out"),
            ("http://example.com/a/b.tar?v=1", "b.tar"),
            ("http://example.com/a/", "fetch.out"),
            ("http://example.com/?a/b", "fetch.out"),
            // Never the current folder or the one above, nor a path.
            ("http://example.com/.", "fetch.out"),
            ("http://example.com/a/..", "fetch.out"),
            ("http://example.com/a/..?x", "fetch.out"),
            ("http://example.com/..%2Fx", "..%2Fx"),
            ("http://example.com/.profile", ".profile"),
            ("http://example.com/-", "-"),
        ] {
            assert_eq!(file_name(&url(text)), name, "{text}");
        }
    }

    // The request.

    #[test]
    fn request_is_http11() {
        let sent = |text| {
            let mut server = server(b"HTTP/1.1 200 OK\r\n\r\n");
            get(&mut server, &url(text), &mut Vec::new()).unwrap();
            String::from_utf8(server.got).unwrap()
        };
        assert_eq!(
            sent("http://example.com/a?b"),
            "GET /a?b HTTP/1.1\r\n\
             Host: example.com\r\n\
             User-Agent: sumi-fetch/0.1\r\n\
             Connection: close\r\n\r\n"
        );
        for (text, host) in [
            ("http://10.0.2.2:8080", "10.0.2.2:8080"),
            ("https://example.com/", "example.com"),
            ("https://example.com:443/", "example.com"),
            ("https://example.com:80/", "example.com:80"),
        ] {
            let sent = sent(text);
            assert!(sent.contains(&format!("\r\nHost: {host}\r\n")), "{sent}");
        }
    }

    #[test]
    fn post_sends_its_body_and_length() {
        let mut s = server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        let mut out = Vec::new();
        let post = Post {
            agent: "sumi-llmd/0.1",
            content_type: "application/json",
            accept: "text/event-stream",
            body: b"{}",
        };
        super::post(&mut s, &url("http://web.test/v1/chat"), &post, &mut out).unwrap();
        assert_eq!(out, b"ok");
        assert_eq!(
            s.got,
            b"POST /v1/chat HTTP/1.1\r\n\
              Host: web.test\r\n\
              User-Agent: sumi-llmd/0.1\r\n\
              Content-Type: application/json\r\n\
              Accept: text/event-stream\r\n\
              Content-Length: 2\r\n\
              Connection: close\r\n\r\n{}"
        );
    }

    /// As [`post`]: the program names itself, and says of a failure not where it was.
    #[test]
    fn get_as_names_the_program_and_not_the_server() {
        let to = url("http://web.test:81/v1/models");
        let asked = |answer| {
            let (mut s, mut out) = (server(answer), Vec::new());
            let result = get_as(&mut s, &to, "sumi-llmd/0.1", "application/json", &mut out);
            (result, out, s.got)
        };
        let (result, out, sent) = asked(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        assert_eq!((result.unwrap().bytes, &out[..]), (2, &b"ok"[..]));
        assert_eq!(
            sent,
            b"GET /v1/models HTTP/1.1\r\n\
              Host: web.test:81\r\n\
              User-Agent: sumi-llmd/0.1\r\n\
              Accept: application/json\r\n\
              Connection: close\r\n\r\n"
        );
        let (result, ..) = asked(b"no\r\n");
        assert_eq!(result, Err(Failure::Failed("not an HTTP/1 answer".into())));
        let (result, out, _) = asked(b"HTTP/1.1 302 Go\r\nLocation: /b\r\n\r\nmove");
        assert_eq!((result.unwrap().status, out.len()), (302, 0));
    }

    /// A question goes to the server it was meant for, and to no other.
    #[test]
    fn post_follows_no_redirect() {
        let mut s = server(
            b"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://other.test/\r\n\
              Content-Length: 4\r\n\r\nmove",
        );
        let mut out = Vec::new();
        let response = super::post(&mut s, &web(), &QUESTION, &mut out).unwrap();
        assert_eq!((response.status, response.bytes), (307, 0));
        assert_eq!(response.location.as_deref(), Some("http://other.test/"));
        assert!(out.is_empty());
    }

    /// An answer that is written as it is thought of is shown as it is written: each piece is
    /// handed on before the connection is asked for, and may wait for, the next.
    #[test]
    fn pieces_reach_the_output_as_they_come() {
        let events = RefCell::new(Vec::new());
        let mut s = Told {
            pieces: VecDeque::from([
                &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"[..],
                b"3\r\none\r\n",
                b"3\r\ntwo\r\n",
                b"0\r\n\r\n",
            ]),
            events: &events,
        };
        let mut out = Noted(&events);
        let response = super::post(&mut s, &web(), &QUESTION, &mut out).unwrap();
        assert_eq!(response.bytes, 6);
        assert_eq!(
            events.into_inner(),
            ["read", "read", "one", "read", "two", "read"]
        );
    }

    /// A server that takes `room` bytes, and then each write fails with `kind`.
    struct Choked<'a> {
        server: Server<'a>,
        room: usize,
        kind: ErrorKind,
    }

    impl Read for Choked<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.server.read(buf)
        }
    }

    impl Write for Choked<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = bytes.len().min(self.room);
            self.room -= n;
            match n {
                0 => Err(self.kind.into()),
                n => self.server.write(&bytes[..n]),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// What [`post`] gives where the server takes only a part of the request and then breaks the
    /// pipe, and what it wrote.
    fn choked(answer: &[u8], fails: Option<ErrorKind>) -> (Result<Response, Failure>, Vec<u8>) {
        let mut out = Vec::new();
        let mut s = Choked {
            server: Server {
                fails,
                ..server(answer)
            },
            room: 100,
            kind: ErrorKind::BrokenPipe,
        };
        let result = super::post(&mut s, &web(), &QUESTION, &mut out);
        assert_eq!(s.server.got.len(), 100);
        (result, out)
    }

    /// A server that refuses a request by its headers need not read the rest.
    #[test]
    fn an_early_refusal_is_the_answer() {
        for (answer, status) in [
            (
                "HTTP/1.1 413 Too Long\r\nContent-Length: 4\r\n\r\nlong",
                413,
            ),
            ("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 401 No\r\n\r\n", 401),
            ("HTTP/1.1 307 Go\r\nLocation: /b\r\n\r\n", 307),
        ] {
            let (result, out) = choked(answer.as_bytes(), Some(ErrorKind::ConnectionReset));
            let response = result.unwrap();
            assert_eq!((response.status, response.bytes), (status, 0));
            assert!(out.is_empty());
        }
    }

    /// Nothing better is known then than why the request could not be sent. A page for a request
    /// that did not come whole answers something else.
    #[test]
    fn a_failed_write_without_a_refusal_is_the_failure() {
        for (answer, fails) in [
            ("", None),
            ("", Some(ErrorKind::ConnectionReset)),
            ("", Some(ErrorKind::TimedOut)),
            ("HTTP/1.1 413 Too", None),
            ("SSH-2.0-OpenSSH_9.9\r\n", None),
            ("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", None),
            ("HTTP/1.1 204 No Content\r\n\r\n", None),
            ("HTTP/1.1 206 Part\r\n\r\nhello", None),
        ] {
            let (result, out) = choked(answer.as_bytes(), fails);
            let why = Failure::Failed("broken pipe".into());
            assert_eq!(result, Err(why), "{answer:?}");
            assert!(out.is_empty(), "{answer:?}");
        }
    }

    /// The first failure is told once, as it was. Nothing reaches the socket after it, also when
    /// it would take it again, as that would leave a gap; but it is still read.
    #[test]
    fn a_half_open_connection_sends_nothing_after_a_failure() {
        let mut s = HalfOpen::new(Choked {
            server: server(b"no"),
            room: 3,
            kind: ErrorKind::TimedOut,
        });
        let pieces = [IoSlice::new(b"d"), IoSlice::new(b"ef")];
        assert_eq!(s.write(b"abcd").unwrap(), 3);
        s.sent().unwrap();
        assert_eq!(s.write_vectored(&pieces).unwrap(), 3);
        s.socket.room = 100;
        assert_eq!(s.write(b"g").unwrap(), 1);
        assert_eq!(s.write_vectored(&pieces).unwrap(), 3);
        s.flush().unwrap();
        assert_eq!(s.sent().unwrap_err().kind(), ErrorKind::TimedOut);
        assert_eq!(s.sent().unwrap_err().kind(), ErrorKind::BrokenPipe);
        assert_eq!(s.socket.server.got, b"abc");
        assert_eq!(io::read_to_string(s).unwrap(), "no");
    }

    /// Records that `rustls` gives at once go to the socket at once.
    #[test]
    fn a_half_open_connection_sends_pieces_together() {
        struct Together(Vec<usize>);
        impl Write for Together {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.write_vectored(&[IoSlice::new(bytes)])
            }

            fn write_vectored(&mut self, pieces: &[IoSlice<'_>]) -> io::Result<usize> {
                self.0.push(pieces.len());
                Ok(pieces.iter().map(|piece| piece.len()).sum())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut s = HalfOpen::new(Together(Vec::new()));
        let pieces = [IoSlice::new(b"a"), IoSlice::new(b"bc")];
        assert_eq!(s.write_vectored(&pieces).unwrap(), 3);
        assert_eq!(s.socket.0, [2]);
    }

    /// The caller knows the server by a name of its own, and may not tell where it is.
    #[test]
    fn a_failed_post_does_not_say_where() {
        const HEAD: &str = "HTTP/1.1 200 OK\r\n";
        let nine = format!("{HEAD}Content-Length: 9\r\n\r\nhello");
        let chunked = format!("{HEAD}Transfer-Encoding: chunked\r\n\r\n5\r\nhel");
        let silent = Some(ErrorKind::TimedOut);
        let failed = |why: &str| Failure::Failed(why.into());
        let to = url("https://10.0.2.2:8080/v1");
        for (answer, fails, why) in [
            (
                "",
                None,
                failed("the server closed the connection without an answer"),
            ),
            (
                HEAD,
                None,
                failed("the server closed the connection within the headers"),
            ),
            (HEAD, silent, failed("Operation timed out")),
            ("no\r\n", None, failed("not an HTTP/1 answer")),
            (
                "HTTP/1.1 206 Part\r\n\r\n",
                None,
                failed("the server sent only a part of it (206)"),
            ),
            (&nine, silent, failed("timed out, after 5 of 9 bytes")),
            (
                &nine,
                None,
                Failure::CutShort("ended early, after 5 of 9 bytes".into()),
            ),
            (&chunked, None, failed("ended early, after 3 bytes")),
        ] {
            let mut s = Server {
                fails,
                ..server(answer.as_bytes())
            };
            let result = super::post(&mut s, &to, &QUESTION, &mut Vec::new());
            assert_eq!(result, Err(why), "{answer:?}");
        }
        let mut s = Broken(b"", rustls::Error::DecryptError);
        assert_eq!(
            super::post(&mut s, &to, &QUESTION, &mut Vec::new()),
            Err(failed(
                "the secure connection failed: cannot decrypt peer's message"
            ))
        );
    }

    const QUESTION: Post<'_> = Post {
        agent: "sumi-llmd/0.1",
        content_type: "application/json",
        accept: "text/event-stream",
        body: b"{}",
    };

    /// A server that gives one of the `pieces` a read, and tells `events` of each.
    struct Told<'a> {
        pieces: VecDeque<&'static [u8]>,
        events: &'a RefCell<Vec<String>>,
    }

    impl Read for Told<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.events.borrow_mut().push("read".into());
            let piece = self.pieces.pop_front().unwrap_or_default();
            buf[..piece.len()].copy_from_slice(piece);
            Ok(piece.len())
        }
    }

    impl Write for Told<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// An output that tells of each piece it gets.
    struct Noted<'a>(&'a RefCell<Vec<String>>);

    impl Write for Noted<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let piece = String::from_utf8(bytes.to_vec()).unwrap();
            self.0.borrow_mut().push(piece);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    // Answers.

    /// The same body in each of the ways it can come, in pieces of any size.
    #[test]
    fn bodies_by_length_chunked_and_close() {
        for answer in [
            "HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello world",
            // What follows is not the body's.
            "HTTP/1.1 200 OK\r\ncontent-length:11 \r\n\r\nhello worldHTTP/1.1",
            "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nContent-Length: 11\r\n\r\nhello world",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n\
             6\r\nhello \r\n005;a=\"b\"\r\nworld\r\n0\r\nTrailer: x\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nB \r\nhello world\r\n0\r\n",
            "HTTP/1.0 200 OK\r\nServer: x\r\n\r\nhello world",
            // Bare line ends, and no reason.
            "HTTP/1.1 200\nContent-Length: 11\n\nhello world",
            // Answers before the final one.
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: x\r\n\r\n\
             HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello world",
        ] {
            for piece in [1, 2, 3, 7, usize::MAX] {
                let mut server = Server {
                    piece,
                    ..server(answer.as_bytes())
                };
                let mut out = Vec::new();
                let response = get(&mut server, &web(), &mut out)
                    .unwrap_or_else(|why| panic!("{answer:?} by {piece}: {why:?}"));
                assert_eq!((response.status, response.bytes), (200, 11), "{answer:?}");
                assert_eq!(out, b"hello world", "{answer:?} by {piece}");
            }
        }
    }

    /// A body longer than any buffer comes whole, and its bytes are counted.
    #[test]
    fn a_long_body_comes_whole() {
        let body: Vec<u8> = (0..200_000u32).flat_map(u32::to_le_bytes).collect();
        let mut chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for chunk in body.chunks(70_001) {
            chunked.extend(format!("{:x}\r\n", chunk.len()).bytes());
            chunked.extend(chunk);
            chunked.extend(b"\r\n");
        }
        chunked.extend(b"0\r\n\r\n");
        let mut plain =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        plain.extend(&body);
        for answer in [chunked, plain] {
            let (response, out) = got(&answer);
            assert_eq!(response.unwrap().bytes, body.len() as u64);
            assert!(out == body);
        }
    }

    #[test]
    fn answers_without_a_body() {
        // 204 has none, whatever its headers say; what follows is not taken for one.
        let (response, out) = got(b"HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\nhello");
        let response = response.unwrap();
        assert_eq!((response.status, response.bytes), (204, 0));
        assert!(out.is_empty());
        // One that is not 2xx is not saved, nor waited for: it is not all here.
        for answer in [
            "HTTP/1.1 304 Not Modified\r\nContent-Length: 5\r\n\r\n",
            "HTTP/1.1 404 Not Found\r\nContent-Length: 50\r\n\r\nno such",
            "HTTP/1.1 500 Oh\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhe",
            // Never asked for, and what follows would not be HTTP.
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\n\r\nxxxx",
        ] {
            let (response, out) = got(answer.as_bytes());
            let response = response.unwrap();
            assert_eq!(response.status.to_string(), answer[9..12]);
            assert_eq!((response.bytes, out.len()), (0, 0), "{answer:?}");
        }
    }

    #[test]
    fn fetch_refuses_bad_responses() {
        let with = |headers: &str| refused(format!("HTTP/1.1 200 OK\r\n{headers}\r\n").as_bytes());
        let no_status = "not an HTTP/1 answer";
        for answer in [
            "hello\r\n\r\n",
            "\r\n\r\n",
            "SSH-2.0-OpenSSH_9.9\r\n",
            "HTTP/2 200\r\n\r\n",
            "HTTP/1.1 20\r\n\r\n",
            "HTTP/1.1 2000 OK\r\n\r\n",
            "HTTP/1.1 +20 OK\r\n\r\n",
            "HTTP/1.1 099 OK\r\n\r\n",
            "HTTP/1.1  200 OK\r\n\r\n",
            "HTTP/1.x 200 OK\r\n\r\n",
        ] {
            assert_eq!(refused(answer.as_bytes()), no_status, "{answer:?}");
        }
        for length in [
            "-1",
            "+5",
            "",
            "five",
            "5, 5",
            "0x5",
            "5 5",
            "18446744073709551616",
            "99999999999999999999999999",
        ] {
            assert_eq!(
                with(&format!("Content-Length: {length}\r\n")),
                format!("a bad Content-Length: {length}")
            );
        }
        assert_eq!(
            with("Content-Length: 5\r\nContent-Length: 6\r\n"),
            "two different Content-Length headers"
        );
        assert_eq!(
            with("Content-Length: 5\r\nTransfer-Encoding: chunked\r\n"),
            "both a Content-Length and a Transfer-Encoding header"
        );
        for coding in ["gzip, chunked", "identity", "", "chunked, chunked"] {
            assert_eq!(
                with(&format!("Transfer-Encoding: {coding}\r\n")),
                format!("Transfer-Encoding {coding} is not supported")
            );
        }
        assert_eq!(
            with("Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n"),
            "more than one Transfer-Encoding header"
        );
        for header in [
            "no colon",
            ": x",
            " folded: x",
            "Content-Length : 5",
            "a b: x",
        ] {
            assert_eq!(
                with(&format!("{header}\r\n")),
                "a bad header line",
                "{header}"
            );
        }
        // Only a part, which was not asked for.
        assert_eq!(
            refused(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\n\r\nx"),
            "the server sent only a part of it (206)"
        );
        // The end inside the headers.
        assert_eq!(
            refused(b""),
            "the server closed the connection without an answer"
        );
        assert_eq!(
            refused(b"HTTP/1.1 200 OK\r\nContent-Le"),
            "the server closed the connection within the headers"
        );
    }

    #[test]
    fn bad_chunks_are_refused() {
        for (chunks, why) in [
            ("x\r\n", "a bad chunk size"),
            ("\r\n", "a bad chunk size"),
            ("-5\r\n", "a bad chunk size"),
            ("+5\r\n", "a bad chunk size"),
            ("0x5\r\n", "a bad chunk size"),
            ("5 5\r\n", "a bad chunk size"),
            (";a=b\r\n", "a bad chunk size"),
            // 17 digits, also when the number would fit.
            ("10000000000000000\r\n", "a bad chunk size"),
            ("00000000000000005\r\nhello\r\n", "a bad chunk size"),
        ] {
            let answer = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunks}");
            assert_eq!(refused(answer.as_bytes()), why, "{chunks:?}");
        }
        // More in a chunk than it said.
        let (result, out) =
            got(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello!\r\n0\r\n");
        assert_eq!(
            result,
            Err(Failure::Failed(
                "http://web.test/: a chunk longer than its size".into()
            ))
        );
        assert_eq!(out, b"hello");
    }

    /// Gives `start` and then `again` without end, and counts what is read.
    struct Endless<'a> {
        start: &'a [u8],
        again: &'a [u8],
        given: usize,
    }

    impl Read for Endless<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert!(self.given < 1 << 20, "it reads on and on");
            for b in buf.iter_mut() {
                *b = match self.start.get(self.given) {
                    Some(b) => *b,
                    None => self.again[(self.given - self.start.len()) % self.again.len()],
                };
                self.given += 1;
            }
            Ok(buf.len())
        }
    }

    impl Write for Endless<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn endless_answers_are_given_up() {
        let over = "the headers are longer than 8192 bytes";
        for (start, again, why) in [
            ("", "x", over),
            ("HTTP/1.1 200 ", "x", over),
            ("HTTP/1.1 200 OK\r\n", "a: b\r\n", over),
            ("HTTP/1.1 200 OK\r\na: ", "x", over),
            // Together, not each.
            ("", "HTTP/1.1 100 Continue\r\n\r\n", over),
            (
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
                "1",
                "a bad chunk size",
            ),
            (
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;",
                "x",
                "a bad chunk size",
            ),
        ] {
            let mut server = Endless {
                start: start.as_bytes(),
                again: again.as_bytes(),
                given: 0,
            };
            let result = get(&mut server, &web(), &mut Vec::new());
            let why = format!("http://web.test/: {why}");
            assert_eq!(result, Err(Failure::Failed(why)), "{start:?}");
            assert!(server.given <= 64 * 1024, "{start:?}: {}", server.given);
        }
    }

    /// The limit is what it says: 8 KiB of headers are taken, a byte more is not.
    #[test]
    fn headers_of_8_kib_are_taken() {
        let answer = |bytes: usize| {
            let (start, end) = ("HTTP/1.1 204 No\r\nPad: ", "\r\n\r\n");
            let pad = "x".repeat(bytes - start.len() - end.len());
            format!("{start}{pad}{end}")
        };
        assert_eq!(got(answer(8192).as_bytes()).0.unwrap().status, 204);
        assert_eq!(
            refused(answer(8193).as_bytes()),
            "the headers are longer than 8192 bytes"
        );
    }

    /// Whatever byte an answer stops at, it is never taken for a whole one; and only of a body
    /// whose length is known is the start good for anything.
    #[test]
    fn an_early_end_is_never_success() {
        for (answer, length) in [
            (
                "HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello world",
                true,
            ),
            // The last chunk is known once its line has ended.
            (
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                 6\r\nhello \r\n5\r\nworld\r\n0\r\n",
                false,
            ),
        ] {
            let headers = answer.find("\r\n\r\n").unwrap() + 4;
            for end in 0..answer.len() {
                let (result, out) = got(&answer.as_bytes()[..end]);
                match result {
                    Err(Failure::Failed(_)) if end < headers => assert!(out.is_empty()),
                    Err(Failure::CutShort(_)) if end >= headers && length => {}
                    Err(Failure::Failed(_)) if end >= headers && !length => {}
                    other => panic!("{:?}: {other:?}", &answer[..end]),
                }
                assert!(b"hello world".starts_with(&out));
            }
            assert_eq!(got(answer.as_bytes()).0.unwrap().bytes, 11);
        }
    }

    #[test]
    fn an_early_end_says_how_much_came() {
        let ended = |answer: &str| got(answer.as_bytes());
        let cut_short = |why: &str| Err(Failure::CutShort(format!("http://web.test/: {why}")));
        assert_eq!(
            ended("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhello"),
            (
                cut_short("ended early, after 5 of 10 bytes"),
                b"hello".to_vec()
            )
        );
        // A length nobody could store is only a promise.
        assert_eq!(
            ended("HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551615\r\n\r\nhello").0,
            cut_short("ended early, after 5 of 18446744073709551615 bytes")
        );
        for chunks in [
            "5\r\nhello",
            "5\r\nhello\r\n",
            "f\r\nhello",
            "5\r\nhello\r\n5",
        ] {
            assert_eq!(
                ended(&format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunks}"
                )),
                (failed("ended early, after 5 bytes"), b"hello".to_vec()),
                "{chunks:?}"
            );
        }
    }

    /// Review Focus 5: `rustls` fails with `UnexpectedEof` where a connection ended without TLS's
    /// own end. A body that came whole does not need that end, and one without a length does.
    #[test]
    fn an_end_that_tls_did_not_announce() {
        let web = url("https://web.test/");
        let ended = |answer: &str| {
            let mut server = Server {
                fails: Some(ErrorKind::UnexpectedEof),
                ..server(answer.as_bytes())
            };
            let mut out = Vec::new();
            let result = get(&mut server, &web, &mut out);
            (result.map(|response| response.bytes), out)
        };
        for whole in [
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n",
        ] {
            assert_eq!(ended(whole), (Ok(5), b"hello".to_vec()), "{whole:?}");
        }
        let after = "https://web.test/: ended early, after";
        assert_eq!(
            ended("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello").0,
            Err(Failure::CutShort(format!("{after} 5 of 9 bytes")))
        );
        for open in [
            "HTTP/1.1 200 OK\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0",
        ] {
            let why = format!("{after} 5 bytes");
            assert_eq!(ended(open).0, Err(Failure::Failed(why)), "{open:?}");
        }
        for (head, how) in [
            ("", "without an answer"),
            ("HTTP/1.1 200", "within the headers"),
            ("HTTP/1.1 200 OK\r\nContent-Le", "within the headers"),
        ] {
            let why = format!("https://web.test/: the server closed the connection {how}");
            assert_eq!(ended(head).0, Err(Failure::Failed(why)), "{head:?}");
        }
    }

    /// A connection whose reads fail as `rustls`'s do.
    struct Broken<'a>(&'a [u8], rustls::Error);

    impl Read for Broken<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.read(buf)? {
                0 => Err(io::Error::new(ErrorKind::InvalidData, self.1.clone())),
                n => Ok(n),
            }
        }
    }

    impl Write for Broken<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Also after the handshake, before the answer and within the page.
    #[test]
    fn a_failure_of_tls_has_its_own_words() {
        for answer in ["", "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello"] {
            let mut server = Broken(answer.as_bytes(), rustls::Error::DecryptError);
            assert_eq!(
                get(&mut server, &url("https://web.test/a"), &mut Vec::new()),
                Err(Failure::Failed(
                    "web.test: the secure connection failed: cannot decrypt peer's message".into()
                ))
            );
        }
    }

    /// What the person reads of a handshake that gets `answer` and then the end, or `fails`.
    fn handshake(answer: &[u8], fails: Option<ErrorKind>, host: &str) -> String {
        let config = ClientConfig::builder_with_provider(sumi_tls::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth();
        let server = Server {
            fails,
            ..server(answer)
        };
        secure(server, Arc::new(config), host)
            .map(drop)
            .unwrap_err()
    }

    #[test]
    fn a_handshake_that_fails_says_why() {
        for (fails, why) in [
            (None, "the secure connection failed: the server ended it"),
            (
                Some(ErrorKind::ConnectionReset),
                "the secure connection failed: Connection reset by peer",
            ),
            (Some(ErrorKind::TimedOut), "Operation timed out"),
            (Some(ErrorKind::WouldBlock), "Operation timed out"),
        ] {
            // Before an answer, and within one.
            for answer in [&b""[..], b"\x16\x03\x03\x00\x7a\x02"] {
                assert_eq!(handshake(answer, fails, "a"), why, "{answer:?} {fails:?}");
            }
        }
        // A server that knows no TLS.
        assert_eq!(
            handshake(b"HTTP/1.1 400 Bad Request\r\n\r\n", None, "a"),
            "the secure connection failed: received corrupt message of type InvalidContentType"
        );
        // A name no certificate can have.
        assert_eq!(
            handshake(b"", None, "a-.test"),
            "the secure connection failed: invalid dns name"
        );
    }

    /// `std`'s sockets say either of the two when a wait is over.
    #[test]
    fn a_silent_server_times_out() {
        for kind in [ErrorKind::WouldBlock, ErrorKind::TimedOut] {
            // Also where the end of the body was to be the connection's.
            for (answer, why) in [
                ("", "Operation timed out"),
                ("HTTP/1.1 200 OK\r\n", "Operation timed out"),
                ("HTTP/1.1 200 OK\r\n\r\nhello", "timed out, after 5 bytes"),
                (
                    "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello",
                    "timed out, after 5 of 9 bytes",
                ),
            ] {
                let mut server = Server {
                    fails: Some(kind),
                    ..server(answer.as_bytes())
                };
                assert_eq!(get(&mut server, &web(), &mut Vec::new()), failed(why));
            }
        }
    }

    /// A connection where each read gives the next of these; one more read fails the test.
    struct Reads(VecDeque<io::Result<&'static [u8]>>);

    impl Read for Reads {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let piece = self.0.pop_front().expect("one read too many")?;
            buf[..piece.len()].copy_from_slice(piece);
            Ok(piece.len())
        }
    }

    impl Write for Reads {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// `rustls` says `WouldBlock` without a wait where it refused a TLS 1.2 server a new
    /// handshake. The page may come after that.
    #[test]
    fn a_refusal_of_rustls_is_no_timeout() {
        let refusal = || Err(ErrorKind::WouldBlock.into());
        let mut server = Reads(VecDeque::from([
            refusal(),
            Ok(&b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello"[..]),
            refusal(),
            Ok(b" you"),
        ]));
        let mut out = Vec::new();
        let result = get(&mut server, &web(), &mut out);
        assert_eq!(result.map(|response| response.bytes), Ok(9));
        assert_eq!(out, b"hello you");
    }

    /// Where the system's sockets say `WouldBlock`, the wait is over, and there is no second one.
    #[test]
    fn a_wait_that_is_over_is_not_repeated() {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let over = socket.recv(&mut [0]).unwrap_err();
        assert_eq!(over.kind(), ErrorKind::WouldBlock);
        let mut server = Reads(VecDeque::from([Err(over)]));
        assert_eq!(
            get(&mut server, &web(), &mut Vec::new()),
            failed("Operation timed out")
        );
    }

    #[test]
    fn a_reset_is_a_failure() {
        for answer in ["", "HTTP/1.1 200 OK\r\n\r\nhello"] {
            let mut server = Server {
                fails: Some(ErrorKind::ConnectionReset),
                ..server(answer.as_bytes())
            };
            assert_eq!(
                get(&mut server, &web(), &mut Vec::new()),
                Err(Failure::Failed(
                    "http://web.test/: Connection reset by peer".into()
                ))
            );
        }
    }

    /// Takes a few bytes, and then has no room.
    struct Full(usize);

    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = bytes.len().min(self.0);
            self.0 -= n;
            match n {
                0 => Err(ErrorKind::StorageFull.into()),
                n => Ok(n),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn output_that_fails_is_told_apart() {
        for answer in [
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n",
        ] {
            assert_eq!(
                get(&mut server(answer.as_bytes()), &web(), &mut Full(3)),
                Err(Failure::Output("no space".into())),
                "{answer:?}"
            );
        }
    }

    /// What the server wrote cannot drive the terminal, nor fill it.
    #[test]
    fn server_text_is_made_plain() {
        let (response, _) = got(b"HTTP/1.1 404 No\x1b[2J\x07t\x9b h\xc3\xa9re\t\rx \r\n\r\n");
        assert_eq!(response.unwrap().reason, "No?[2J?t? h?re??x");
        assert_eq!(
            refused(b"HTTP/1.1 200 OK\r\nContent-Length: \x1b[2J\r\n\r\n"),
            "a bad Content-Length: ?[2J"
        );
    }

    /// A caller that may not tell the server's name looks for it in these texts, and would not find
    /// the start of it.
    #[test]
    fn server_text_is_cut_between_words() {
        // 190 characters.
        let start = "a ".repeat(95);
        for (text, shown) in [
            (
                format!("{start}localhost is not here"),
                format!("{}...", start.trim_end()),
            ),
            // The word ends where the room does, or one character later.
            (
                format!("{start}1234567 and more"),
                format!("{start}1234567..."),
            ),
            (
                format!("{start}12345678 and more"),
                format!("{}...", start.trim_end()),
            ),
            (format!("a{}b", " ".repeat(300)), "a...".into()),
            ("localhost".repeat(500), "...".into()),
            // Nothing is cut: 200 characters, and a text with dots of its own.
            (format!("{start}1234567890"), format!("{start}1234567890")),
            ("Loading model...".into(), "Loading model...".into()),
        ] {
            let (response, _) = got(format!("HTTP/1.1 404 {text}\r\n\r\n").as_bytes());
            assert_eq!(response.unwrap().reason, shown);
            let with =
                |name| refused(format!("HTTP/1.1 200 OK\r\n{name}: {text}\r\n\r\n").as_bytes());
            assert_eq!(
                with("Content-Length"),
                format!("a bad Content-Length: {shown}")
            );
            assert_eq!(
                with("Transfer-Encoding"),
                format!("Transfer-Encoding {shown} is not supported")
            );
        }
    }

    // Redirects.

    fn redirect(to: &str) -> Vec<u8> {
        format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 4\r\n\r\nmove").into()
    }

    const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";

    /// What a [`fetch`] of `first` gives when each connection gets the next of `answers`, what
    /// it wrote, and where it connected to.
    fn fetched(
        first: &str,
        answers: &[Vec<u8>],
    ) -> (Result<Response, Failure>, Vec<u8>, Vec<String>) {
        let mut answers: VecDeque<Server<'_>> = answers.iter().map(|a| server(a)).collect();
        let (mut out, mut asked) = (Vec::new(), Vec::new());
        let connect = |url: &Url| {
            asked.push(url.to_string());
            answers.pop_front().ok_or_else(|| "one too many".into())
        };
        let result = fetch(&url(first), connect, &mut out);
        (result, out, asked)
    }

    #[test]
    fn redirects_stop_at_five() {
        let to = |n: usize| -> Vec<Vec<u8>> {
            (1..=n)
                .map(|n| redirect(&format!("http://{n}.test/")))
                .collect()
        };
        let mut five = to(5);
        five.push(OK.to_vec());
        let (response, out, asked) = fetched("http://0.test/", &five);
        let response = response.unwrap();
        assert_eq!((response.status, response.bytes), (200, 5));
        // Only the last answer's body.
        assert_eq!(out, b"hello");
        assert_eq!(response.url.to_string(), "http://5.test/");
        let all: Vec<String> = (0..=5).map(|n| format!("http://{n}.test/")).collect();
        assert_eq!(asked, all);

        let mut six = to(6);
        six.push(OK.to_vec());
        let (result, out, asked) = fetched("http://0.test/", &six);
        assert_eq!(result, Err(Failure::Failed("too many redirects".into())));
        assert_eq!((out.len(), asked), (0, all));
    }

    #[test]
    fn a_redirect_to_https_is_followed() {
        let answers = [redirect("https://b/x"), redirect("/y"), OK.to_vec()];
        let (response, out, asked) = fetched("http://a/", &answers);
        assert_eq!(response.unwrap().status, 200);
        assert_eq!(out, b"hello");
        assert_eq!(asked, ["http://a/", "https://b/x", "https://b/y"]);
    }

    /// The rest of the way would be open to whoever controls the network. Nobody is asked.
    #[test]
    fn a_redirect_away_from_https_is_refused() {
        for (first, answers) in [
            ("https://a/", vec![redirect("http://b/")]),
            (
                "http://c/",
                vec![redirect("https://a/"), redirect("HTTP://b")],
            ),
        ] {
            let count = answers.len();
            let answers = [answers, vec![OK.to_vec()]].concat();
            let (result, out, asked) = fetched(first, &answers);
            let why = "https://a/: refused a redirect to http://b/, which is not encrypted";
            assert_eq!(result, Err(Failure::Failed(why.into())));
            assert_eq!((out.len(), asked.len()), (0, count));
        }
    }

    /// A Location is a URL like any other: it adds nothing to the next request.
    #[test]
    fn a_bad_location_is_refused() {
        for location in [
            "/a b",
            "http://b/\x1b[2J",
            "http://b/a\rX: y",
            "/\u{e9}",
            "ftp://b/",
        ] {
            let (result, _, asked) = fetched("http://a/", &[redirect(location), OK.to_vec()]);
            let Err(Failure::Failed(why)) = result else {
                panic!("{location:?}: {result:?}");
            };
            assert!(why.bytes().all(|b| (b' '..=b'~').contains(&b)), "{why:?}");
            assert_eq!(asked.len(), 1, "{location:?}");
        }
        let two = b"HTTP/1.1 302 Found\r\nLocation: /a\r\nLocation: /b\r\n\r\n";
        assert_eq!(
            fetched("http://a/", &[two.to_vec()]).0,
            Err(Failure::Failed(
                "http://a/: two different Location headers".into()
            ))
        );
    }

    /// However long a Location is, what is said of it fits a few lines.
    #[test]
    fn long_locations_are_shown_short() {
        let long = "x".repeat(7000);
        let digits = "9".repeat(7000);
        for location in [
            format!("http://{long}/"),
            format!("http://{long}!/"),
            format!("http://{digits}/"),
            format!("http://{}/", "9".repeat(250)),
            format!("http://b:{digits}/"),
            format!("http://b:{long}/"),
            format!("http://b/{long} "),
            format!("http:///{long}"),
            format!("{long}://b/"),
            // Refused only when it is asked for.
            format!("http://b/{long}"),
            format!("/{long}"),
        ] {
            let answers = [
                redirect(&location),
                b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n".to_vec(),
            ];
            let Err(Failure::Failed(why)) = fetched("http://a/", &answers).0 else {
                panic!("{location}");
            };
            assert!(why.len() <= 500, "{}: {why}", why.len());
        }
        // The request has all of it.
        let mut server = server(OK);
        let asked = url(&format!("http://b/{long}"));
        get(&mut server, &asked, &mut Vec::new()).unwrap();
        let start = format!("GET /{long} HTTP/1.1\r\n");
        assert!(server.got.starts_with(start.as_bytes()));
    }

    /// The person typed another URL than the one that is wrong.
    #[test]
    fn a_refused_redirect_names_its_page() {
        let answers = [redirect("http://b/c"), redirect("ftp://d/")];
        assert_eq!(
            fetched("http://a/", &answers).0,
            Err(Failure::Failed(
                "http://b/c: a bad redirect: ftp://d/: not an http:// or https:// URL".into()
            ))
        );
    }

    #[test]
    fn only_a_redirect_with_a_location_is_followed() {
        for status in [301, 302, 303, 307, 308] {
            let answer = format!("HTTP/1.1 {status} X\r\nLocation: /b\r\n\r\n").into_bytes();
            let (response, _, asked) = fetched("http://a/", &[answer, OK.to_vec()]);
            assert_eq!(response.unwrap().status, 200);
            assert_eq!(asked, ["http://a/", "http://a/b"]);
        }
        for answer in [
            "HTTP/1.1 302 Found\r\n\r\n",
            "HTTP/1.1 300 Multiple Choices\r\nLocation: /b\r\n\r\n",
            "HTTP/1.1 304 Not Modified\r\nLocation: /b\r\n\r\n",
            "HTTP/1.1 201 Created\r\nLocation: /b\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 404 Not Found\r\nLocation: /b\r\n\r\n",
        ] {
            let (response, _, asked) = fetched("http://a/", &[answer.into(), OK.to_vec()]);
            assert_eq!(response.unwrap().status.to_string(), answer[9..12]);
            assert_eq!(asked.len(), 1, "{answer:?}");
        }
    }

    /// RFC 3986 §5.4's examples, those `http` can have.
    #[test]
    fn locations_are_relative_to_the_url() {
        let from = url("http://a:81/b/c/d?q/r");
        for (reference, to) in [
            ("http://g/h", "http://g/h"),
            ("//g", "http://g/"),
            ("/g", "http://a:81/g"),
            ("g", "http://a:81/b/c/g"),
            ("./g", "http://a:81/b/c/g"),
            ("g/", "http://a:81/b/c/g/"),
            ("g?y", "http://a:81/b/c/g?y"),
            ("g?y/./x", "http://a:81/b/c/g?y/./x"),
            ("g#s/../x", "http://a:81/b/c/g"),
            ("?y", "http://a:81/b/c/d?y"),
            ("#s", "http://a:81/b/c/d?q/r"),
            ("", "http://a:81/b/c/d?q/r"),
            (".", "http://a:81/b/c/"),
            ("./", "http://a:81/b/c/"),
            ("..", "http://a:81/b/"),
            ("../g", "http://a:81/b/g"),
            ("../..", "http://a:81/"),
            ("../../../g", "http://a:81/g"),
            ("/./g", "http://a:81/g"),
            ("/../g", "http://a:81/g"),
            ("..g", "http://a:81/b/c/..g"),
            ("g/./h", "http://a:81/b/c/g/h"),
            ("g/../h", "http://a:81/b/c/h"),
            // A colon after the first / starts no scheme.
            ("./g:h", "http://a:81/b/c/g:h"),
            ("/g:h", "http://a:81/g:h"),
            ("?u=http://x/", "http://a:81/b/c/d?u=http://x/"),
        ] {
            let joined = from.join(reference).map(|url| url.to_string());
            assert_eq!(joined, Ok(to.into()), "{reference}");
        }
        // The page's own scheme and port.
        let from = url("https://a/b?q");
        for (reference, to) in [
            ("/x", "https://a/x"),
            ("x", "https://a/x"),
            ("?q", "https://a/b?q"),
            ("//host/x", "https://host/x"),
            ("http://a/x", "http://a/x"),
        ] {
            let joined = from.join(reference).map(|url| url.to_string());
            assert_eq!(joined, Ok(to.into()), "{reference}");
        }
        assert!(from.join("mailto:g").is_err());
        assert!(from.join("http:g").is_err());
    }

    #[test]
    fn a_failed_connection_is_told_as_it_is() {
        let connect = |_: &Url| Err::<Server<'_>, _>("no way".into());
        assert_eq!(
            fetch(&web(), connect, &mut Vec::new()),
            Err(Failure::Failed("no way".into()))
        );
    }

    // Errors.

    /// Every kind the tools name gets its word (ruling L17, Task 5 M1); any other error is its
    /// own text, lower-cased, without the OS's ` (os error N)`.
    #[test]
    fn reasons_name_every_kind() {
        for (kind, word) in [
            (ErrorKind::NotFound, "not found"),
            (ErrorKind::PermissionDenied, "permission denied"),
            (ErrorKind::NotADirectory, "not a directory"),
            (ErrorKind::IsADirectory, "is a directory"),
            (ErrorKind::StorageFull, "no space"),
            (ErrorKind::AlreadyExists, "exists"),
            (ErrorKind::DirectoryNotEmpty, "not empty"),
        ] {
            assert_eq!(reason(&io::Error::from(kind)), word, "{kind:?}");
        }
        assert_eq!(
            reason(&io::Error::other("Device Gone (os error 19)")),
            "device gone"
        );
        assert_eq!(reason(&io::Error::other("Odd (os error")), "odd (os error");
        // A raw OS error of another kind: its text, without the number.
        let raw = reason(&io::Error::from_raw_os_error(5));
        assert!(!raw.contains("os error"), "{raw}");
        assert_eq!(raw, raw.to_lowercase());
    }
}
