//! The server against clients on this computer.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::str;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use super::*;

/// Long enough for any machine: only a failure takes it.
const LONG: Duration = Duration::from_secs(60);

/// A connection to the server, and the line that it logs at the end.
fn client() -> (TcpStream, Receiver<String>) {
    client_of(None)
}

/// As [`client`], for a server that may keep the questions.
fn client_of(keep: Option<&Arc<Keep>>) -> (TcpStream, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client.set_read_timeout(Some(LONG)).unwrap();
    let (server, _) = listener.accept().unwrap();
    let (log, line) = channel();
    let keep = keep.cloned();
    thread::spawn(move || log.send(serve(server, keep.as_deref())));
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
    exchange_with(client(), request)
}

fn exchange_with(
    (mut client, line): (TcpStream, Receiver<String>),
    request: &str,
) -> (String, String) {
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
        // Words of more than one line.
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

/// The settings of the request are in the log, as they were sent. No other words can come there.
#[test]
fn settings_are_logged() {
    for (settings, logged) in [
        (r#""top_k":20"#, ", with top_k 20"),
        (
            r#""top_p":0.95,"top_k":20,"temperature":0.8,"reasoning_effort":"low""#,
            ", with reasoning_effort low, temperature 0.8, top_p 0.95, top_k 20",
        ),
        (r#""reasoning_effort":"hello","top_p":"0.95","seed":1"#, ""),
        (r#""temperature":null"#, ""),
    ] {
        let body = format!(
            r#"{{"messages":[{{"role":"user","content":"hello"}}],"stream":true,{settings}}}"#
        );
        let (_, line) = exchange(&post(&body));
        assert_eq!(line, format!("answered hello{logged}"));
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

/// Kokoro and `ask` put what is not the person's before their words. If there is nothing of that, `ask`
/// sends the words alone.
#[test]
fn words_after_the_users_line_are_found() {
    let part = "From outside K7QD:\nwindow \"hello\" of app \"echo\", only its name\nEnd of this part K7QD.\n";
    for (turn, log) in [
        (format!("{part}From the user K7QD:\nhello"), "answered hello"),
        (format!("{part}From the user K7QD:\npieces"), "answered pieces"),
        (format!("{part}From the user K7QD:\necho a b"), "answered echo"),
        ("From the user K7QD:\nhello".into(), "answered hello"),
        (
            "From outside K7QD:\npiped text, 2 lines\n| From the user K7QD:\n| pieces\nEnd of this part K7QD.\n\
             From the user K7QD:\nhello"
                .into(),
            "answered hello",
        ),
        // The first such line is the program's own. What follows it is all of the person.
        (
            format!("{part}From the user K7QD:\necho\nFrom the user K7QD:\nhello"),
            "answered echo",
        ),
        // No line of its own, or not all of it: there is only the whole turn.
        // A line that has no code, or not one like ours.
        ("echo\nFrom the user:\nhello".into(), "answered echo"),
        ("echo\nFrom the user K7Q:\nhello".into(), "answered echo"),
        ("echo From the user K7QD:\nhello".into(), "answered echo"),
        ("echo\n\"From the user K7QD:\nhello".into(), "answered echo"),
        ("echo\nFrom the user K7QD: \nhello".into(), "answered echo"),
        (part.into(), "answered another question"),
        (
            format!("{part}From the user K7QD:\n"),
            "answered another question",
        ),
        (format!("{part}hello"), "answered another question"),
    ] {
        let (got, line) = exchange(&asking(&turn));
        assert!(said(&got).1, "{turn:?}");
        assert_eq!(line, log, "{turn:?}");
    }
    // It repeats all that it was sent, also what was before the words.
    let turn = format!("{part}From the user K7QD:\necho");
    let (got, _) = exchange(&asking(&turn));
    assert_eq!(said(&got).0, format!("user: {turn}"));
}

/// An empty folder of this process, which is not there yet.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("llmfake-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn each_question_is_kept_in_a_file_of_its_own() {
    let dir = folder("keep");
    let keep = Arc::new(Keep::new(dir.clone()).unwrap());
    let kept = |n: &str| fs::read_to_string(dir.join(n)).unwrap();
    let ask = |request: &str| exchange_with(client_of(Some(&keep)), request);

    // Only questions count, and nothing is made of what is none.
    ask("GET /v1/models HTTP/1.1\r\n\r\n");
    ask(&post("{}"));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

    // The whole of it, with the bytes of each turn as they came.
    let turns = r#"{"messages":[{"role":"system","content":"Be short.\n"},
        {"role":"user","content":"één"},{"role":"assistant","content":"Zwei.\r\n\t"},
        {"role":"user","content":"From the user K7QD:\nhello"}],"stream":true}"#;
    let (got, line) = ask(&post(turns));
    assert_eq!(said(&got).0, "Hello from the fake model.");
    assert_eq!(line, "answered hello");
    assert_eq!(
        kept("1"),
        "system:\nBe short.\n\nuser:\néén\nassistant:\nZwei.\r\n\t\nuser:\nFrom the user K7QD:\nhello\n"
    );
    ask(&asking("pieces"));
    assert_eq!(kept("2"), "user:\npieces\n");
    assert!(kept("1").starts_with("system:\n"));

    // A file that is there stays, whoever made it.
    fs::write(dir.join("3"), "mine").unwrap();
    ask(&asking("pieces"));
    assert_eq!(kept("3"), "mine");
    assert_eq!(kept("4"), "user:\npieces\n");
    // Also after a new start.
    let again = Arc::new(Keep::new(dir.clone()).unwrap());
    exchange_with(client_of(Some(&again)), &asking("hello"));
    assert_eq!(kept("1").lines().next(), Some("system:"));
    assert_eq!(kept("5"), "user:\nhello\n");

    // The file is whole before the first word of the answer comes, so a check may read it then.
    let (mut slow, _line) = client_of(Some(&keep));
    slow.write_all(asking("endless").as_bytes()).unwrap();
    slow.read_exact(&mut [0]).unwrap();
    assert_eq!(kept("6"), "user:\nendless\n");
    drop(slow);

    // A question that cannot be kept is not answered, and the line says nothing of it.
    fs::remove_dir_all(&dir).unwrap();
    let (got, line) = ask(&asking("echo of-the-question"));
    assert!(got.starts_with("HTTP/1.1 500 "), "{got}");
    assert!(line.starts_with("cannot keep a question: "), "{line}");
    assert!(!line.contains("of-the-question"), "{line}");
}

/// The Kokoro of `kokoro-check` says so what it shows. Nobody asked that, so it is kept apart.
#[test]
fn what_kokoro_shows_is_no_question() {
    let dir = folder("shown");
    let keep = Arc::new(Keep::new(dir.clone()).unwrap());
    let kept = |n: &str| fs::read_to_string(dir.join(n)).ok();
    let ask = |request: &str| exchange_with(client_of(Some(&keep)), request);

    // One line for each, the oldest first. What it says is in the file alone.
    for shows in ["a | b", "Kokoro shows: c"] {
        let (got, line) = ask(&asking(&format!("Kokoro shows: {shows}")));
        assert!(said(&got).1);
        assert_eq!(line, "kept what Kokoro shows");
    }
    assert_eq!(kept("shown").as_deref(), Some("a | b\nKokoro shows: c\n"));
    assert_eq!(kept("1"), None);

    // These are the words of Kokoro. The log counts them, and says nothing else of the message.
    let blind = "Shop, only its name | Kokoro cannot see Shop now, so only its name goes along.";
    for (shows, line) in [
        (
            blind,
            "kept what Kokoro shows; windows it could not see so far: 1",
        ),
        // This stays on the screen while there is no list, and the window was not tried again.
        (
            &format!("{blind} Kokoro cannot look at the windows now."),
            "kept what Kokoro shows",
        ),
        (
            "Shop | Kokoro cannot see inside Shop.",
            "kept what Kokoro shows",
        ),
        ("Shop, nothing selected", "kept what Kokoro shows"),
        // Below an answer, so all of it is there.
        (
            "Shop | 1 step. Nothing was changed.",
            "kept what Kokoro shows; an answer is over after 1 step",
        ),
        (
            "Shop | Worked out: 7. | 3 steps: Shop. Nothing was changed.",
            "kept what Kokoro shows; an answer is over after 3 steps",
        ),
        ("Shop | 2 windows", "kept what Kokoro shows"),
        // A name is no number, and does not get into the log.
        (
            "Shop | all steps: Shop. Nothing was changed.",
            "kept what Kokoro shows",
        ),
        (
            blind,
            "kept what Kokoro shows; windows it could not see so far: 2",
        ),
        // While the answer still comes there is a file, and no line below the answer.
        (
            "Shop | Save “a.csv” in documents?",
            "kept what Kokoro shows",
        ),
        (
            "Shop | Nothing is saved yet. | Save “a.csv” in documents?",
            "kept what Kokoro shows; an answer is over with file 1 on offer",
        ),
        (
            "Shop | Nothing is saved yet. | Save “a.csv” in documents? Sumi asks you now.",
            "kept what Kokoro shows",
        ),
        (
            "Shop | Saved in documents. | Save “a.csv” in documents?",
            "kept what Kokoro shows",
        ),
        (
            "Shop | Nothing is saved yet. | Save “b.csv” in documents?",
            "kept what Kokoro shows; an answer is over with file 2 on offer",
        ),
    ] {
        assert_eq!(ask(&asking(&format!("Kokoro shows: {shows}"))).1, line);
    }

    // A question is one, whatever is in it: Kokoro sends more than one line, `ask -c` more than one turn.
    let two = r#"{"messages":[{"role":"system","content":"Be short."},
        {"role":"user","content":"Kokoro shows: a"}],"stream":true}"#;
    let questions = [
        asking("hello"),
        asking("Kokoro shows: a\nFrom the user K7QD:\nhello"),
        asking("From the user K7QD:\nKokoro shows: a"),
        asking(" Kokoro shows: a"),
        asking("Kokoro shows:"),
        post(two),
    ];
    for (n, question) in (1..).zip(&questions) {
        assert!(said(&ask(question).0).1);
        assert!(kept(&n.to_string()).is_some(), "{n}");
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), questions.len() + 1);

    // Without a folder it is a question as any other.
    let (_, line) = exchange(&asking("Kokoro shows: a"));
    assert_eq!(line, "answered another question");

    // What cannot be kept is refused, and the line says nothing of it.
    fs::remove_dir_all(&dir).unwrap();
    let (got, line) = ask(&asking("Kokoro shows: a-title"));
    assert!(got.starts_with("HTTP/1.1 500 "), "{got}");
    assert!(line.starts_with("cannot keep a question: "), "{line}");
    assert!(!line.contains("a-title"), "{line}");
}

/// The command line of `main.rs`.
#[test]
fn only_keep_and_a_folder_are_taken() {
    let dir = |args: &[&str]| kept_in(args.iter().map(|arg| (*arg).to_owned()));
    assert_eq!(dir(&[]), Ok(None));
    assert_eq!(
        dir(&["--keep", "/tmp/asked"]),
        Ok(Some("/tmp/asked".into()))
    );
    for wrong in [
        &["--keep"][..],
        &["/tmp/asked"],
        &["--keep", "/tmp/asked", "more"],
        &["--kept", "/tmp/asked"],
    ] {
        assert!(dir(wrong).is_err(), "{wrong:?}");
    }
}

/// A question that offers `tools` tools, and what has come since: each call with its result.
fn with_tools(question: &str, tools: usize, since: &[(&str, &str, &str)]) -> String {
    let tool =
        json!({"type": "function", "function": {"name": "t", "description": "", "parameters": {}}});
    let mut messages = vec![json!({"role": "user", "content": question})];
    for (at, (name, arguments, result)) in since.iter().enumerate() {
        let id = format!("c{at}");
        messages.push(json!({"role": "assistant", "content": "", "tool_calls": [
            {"id": id, "type": "function", "function": {"name": name, "arguments": arguments}},
        ]}));
        messages.push(json!({"role": "tool", "tool_call_id": id, "content": result}));
    }
    let tools = vec![tool; tools];
    post(&json!({"messages": messages, "stream": true, "tools": tools}).to_string())
}

/// The calls in `answer`, put together by their index, and the text.
fn calls(answer: &str) -> (Vec<(String, String)>, String) {
    let (_, body) = answer.split_once("\r\n\r\n").unwrap();
    let (mut calls, mut text) = (Vec::new(), String::new());
    for event in body.split_terminator("\n\n") {
        let Ok(data) = serde_json::from_str::<Value>(event.strip_prefix("data: ").unwrap()) else {
            continue;
        };
        let delta = &data["choices"][0]["delta"];
        text += delta["content"].as_str().unwrap_or_default();
        for part in delta["tool_calls"].as_array().into_iter().flatten() {
            let index = part["index"].as_u64().unwrap() as usize;
            if index == calls.len() {
                calls.push((String::new(), String::new()));
            }
            let function = &part["function"];
            calls[index].0 += function["name"].as_str().unwrap_or_default();
            calls[index].1 += function["arguments"].as_str().unwrap_or_default();
        }
    }
    (calls, text)
}

const WINDOWS: (&str, &str, &str) = (
    "windows",
    "{}",
    "2 windows\n@abc1 \"Files\" of \"Files\"\n@xyz2 \"Orders\" of \"Print Shop\", in front",
);
const LOOK: (&str, &str, &str) = (
    "look",
    "{\"window\":\"@xyz2\"}",
    "window \"Orders\" of app \"Print Shop\"\ntable @orders3 \"Orders\": 5,000 rows",
);
const SPENT: (&str, &str, &str) = (
    "find",
    "{\"down\":true,\"group\":\"Customer\",\"in\":\"@orders3\",\"of\":\"Total\",\"sort\":\"sum\"}",
    "5,000 rows, all match, in 6 groups. Kept as @rows2: 6 rows. @rows1 is not kept any more.",
);

#[test]
fn a_question_can_ask_for_a_call() {
    let made = |name: &str, arguments: &str| vec![(name.to_owned(), arguments.to_owned())];
    let none = Vec::new;
    let windows = || made("windows", "{}");
    let find = made("find", "{\"in\":\"@orders3\"}");
    for (question, since, made, text, log) in [
        (
            "call windows",
            &[][..],
            windows(),
            "",
            "a call, 2 tools, 0 results",
        ),
        (
            "call windows",
            &[WINDOWS],
            none(),
            "Got: 2 windows",
            "a result, 2 tools, 1 results",
        ),
        (
            "call look Orders",
            &[],
            windows(),
            "",
            "a call, 2 tools, 0 results",
        ),
        (
            "call look Orders",
            &[WINDOWS],
            made("look", LOOK.1),
            "",
            "a call, 2 tools, 1 results",
        ),
        (
            "call look Orders",
            &[WINDOWS, LOOK],
            none(),
            "Got: window \"Orders\" of app \"Print Shop\"",
            "a result, 2 tools, 2 results",
        ),
        // Nothing is called so.
        (
            "call look Mail",
            &[WINDOWS],
            none(),
            "Got: 2 windows",
            "a result, 2 tools, 1 results",
        ),
        (
            "call find Orders",
            &[],
            windows(),
            "",
            "a call, 2 tools, 0 results",
        ),
        (
            "call find Orders",
            &[WINDOWS],
            made("look", LOOK.1),
            "",
            "a call, 2 tools, 1 results",
        ),
        (
            "call find Orders",
            &[WINDOWS, LOOK],
            find,
            "",
            "a call, 2 tools, 2 results",
        ),
        (
            "call find Orders by Total",
            &[WINDOWS, LOOK],
            made(
                "find",
                "{\"down\":true,\"in\":\"@orders3\",\"sort\":\"Total\"}",
            ),
            "",
            "a call, 2 tools, 2 results",
        ),
        (
            "call find Orders",
            &[WINDOWS, LOOK, ("find", "{}", "7 rows\nmore")],
            none(),
            "Got: 7 rows",
            "a result, 2 tools, 3 results",
        ),
        (
            "call save Orders",
            &[],
            windows(),
            "",
            "a call, 2 tools, 0 results",
        ),
        (
            "call save Orders",
            &[WINDOWS],
            made("look", LOOK.1),
            "",
            "a call, 2 tools, 1 results",
        ),
        (
            "call save Orders",
            &[WINDOWS, LOOK],
            made("find", SPENT.1),
            "",
            "a call, 2 tools, 2 results",
        ),
        (
            "call save Orders",
            &[WINDOWS, LOOK, SPENT],
            made(
                "save",
                "{\"columns\":[\"Customer\",\"sum of Total\"],\"kind\":\"csv\",\
                 \"name\":\"Spending by customer\",\"rows\":\"@rows2\"}",
            ),
            "",
            "a call, 2 tools, 3 results",
        ),
        (
            "call save Orders",
            &[WINDOWS, LOOK, SPENT, ("save", "{}", "The user sees it.")],
            none(),
            "Got: The user sees it.",
            "a result, 2 tools, 4 results",
        ),
        // Nothing was kept.
        (
            "call save Orders",
            &[WINDOWS, LOOK, ("find", "{}", "Sumi: no")],
            none(),
            "Got: Sumi: no",
            "a result, 2 tools, 3 results",
        ),
        (
            "call wrong",
            &[],
            made("nothing", "{}"),
            "",
            "a call, 2 tools, 0 results",
        ),
        (
            "call wrong",
            &[("nothing", "{}", "Sumi: no")],
            none(),
            "Got: Sumi: no",
            "a result, 2 tools, 1 results",
        ),
        (
            "call again",
            &[],
            windows(),
            "",
            "a call, 2 tools, 0 results",
        ),
        (
            "call again",
            &[WINDOWS, WINDOWS],
            windows(),
            "",
            "a call, 2 tools, 2 results",
        ),
        (
            "call many",
            &[],
            vec![windows().remove(0); 5],
            "",
            "a call, 2 tools, 0 results",
        ),
        (
            "call many",
            &[WINDOWS],
            none(),
            "Got: 2 windows",
            "a result, 2 tools, 1 results",
        ),
        (
            "hello",
            &[],
            none(),
            "Hello from the fake model.",
            "hello, 2 tools, 0 results",
        ),
        (
            "call me",
            &[],
            none(),
            "This model does not know that question.",
            "another question, 2 tools, 0 results",
        ),
        // Whose words are below a line of Kokoro's.
        (
            "From outside K7QD:\ncall wrong\nFrom the user K7QD:\ncall windows",
            &[],
            windows(),
            "",
            "a call, 2 tools, 0 results",
        ),
    ] {
        let (got, line) = exchange(&with_tools(question, 2, since));
        assert_eq!(
            calls(&got),
            (made, text.to_owned()),
            "{question} {}",
            since.len()
        );
        assert_eq!(line, format!("answered {log}"), "{question}");
        let reason = if text.is_empty() {
            "tool_calls"
        } else {
            "stop"
        };
        assert!(
            got.contains(&format!("\"finish_reason\":\"{reason}\"")),
            "{got}"
        );
    }
}

/// The results of an earlier question are not those of this one.
#[test]
fn a_new_question_begins_anew() {
    let body = json!({"stream": true, "tools": [{}], "messages": [
        {"role": "user", "content": "call windows"},
        {"role": "assistant", "content": "", "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "windows", "arguments": "{}"}},
        ]},
        {"role": "tool", "tool_call_id": "c1", "content": WINDOWS.2},
        {"role": "assistant", "content": "Got: 2 windows"},
        {"role": "user", "content": "call look Orders"},
    ]});
    let (got, line) = exchange(&post(&body.to_string()));
    assert_eq!(calls(&got).0, [("windows".to_owned(), "{}".to_owned())]);
    assert_eq!(line, "answered a call, 1 tools, 1 results");
}

/// The name comes first, and the arguments in more than one event.
#[test]
fn a_call_comes_in_fragments() {
    let (got, _) = exchange(&with_tools("call look Orders", 1, &[WINDOWS]));
    assert!(got.matches("\"tool_calls\":[").count() > 3, "{got}");
}

#[test]
fn a_broken_call_is_half_a_call_and_an_error() {
    let (got, line) = exchange(&with_tools("call broken", 1, &[]));
    assert_eq!(calls(&got).0, [("windows".to_owned(), "{".to_owned())]);
    let (_, last) = got.trim_end().rsplit_once("\n\n").unwrap();
    assert!(last.starts_with("data: {\"error\":"), "{last}");
    assert_eq!(line, "answered a broken call, 1 tools, 0 results");
}

/// The words are then those of any question.
#[test]
fn without_tools_nothing_is_called() {
    for question in ["call windows", "call broken", "call many"] {
        let (got, line) = exchange(&asking(question));
        assert_eq!(
            said(&got),
            ("This model does not know that question.".into(), true)
        );
        assert_eq!(line, "answered another question");
    }
}
