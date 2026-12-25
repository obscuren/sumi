//! The server against clients on this computer.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::str;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use super::*;

/// Long enough for any machine: only a failure takes it.
const LONG: Duration = Duration::from_secs(60);

/// A connection to the server, and the line that it logs at the end.
fn client() -> (TcpStream, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client.set_read_timeout(Some(LONG)).unwrap();
    let (server, _) = listener.accept().unwrap();
    let (log, line) = channel();
    thread::spawn(move || log.send(serve(server)));
    (client, line)
}

fn post(body: &str) -> String {
    format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:8081\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// A question as `llmd` sends one.
fn asking(question: &str) -> String {
    let question = serde_json::Value::from(question);
    post(&format!(
        r#"{{"model":"fake","messages":[{{"role":"user","content":{question}}}],"stream":true}}"#
    ))
}

/// All that comes back for `request`, and what is logged.
fn exchange(request: &str) -> (String, String) {
    let (mut client, line) = client();
    client.write_all(request.as_bytes()).unwrap();
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).unwrap();
    drop(client);
    (
        String::from_utf8(answer).unwrap(),
        line.recv_timeout(LONG).unwrap(),
    )
}

/// The text of the events in `answer`, and whether it was said to be whole.
fn said(answer: &str) -> (String, bool) {
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    let mut text = String::new();
    let mut whole = false;
    for event in body.split_terminator("\n\n") {
        let data = event.strip_prefix("data: ").unwrap();
        if data == "[DONE]" {
            continue;
        }
        let data: serde_json::Value = serde_json::from_str(data).unwrap();
        let choice = &data["choices"][0];
        text += choice["delta"]["content"].as_str().unwrap_or_default();
        whole |= choice["finish_reason"] == "stop";
    }
    (text, whole)
}

#[test]
fn each_question_has_its_answer() {
    for (question, answer, log) in [
        ("hello", "Hello from the fake model.", "answered hello"),
        ("pieces", "één, twee, drie", "answered pieces"),
        ("echo a b", "user: echo a b", "answered echo"),
        // As `ask` puts words and what was piped in together.
        (
            "echo\n\nlog line\n",
            "user: echo\n\nlog line\n",
            "answered echo",
        ),
        (
            "echoes",
            "This model does not know that question.",
            "answered another question",
        ),
    ] {
        let (got, line) = exchange(&asking(question));
        assert_eq!(said(&got), (answer.into(), true), "{question:?}");
        assert!(got.ends_with("\n\ndata: [DONE]\n\n"), "{got}");
        assert_eq!(line, log);
    }
}

#[test]
fn a_slow_answer_takes_its_time() {
    let begun = Instant::now();
    let (got, line) = exchange(&asking("slow"));
    assert_eq!(said(&got), ("At last.".into(), true));
    assert_eq!(line, "answered slow");
    // `ask` says from the third second on that it waits.
    assert!(begun.elapsed() >= Duration::from_secs(4));
}

/// What `llmd` asks for an entry that does not name its model.
#[test]
fn it_lists_its_one_model() {
    let (got, line) = exchange("GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:8081\r\n\r\n");
    let (head, body) = got.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    let length = format!("\r\nContent-Length: {}\r\n", body.len());
    assert!(head.contains(&length), "{head}");
    let list: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(list["data"].as_array().unwrap().len(), 1);
    assert_eq!(list["data"][0]["id"], "fake");
    assert_eq!(line, "listed its model");
}

/// The last turn of the user is the question, and `echo` tells of every message in order.
#[test]
fn a_conversation_is_echoed() {
    let (got, _) = exchange(&post(
        r#"{"messages":[{"role":"system","content":"be kind"},{"role":"user","content":"hello"},
            {"role":"assistant","content":"Hé"},{"role":"user","content":"echo"}],"stream":true}"#,
    ));
    let lines = "system: be kind\nuser: hello\nassistant: Hé\nuser: echo";
    assert_eq!(said(&got), (lines.into(), true));
}

#[test]
fn a_cut_is_inside_each_letter_of_two_bytes() {
    let parts = cut("één, é");
    assert_eq!(parts.concat(), "één, é".as_bytes());
    assert_eq!(parts.len(), 4);
    for part in &parts[..3] {
        assert!(str::from_utf8(part).is_err(), "{part:?}");
    }
    assert_eq!(cut("abc"), [b"abc"]);
}

/// The cuts are on the wire too: a reader sees the text stop within a letter.
#[test]
fn pieces_arrive_with_letters_cut() {
    let (mut client, _line) = client();
    client.write_all(asking("pieces").as_bytes()).unwrap();
    let mut buf = [0; 4096];
    let mut cuts = 0;
    loop {
        match client.read(&mut buf).unwrap() {
            0 => break,
            n => cuts += usize::from(buf[..n].ends_with(&[0xc3])),
        }
    }
    // A slow reader finds two writes at once, but not all of them.
    assert!(cuts > 0);
}

#[test]
fn a_broken_answer_stops_within_an_object() {
    let (got, line) = exchange(&asking("broken"));
    let (head, body) = got.split_once("\r\n\r\n").unwrap();
    assert!(!head.to_ascii_lowercase().contains("content-length"));
    let data = body.strip_prefix("data: ").unwrap();
    assert!(data.starts_with('{') && !data.contains('\n'), "{data}");
    assert!(serde_json::from_str::<serde_json::Value>(data).is_err());
    assert_eq!(line, "answered broken");
}

/// Reads until `end` has come.
fn read_until(client: &mut TcpStream, end: &str) -> String {
    let mut got = Vec::new();
    let mut byte = [0];
    while !got.ends_with(end.as_bytes()) {
        assert_eq!(client.read(&mut byte).unwrap(), 1, "{got:?}");
        got.extend(byte);
    }
    String::from_utf8(got).unwrap()
}

/// `llmd` leaves as soon as an answer says that it is whole, before `[DONE]`.
#[test]
fn a_client_may_leave_before_done() {
    let (mut client, line) = client();
    client.write_all(asking("hello").as_bytes()).unwrap();
    read_until(&mut client, "\"finish_reason\":\"stop\"");
    drop(client);
    assert_eq!(line.recv_timeout(LONG).unwrap(), "answered hello");
}

/// Each says that the client left once it did, not before, and once.
#[test]
fn an_answer_without_an_end_ends_with_its_client() {
    for (question, before, log) in [
        ("endless", "more\\n", "client left"),
        (
            "silent",
            "wait\\n",
            "left during the silence, asked 6 bytes",
        ),
        // As `echo`, with more after it, by which the log tells one from another.
        (
            "silent one",
            "wait\\n",
            "left during the silence, asked 10 bytes",
        ),
    ] {
        // Closed, broken off, and only its own side closed, which is how `netd` shows the first
        // two for as long as it takes what the server still sends.
        for leave in [None, Some(Shutdown::Both), Some(Shutdown::Write)] {
            let (mut client, line) = client();
            client.write_all(asking(question).as_bytes()).unwrap();
            let times = if question == "endless" { 3 } else { 1 };
            for _ in 0..times {
                read_until(&mut client, before);
            }
            thread::sleep(Duration::from_millis(300));
            assert!(line.try_recv().is_err(), "{question} ended by itself");
            let kept = leave.map(|how| {
                client.shutdown(how).unwrap();
                client.try_clone().unwrap()
            });
            drop(client);
            assert_eq!(line.recv_timeout(LONG).unwrap(), log);
            drop(kept);
        }
    }
}

/// `silent` says one line and no more.
#[test]
fn a_silent_answer_is_silent() {
    let (mut client, _line) = client();
    client.write_all(asking("silent").as_bytes()).unwrap();
    read_until(&mut client, "\n\n");
    client
        .set_read_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    let nothing = client.read(&mut [0; 8]).unwrap_err().kind();
    assert!(matches!(
        nothing,
        ErrorKind::WouldBlock | ErrorKind::TimedOut
    ));
}

#[test]
fn a_bad_request_gets_no_answer() {
    let of = |line: &str| format!("{line}\r\nContent-Length: 0\r\n\r\n");
    let long = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nX: {}\r\n\r\n",
        "x".repeat(8192)
    );
    let known = r#"{"messages":[{"role":"user","content":"hello"}],"stream":true}"#;
    for (request, status, log) in [
        (
            of("GET /v1/chat/completions HTTP/1.1"),
            "404 Not Found",
            "another page",
        ),
        (
            of("POST /v1/models HTTP/1.1"),
            "404 Not Found",
            "another page",
        ),
        (of("hello"), "404 Not Found", "another page"),
        (
            "POST /v1/chat/completions HTTP/1.1\r\n\r\n".into(),
            "400 Bad Request",
            "no length",
        ),
        (
            "POST /v1/chat/completions HTTP/1.1\r\nContent-Length: +5\r\n\r\nhello".into(),
            "400 Bad Request",
            "no length",
        ),
        (long, "400 Bad Request", "the headers are too long"),
        (post(""), "400 Bad Request", "no question"),
        (post("{\"messages\":"), "400 Bad Request", "no question"),
        (post("[]"), "400 Bad Request", "no question"),
        (
            post(r#"{"messages":[],"stream":true}"#),
            "400 Bad Request",
            "no question",
        ),
        (
            post(&known.replace("user", "assistant")),
            "400 Bad Request",
            "no question",
        ),
        (
            post(&known.replace("\"hello\"", "7")),
            "400 Bad Request",
            "no question",
        ),
        // The answer would have to come whole, which this server does not do.
        (
            post(&known.replace("true", "false")),
            "400 Bad Request",
            "no question",
        ),
    ] {
        let (got, line) = exchange(&request);
        assert!(
            got.starts_with(&format!("HTTP/1.1 {status}\r\n")),
            "{request:.80}: {got}"
        );
        assert_eq!(line, format!("a bad request: {log}"), "{request:.80}");
    }
}

/// A client that leaves before it has asked is no failure.
#[test]
fn a_client_that_asks_nothing() {
    for sent in [
        "",
        "POST /v1/chat",
        "POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 9\r\n\r\n{",
    ] {
        let (mut client, line) = client();
        client.write_all(sent.as_bytes()).unwrap();
        drop(client);
        assert_eq!(line.recv_timeout(LONG).unwrap(), "nothing was asked");
    }
}

/// The length alone is enough to refuse: the server waits for none of the body.
#[test]
fn a_long_question_is_refused_at_once() {
    let head = |length: usize| {
        format!("POST /v1/chat/completions HTTP/1.1\r\nContent-Length: {length}\r\n\r\n")
    };
    let (got, line) = exchange(&head(BODY_MAX + 1));
    let (head_of, body) = got.split_once("\r\n\r\n").unwrap();
    assert!(head_of.starts_with("HTTP/1.1 413 Payload Too Large\r\n"));
    assert!(head_of.contains(&format!("\r\nContent-Length: {}", body.len())));
    assert_eq!(line, "refused 102401 bytes");
    // No number that a length can be is too long to be refused.
    let (_, line) = exchange(&head(usize::MAX));
    assert_eq!(line, format!("refused {} bytes", usize::MAX));

    // One byte less is read.
    let (got, line) = exchange(&(head(BODY_MAX) + &" ".repeat(BODY_MAX)));
    assert!(got.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{got}");
    assert_eq!(line, "a bad request: no question");
}
