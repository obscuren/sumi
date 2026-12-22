//! The pages of the network tools' guest checks (phase 11 milestone 4, Task 12): what an HTTP
//! server answers to a request, good and bad, as one value, so that a server only has to send
//! it. `httpfake` serves them in the guest on 127.0.0.1:80, and xtask's host server at
//! 10.0.2.101:80 (`xtask/src/net.rs`): both include this file, so the two cannot differ, and
//! xtask's tests run it on the host.
//!
//! - `/hello`: `302` to `/page`.
//! - `/page`: [`PAGE`].
//! - `/bytes/N`: the first N bytes of [`super::pattern`], by their length.
//! - `/chunked/N`: the same in chunks, with no length.
//! - `/early`: [`PART`] bytes of the [`WHOLE`] it promised, then the connection ends.
//! - `/cut`: one chunk of [`PART`] bytes, then the connection ends with no last chunk.
//! - `/silent`: as `/early`, but the connection stays and nothing more comes.
//! - `/secure`: `302` to an `https` page of this machine, where nothing listens.
//! - anything else: `404`.

extern crate alloc;

use self::alloc::format;
use self::alloc::string::String;
use self::alloc::vec::Vec;

use super::pattern;

/// The page `/page`.
pub const PAGE: &str = "sumi fetch ok\n";
/// What the pages that fail promise to send, and what they do send.
pub const WHOLE: usize = 200;
pub const PART: usize = 100;
/// The most bytes `/bytes/N` and `/chunked/N` give.
const MOST: usize = 1 << 20;
/// The bytes of a chunk: no divisor or multiple of the sizes anyone reads or writes at once, so
/// that chunks end in the middle of what a read gives.
const CHUNK: usize = 5000;
/// The most bytes of a request.
const REQUEST_MAX: usize = 4096;

/// What follows an answer's bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// It was whole: the connection may go on or end.
    Whole,
    /// The connection must end: that is what is wrong with it.
    End,
    /// Nothing, until the other side goes.
    Silence,
}

/// What a request is answered with.
pub struct Answer {
    pub bytes: Vec<u8>,
    pub then: Then,
}

/// What `got`, all that came so far, holds.
pub enum Request<'a> {
    /// Not a whole request yet.
    Partial,
    /// A `GET` of this path, and the bytes it takes of `got`: `httpfake`, which answers one
    /// request a connection, has no use for them.
    Get(&'a str, #[allow(dead_code)] usize),
    /// Nothing these pages answer.
    Bad,
}

/// Reads the first request in `got`: its first line, up to the empty line after its headers.
pub fn request(got: &[u8]) -> Request<'_> {
    const END: &[u8] = b"\r\n\r\n";
    let Some(headers) = got.windows(END.len()).position(|w| w == END) else {
        return if got.len() < REQUEST_MAX {
            Request::Partial
        } else {
            Request::Bad
        };
    };
    let path = core::str::from_utf8(&got[..headers])
        .ok()
        .and_then(|text| text.lines().next())
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|rest| rest.strip_suffix(" HTTP/1.1"));
    match path {
        Some(path) => Request::Get(path, headers + END.len()),
        None => Request::Bad,
    }
}

/// The answer to a `GET` of `path`.
pub fn answer(path: &str) -> Answer {
    let count = |text: &str| text.parse().ok().filter(|&n: &usize| n <= MOST);
    if let Some(n) = path.strip_prefix("/bytes/").and_then(count) {
        return whole("200 OK", "", &pattern::first(n).collect::<Vec<u8>>());
    }
    if let Some(n) = path.strip_prefix("/chunked/").and_then(count) {
        let mut bytes = chunked_head();
        for chunk in pattern::first(n).collect::<Vec<u8>>().chunks(CHUNK) {
            put_chunk(&mut bytes, chunk);
        }
        put_chunk(&mut bytes, &[]);
        return Answer {
            bytes,
            then: Then::Whole,
        };
    }
    match path {
        "/hello" => whole("302 Found", "Location: /page\r\n", b""),
        "/page" => whole("200 OK", "", PAGE.as_bytes()),
        "/early" => part(Then::End),
        "/silent" => part(Then::Silence),
        "/cut" => {
            let mut bytes = chunked_head();
            put_chunk(&mut bytes, &pattern::first(PART).collect::<Vec<u8>>());
            Answer {
                bytes,
                then: Then::End,
            }
        }
        "/secure" => whole("302 Found", "Location: https://127.0.0.1/page\r\n", b""),
        _ => whole("404 Not Found", "", b"no such page\n"),
    }
}

fn whole(status: &str, headers: &str, body: &[u8]) -> Answer {
    let head = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n",
        body.len()
    );
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    Answer {
        bytes,
        then: Then::Whole,
    }
}

/// [`PART`] bytes of a page of [`WHOLE`].
fn part(then: Then) -> Answer {
    let mut bytes = format!("HTTP/1.1 200 OK\r\nContent-Length: {WHOLE}\r\n\r\n").into_bytes();
    bytes.extend(pattern::first(PART));
    Answer { bytes, then }
}

fn chunked_head() -> Vec<u8> {
    String::from("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").into_bytes()
}

/// Adds `chunk` to a chunked body; an empty one ends it.
fn put_chunk(to: &mut Vec<u8>, chunk: &[u8]) {
    to.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
    to.extend_from_slice(chunk);
    to.extend_from_slice(b"\r\n");
}
