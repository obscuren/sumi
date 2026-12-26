//! `llmd`'s worker asks the fake server, and `ask` prints what came of it: each file that the
//! boot `fude-net` waits for (`xtask/src/net_tools.rs`), as far as the Mac can have it. The disk's
//! own list of models is read. What is left for the boot is the service between the two, `netd`,
//! and the views.

use std::cell::RefCell;
use std::fs;
use std::iter;
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use llmd::chat::{Asked, Entry};
use llmd::file::ModelsFile;
use llmd::models::{Found, List};
use llmd::pipe::Pipe;
use llmd::questions::{Act, Listed, Questions, Work};
use llmd::worker;
use sumi_ai::fake::Fake;
use sumi_ai::{
    About, Answer, Code, Context, Conversation, Ended, Entry as Kept, Listed as Window, Looking,
    Names, Next, Outcome, RULES_FOR_INPUT, Request, Stop, To, Tools,
};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::llm::{
    Announced, Ask, Call, CallResult, Called, List as ListModels, ListDetails, ModelDetails,
    Models, Piece, Role, Tool, Turn,
};
use sumi_proto::{BUSY, CHANGED, OK, Status};
use tools::ask::Options;

/// Long enough for any machine: only a failure takes it.
const LONG: Duration = Duration::from_secs(60);
const LISTED: &str = include_str!("../../../user/testconf/models.toml");

/// Serves so many connections, one after the other. The disk's list of models with this server's
/// port, and the line that it logs of each.
fn server(connections: usize) -> (List, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let here = listener.local_addr().unwrap().to_string();
    let listed = LISTED.replace(&format!("127.0.0.1:{}", llmfake::PORT), &here);
    assert!(listed.contains(&here));
    let (log, line) = channel();
    thread::spawn(move || {
        for client in listener.incoming().take(connections) {
            log.send(llmfake::serve(client.unwrap(), None)).unwrap();
        }
    });
    (List::parse(&listed).unwrap(), line)
}

/// A question to the model `name`.
fn work(list: &List, name: &str, question: &str) -> Work {
    let Found::Good(entry) = list.find(name) else {
        panic!("no {name}");
    };
    assert!(entry.here);
    Work {
        conn: 1,
        entry: entry.clone(),
        asked: Asked {
            tools: Vec::new(),
            entries: vec![Entry::Said(Role::User, question.into())],
        },
        pipe: Arc::new(Pipe::default()),
        told: Arc::new(AtomicUsize::new(0)),
    }
}

/// The pieces of an answer, as `ask` has them from the service.
fn asked(conversation: &Conversation) -> (Vec<Piece>, String) {
    let (list, line) = server(1);
    let mut work = work(&list, "", "");
    work.asked.entries = conversation
        .turns()
        .map(|(role, text)| Entry::Said(role, text.to_owned()))
        .collect();
    assert_eq!(work.entry.name, "fake");
    let pipe = work.pipe.clone();
    let pieces = RefCell::new(Vec::new());
    let take = || pieces.borrow_mut().extend(iter::from_fn(|| pipe.take()));
    let mut end = None;
    worker::run(work, take, |last| end = last);
    take();
    let mut pieces = pieces.take();
    pieces.extend(end);
    let line = line.recv_timeout(LONG);
    let line = line.unwrap_or_else(|e| panic!("no line of the server's, {e}: {pieces:?}"));
    (pieces, line)
}

/// The models as `ask` has them on the boot: each question goes to the fake server.
#[derive(Default)]
struct Served {
    line: RefCell<String>,
}

impl sumi_ai::Models for Served {
    fn list(&self) -> sumi_ai::Result<sumi_ai::Listing> {
        Fake::new().list()
    }

    fn ask(&self, to: To<'_>, asks: &Conversation, stop: &Stop) -> sumi_ai::Result<Answer> {
        let (pieces, line) = asked(asks);
        *self.line.borrow_mut() = line;
        let pieces = pieces.into_iter().map(|piece| match piece {
            Piece::Text(text) => Ok(sumi_ai::Piece::Text(text)),
            Piece::Thinking => Ok(sumi_ai::Piece::Thinking),
            Piece::End { cut_short } => Ok(sumi_ai::Piece::End { cut_short }),
            Piece::Failed(why) => Err(sumi_ai::Error::Failed(why)),
            Piece::Call(_) | Piece::BrokenCall => panic!("no tool was offered"),
        });
        Fake::new().answers(pieces.collect()).ask(to, asks, stop)
    }
}

/// Both outputs of `ask WORDS`, with `piped` on its input, and its exit code: the files of the
/// boot. Then the server's line.
fn ask(words: &str, piped: Option<&str>) -> (String, u8, String) {
    let models = Served::default();
    let options = Options {
        model: None,
        list: false,
        go_on: false,
        words: words.into(),
    };
    let mut input = piped.map(str::as_bytes);
    let (mut out, mut said) = (Vec::new(), Vec::new());
    let code = tools::ask::run(
        &options,
        &models,
        None,
        input.as_mut().map(|input| input as &mut dyn std::io::Read),
        &mut out,
        &mut said,
        None::<&tools::ask::Monotonic>,
    );
    // The announcement comes before the answer, and a reason after it.
    let said = String::from_utf8(said).unwrap();
    let (first, why) = said.split_once('\n').unwrap();
    let out = String::from_utf8(out).unwrap();
    (format!("{first}\n{out}{why}"), code, models.line.take())
}

const ASKING: &str = "ask: asking fake on this computer\n";

#[test]
fn the_files_of_the_boot() {
    let about = About {
        place: "this computer",
        called: None,
    };
    let first = sumi_ai::itself(&about, Tools::default());
    for (words, piped, file, code, log) in [
        (
            "hello",
            None,
            "Hello from the fake model.\n",
            0,
            "answered hello",
        ),
        ("pieces", None, "één, twee, drie\n", 0, "answered pieces"),
        ("slow", None, "At last.\n", 0, "answered slow"),
        (
            "echo",
            Some("log line\n"),
            &format!(
                // `ask` does not print the code.
                "system: {first} The question comes from the command `ask`, in a terminal or in a \
                 script. Each `ask` begins a new conversation, and you remember nothing of the one \
                 before. Only `ask -c` goes on with the last one.\n\n{}\nuser: From outside …:\npiped text, 1 line\n| log line\n\
                 End of this part ….\nFrom the user …:\necho\n",
                RULES_FOR_INPUT.text().replace("CODE", "…")
            ),
            0,
            "answered echo",
        ),
        (
            "broken",
            None,
            "ask: The test server: the answer ended early\n",
            1,
            "answered broken",
        ),
    ] {
        let (got, exit, line) = ask(words, piped);
        let asking = match piped {
            Some(_) => "ask: asking fake on this computer, with 9 bytes of piped text\n",
            None => ASKING,
        };
        assert_eq!(got, format!("{asking}{file}"));
        assert_eq!((exit, line.as_str()), (code, log), "{words}");
    }
}

/// What `ask -c` sends arrives as turns, each with whose it is: `n67.out`.
#[test]
fn an_earlier_question_goes_along() {
    let (list, line) = server(1);
    let mut work = work(&list, "", "echo one");
    work.asked.entries.extend([
        Entry::Said(Role::Assistant, "user: echo one".into()),
        Entry::Said(Role::User, "echo two".into()),
    ]);
    let pipe = work.pipe.clone();
    worker::run(work, || {}, |_| {});
    let answer = "user: echo one\nassistant: user: echo one\nuser: echo two";
    assert_eq!(pipe.take(), Some(Piece::Text(answer.into())));
    assert_eq!(line.recv_timeout(LONG).unwrap(), "answered echo");
}

/// An entry that does not name its model: the server is asked for it, and then the question. The
/// entry's settings go along with that: `n53.out`.
#[test]
fn a_model_without_a_name_is_asked() {
    let (list, line) = server(2);
    let work = work(&list, "unnamed", "hello");
    assert_eq!(work.entry.model, None);
    let pipe = work.pipe.clone();
    let mut end = None;
    worker::run(work, || {}, |last| end = last);
    let answer = Piece::Text("Hello from the fake model.".into());
    assert_eq!(pipe.take(), Some(answer), "{end:?}");
    assert_eq!(end, Some(Piece::End { cut_short: false }));
    let logged = || line.recv_timeout(LONG).unwrap();
    let (first, then) = (logged(), logged());
    assert_eq!(
        (first.as_str(), then.as_str()),
        (
            "listed its model",
            "answered hello, with reasoning_effort low, temperature 0.8, top_p 0.95, top_k 20"
        )
    );
}

/// The file is changed between two questions, and before the worker of the first has sent it. Each
/// goes with what the file said when it was asked, and one without settings goes without.
#[test]
fn a_changed_file_has_other_settings() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let here = listener.local_addr().unwrap();
    let path = std::env::temp_dir().join(format!("llmfake-settings-{}.toml", std::process::id()));
    let mut file = ModelsFile::new(&path);
    let mut questions = Questions::default();
    let mut works = Vec::new();
    for (conn, more) in [(1, "top_k = 5"), (2, "temperature = 1.25"), (3, "")] {
        let entry = format!(
            "default = \"m\"\n[model.m]\nkind = \"chat-completions\"\nmodel = \"fake\"\n\
             address = \"http://{here}/v1\"\nplace = \"Here\"\nplain_http = true\n{more}\n"
        );
        // Each is of another length, so the file is seen to have changed.
        fs::write(&path, entry).unwrap();
        let (listed, _) = file.now();
        let user = (conn, conn as u32);
        let (status, work) = send(&mut questions, &listed, user, "hello", Instant::now());
        assert_eq!(status, OK);
        works.extend(work);
    }
    fs::remove_file(&path).unwrap();
    let (log, line) = channel();
    thread::spawn(move || {
        for client in listener.incoming().take(3) {
            log.send(llmfake::serve(client.unwrap(), None)).unwrap();
        }
    });
    for (work, with) in works
        .into_iter()
        .zip([", with top_k 5", ", with temperature 1.25", ""])
    {
        worker::run(work, || {}, |_| {});
        let logged = line.recv_timeout(LONG).unwrap();
        assert_eq!(logged, format!("answered hello{with}"));
    }
}

/// The server refuses while the question is still on its way, and closes with most of it unread.
/// The refusal is what `ask` tells, and not that the connection broke. Again and again, because it
/// is a race of the two sides.
#[test]
fn an_early_refusal_is_told() {
    let page = "0123456789abcde\n".repeat(12_800);
    assert_eq!(page.len(), 204_800);
    for _ in 0..50 {
        let (got, exit, line) = ask("", Some(&page));
        let why = "ask: The test server answered 413 Payload Too Large\n";
        let asking = "ask: asking fake on this computer, with 204800 bytes of piped text\n";
        assert_eq!(got, format!("{asking}{why}"));
        assert_eq!(exit, 1);
        // More than the page: its newlines take two bytes each in JSON.
        let bytes = line.strip_prefix("refused ").unwrap();
        let bytes: usize = bytes.strip_suffix(" bytes").unwrap().parse().unwrap();
        assert!(bytes > page.len(), "{line}");
    }
}

/// Sends `question` on the new connection `conn` of the user `uid`. The status of the `Ask`, and
/// what there is for a worker.
fn send(
    questions: &mut Questions,
    listed: &Listed,
    (conn, uid): (u64, u32),
    question: &str,
    now: Instant,
) -> (Status, Option<Work>) {
    questions.open(conn, uid).unwrap();
    let turn = Turn {
        role: Role::User,
        more: false,
        text: question.into(),
    };
    let ask = Ask {
        model: "".into(),
        place: None,
    };
    let mut last = None;
    let mut work = None;
    let mut bytes = [0; 256];
    for ask_now in [false, true] {
        let n = if ask_now {
            ask.encode(&mut bytes)
        } else {
            turn.encode(&mut bytes)
        };
        let msg = &mut bytes[..n.unwrap()];
        // Without a number there is no reply.
        set_txid(msg, 1).unwrap();
        for act in questions.request(conn, msg, &mut || listed.clone(), now) {
            match act {
                Act::Reply { bytes, .. } => last = Some(Header::decode(&bytes).unwrap().status),
                Act::Start(started) => work = Some(started),
                Act::Break(_) | Act::Log(_) => panic!("nothing has ended"),
            }
        }
    }
    (last.unwrap(), work)
}

/// A client that goes while the answer has no end, between its lines and in a silence: the worker
/// ends soon, and the server sees it leave. The user can ask again at once. The worker's place is
/// free for others once `llmd` logs that the answer ended, and that line does not come sooner. The
/// boot waits for it before the next question.
#[test]
fn a_client_that_goes_frees_its_place() {
    for (question, text, log, told) in [
        ("endless", "more\n", "client left", ", cancelled"),
        (
            "silent",
            "wait\n",
            "left during the silence, asked 6 bytes",
            "llmd: fake: 6 bytes, 5 bytes, 0 s, cancelled",
        ),
    ] {
        let (list, line) = server(1);
        let listed: Listed = Rc::new(Ok(list));
        let now = Instant::now();
        let mut questions = Questions::default();
        let (status, work) = send(&mut questions, &listed, (1, 1000), question, now);
        assert_eq!(status, OK);
        let work = work.unwrap();
        let pipe = work.pipe.clone();
        let (woken, wakes) = channel();
        let (ended, end) = channel();
        thread::spawn(move || {
            worker::run(
                work,
                || woken.send(()).unwrap(),
                |last| ended.send(last).unwrap(),
            )
        });
        wakes.recv_timeout(LONG).unwrap();
        assert_eq!(pipe.take(), Some(Piece::Text(text.into())));
        assert!(end.try_recv().is_err());

        let mut broken = 0;
        for act in questions.closed(1) {
            let Act::Break(pipe) = act else {
                panic!("the answer has not ended yet");
            };
            pipe.take_break().expect("it is connected")();
            broken += 1;
        }
        assert_eq!(broken, 1);
        // Three more are all there is room for beside the worker that still runs.
        for (conn, uid, status) in [(2, 1000, OK), (3, 1000, OK), (4, 1001, OK), (5, 1001, BUSY)] {
            let asked = send(&mut questions, &listed, (conn, uid), "hello", now);
            assert_eq!(asked.0, status, "{conn}");
        }
        let last = end.recv_timeout(LONG).unwrap();
        assert_eq!(line.recv_timeout(LONG).unwrap(), log);
        let acts = questions.ended(1, last, now);
        let [Act::Log(said)] = &acts[..] else {
            panic!("one line, and nobody to tell");
        };
        assert!(
            said.starts_with("llmd: fake: ") && said.ends_with(told),
            "{said}"
        );
        let asked = send(&mut questions, &listed, (6, 1001), "hello", now);
        assert_eq!(asked.0, OK);
    }
}

/// What `ask -l` prints of the disk's list: `n54.out`.
const LIST: &str = "\
fake  this computer  default
unnamed  this computer
badcert  this computer
plain: plain http is not allowed for this address
";

/// `llmd` with one client, on the connection 1.
fn one_client() -> Questions {
    let mut questions = Questions::default();
    questions.open(1, 1000).unwrap();
    questions
}

/// The client sends `msgs`. The status of the last reply, and the reply.
fn told(questions: &mut Questions, listed: &Listed, msgs: &mut [Vec<u8>]) -> (Status, Vec<u8>) {
    let mut last = Vec::new();
    for msg in msgs {
        set_txid(msg, 1).unwrap();
        for act in questions.request(1, msg, &mut || listed.clone(), Instant::now()) {
            match act {
                Act::Reply { bytes, .. } => last = bytes,
                _ => panic!("nothing is asked"),
            }
        }
    }
    (Header::decode(&last).unwrap().status, last)
}

fn message(encode: impl Fn(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut msg = vec![0; 256];
    let n = encode(&mut msg).unwrap();
    msg.truncate(n);
    msg
}

/// The list as the client gets it.
fn models(questions: &mut Questions, listed: &Listed) -> Models {
    let ask = message(|buf| ListModels.encode(buf));
    let (status, reply) = told(questions, listed, &mut [ask]);
    assert_eq!(status, OK);
    Models::decode(&reply).unwrap()
}

/// The list as `llmd` sends it, with the reason beside the entry that it is about.
#[test]
fn the_list_is_shown_with_its_reasons() {
    let listed: Listed = Rc::new(List::parse(LISTED));
    let list = models(&mut one_client(), &listed);
    assert_eq!(list.trouble, None);
    let models = list.models.into_iter().map(|m| {
        assert!(m.here, "{}", m.name);
        sumi_ai::Model::new(m.name, sumi_ai::Place::ThisComputer(m.place), m.default)
    });
    let mut fake = Fake::new().with_models(models.collect());
    for bad in list.unusable {
        fake = fake.with_unusable(bad.name, bad.why);
    }
    let options = Options {
        model: None,
        list: true,
        go_on: false,
        words: String::new(),
    };
    let (mut out, mut said) = (Vec::new(), Vec::new());
    let nowhere = None::<&tools::ask::Monotonic>;
    let code = tools::ask::run(&options, &fake, None, None, &mut out, &mut said, nowhere);
    assert_eq!((code, said), (0, vec![]));
    assert_eq!(String::from_utf8(out).unwrap(), LIST);
}

/// The boot takes every `T` out of the list. `fake` is at another place then, and nothing else of it
/// has changed. Whoever read the old place is refused, and no worker starts.
#[test]
fn the_changed_list_of_the_boot_moves_the_model() {
    let (old, new) = (
        List::parse(LISTED).unwrap(),
        List::parse(&LISTED.replace('T', "")).unwrap(),
    );
    let (Found::Good(was), Found::Good(now)) = (old.find(""), new.find("")) else {
        panic!("no default");
    };
    let mut moved = was.clone();
    moved.place = "he test server".into();
    assert_eq!(*now, moved);

    let mut questions = one_client();
    let [old, new]: [Listed; 2] = [old.clone(), new.clone()].map(|list| Rc::new(Ok(list)));
    let [was, now] = [&old, &new].map(|list| models(&mut questions, list).models.remove(0));
    // It is still the same server, so it is the place that is refused.
    assert_eq!(was.mark, now.mark);
    let turn = Turn {
        role: Role::User,
        more: false,
        text: "where are you?".into(),
    };
    let ask = Ask {
        model: was.name.clone(),
        place: Some(Announced {
            place: was.place.clone(),
            here: was.here,
            mark: was.mark,
        }),
    };
    let mut msgs = [
        message(|buf| turn.encode(buf)),
        message(|buf| ask.encode(buf)),
    ];
    assert_eq!(told(&mut questions, &new, &mut msgs).0, CHANGED);
}

/// Asks the default model of `listed` as a client does, with one tool, `question` and what has come of
/// it so far. The pieces of the answer but for the signs of life.
fn asked_with_a_tool(listed: &Listed, question: &str, since: &[(Call, &str)]) -> Vec<Piece> {
    let tool = Tool {
        name: "windows".into(),
        text: "Lists the open windows.".into(),
        schema: r#"{"type":"object","properties":{}}"#.into(),
    };
    let turn = |role, text: &str| Turn {
        role,
        more: false,
        text: text.into(),
    };
    let mut msgs = vec![
        message(|buf| tool.encode(buf)),
        message(|buf| turn(Role::User, question).encode(buf)),
    ];
    for (call, result) in since {
        let result = CallResult {
            number: call.number,
            more: false,
            text: (*result).into(),
        };
        msgs.push(message(|buf| turn(Role::Assistant, "").encode(buf)));
        msgs.push(message(|buf| Called(call.clone()).encode(buf)));
        msgs.push(message(|buf| result.encode(buf)));
    }
    let ask = Ask {
        model: "".into(),
        place: None,
    };
    let mut questions = one_client();
    assert_eq!(told(&mut questions, listed, &mut msgs).0, OK);
    let mut msg = message(|buf| ask.encode(buf));
    set_txid(&mut msg, 1).unwrap();
    let acts = questions.request(1, &msg, &mut || listed.clone(), Instant::now());
    let work = acts.into_iter().find_map(|act| match act {
        Act::Start(work) => Some(work),
        _ => None,
    });
    let work = work.expect("the question was taken");
    let pipe = work.pipe.clone();
    let mut end = None;
    worker::run(work, || {}, |last| end = last);
    let pieces = iter::from_fn(|| pipe.take()).chain(end);
    pieces.filter(|piece| *piece != Piece::Thinking).collect()
}

/// A model calls a tool, gets what came of it, and answers: from the client's messages to the server
/// and back, twice.
#[test]
fn a_call_and_its_result_go_round() {
    const END: Piece = Piece::End { cut_short: false };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let here = listener.local_addr().unwrap();
    let list = List::parse(&format!(
        "default = \"m\"\n[model.m]\nkind = \"chat-completions\"\nmodel = \"fake\"\n\
         address = \"http://{here}/v1\"\nplace = \"Here\"\nplain_http = true\n\
         tools = true\ncalled = \"The fake one\"\n"
    ));
    let listed: Listed = Rc::new(list);
    let (log, line) = channel();
    thread::spawn(move || {
        for client in listener.incoming().take(3) {
            log.send(llmfake::serve(client.unwrap(), None)).unwrap();
        }
    });
    // The client learns from the details that it may offer some.
    let ask = message(|buf| ListDetails.encode(buf));
    let (status, reply) = told(&mut one_client(), &listed, &mut [ask]);
    assert_eq!(status, OK);
    let ModelDetails(details) = ModelDetails::decode(&reply).unwrap();
    assert!(details[0].tools);
    assert_eq!(details[0].called.as_deref(), Some("The fake one"));

    let first = asked_with_a_tool(&listed, "call windows", &[]);
    let [Piece::Call(call), END] = &first[..] else {
        panic!("{first:?}");
    };
    assert_eq!((&*call.name, &*call.arguments), ("windows", "{}"));
    // The number in the next question is the client's own.
    let mut call = call.clone();
    call.number = 300;
    let result = "2 windows\n@abc1 \"Orders\"";
    let then = asked_with_a_tool(&listed, "call windows", &[(call, result)]);
    assert_eq!(then, [Piece::Text("Got: 2 windows".into()), END]);
    let broken = asked_with_a_tool(&listed, "call broken", &[]);
    assert_eq!(broken, [Piece::BrokenCall, END]);
    let logged: Vec<_> = (0..3).map(|_| line.recv_timeout(LONG).unwrap()).collect();
    assert_eq!(
        logged,
        [
            "answered a call, 1 tools, 0 results",
            "answered a result, 1 tools, 1 results",
            "answered a broken call, 1 tools, 0 results",
        ]
    );
}

/// Those that Kokoro offers.
fn tools() -> Tools {
    Tools::WINDOWS | Tools::LOOK | Tools::FIND | Tools::SAVE
}

/// Sends `conversation` as `llmd` has it from the service, with the tools offered, and gives each piece of
/// the answer to `looking`. What it wants after the last one.
fn hears(list: &List, conversation: &Conversation, looking: &mut Looking) -> Next {
    let mut work = work(list, "", "");
    work.asked.tools = tools().list();
    let entries = conversation.entries().map(|entry| match entry {
        Kept::Said(role, text) => Entry::Said(role, text.into()),
        Kept::Calls(calls) => Entry::Calls(calls.to_vec()),
        Kept::Result(number, text) => Entry::Result(number, text.into()),
    });
    work.asked.entries = entries.collect();
    let (pipe, mut end) = (work.pipe.clone(), None);
    worker::run(work, || {}, |last| end = last);
    let mut next = Next::Wait;
    for piece in iter::from_fn(|| pipe.take()).chain(end) {
        next = looking.heard(match piece {
            Piece::Text(text) => Ok(sumi_ai::Piece::Text(text)),
            Piece::Thinking => Ok(sumi_ai::Piece::Thinking),
            Piece::Call(call) => Ok(sumi_ai::Piece::Call(call)),
            Piece::BrokenCall => Ok(sumi_ai::Piece::BrokenCall),
            Piece::End { cut_short } => Ok(sumi_ai::Piece::End { cut_short }),
            Piece::Failed(why) => Err(sumi_ai::Error::Failed(why)),
        });
    }
    next
}

/// The question of `kokoro-check` to a model with tools, from the loop that Kokoro runs to the server and
/// back. What the server keeps is what the walk looks for in the files (`LOOKED`, `SAW` and `FOUND` in
/// `xtask/src/sdk/shop/kokoro.rs`).
#[test]
fn a_looking_question_goes_round() {
    let dir = std::env::temp_dir().join(format!("llmfake-looking-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let keep = llmfake::Keep::new(dir.clone()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let here = listener.local_addr().unwrap().to_string();
    let listed = LISTED.replace(&format!("127.0.0.1:{}", llmfake::PORT), &here);
    let list = List::parse(&listed).unwrap();
    let (log, line) = channel();
    thread::spawn(move || {
        for client in listener.incoming().take(14) {
            log.send(llmfake::serve(client.unwrap(), Some(&keep)))
                .unwrap();
        }
    });

    let code = Code::kept("K7QD").unwrap();
    let mut names = Names::begin(&["call windows"], &mut || [0, 1, 2]).unwrap();
    let about = About {
        place: "this computer",
        called: None,
    };
    let mut conversation = Conversation::default();
    let tools = tools();
    conversation.system(tools.rules(&about, &code));
    conversation.user(Context::default().question(&code, "call windows"));
    let (mut looking, next) = Looking::begin(conversation.clone(), tools, &code);
    let Next::Ask(first) = next else {
        panic!("{next:?}")
    };
    let next = hears(&list, &first, &mut looking);
    let Next::Run {
        number,
        what: Request::Windows,
    } = next
    else {
        panic!("{next:?}")
    };
    let window = |window, app, title| Window {
        window,
        app,
        title,
        front: window == 0,
        selected: None,
    };
    let windows = [
        window(0, "Suzuri", "Suzuri — /sys"),
        window(1, "Print Shop", "Orders"),
    ];
    let text = sumi_ai::list(&windows, &mut names, &code);
    let next = looking.ran(number, Outcome::Good(text));
    let Next::Ask(second) = next else {
        panic!("{next:?}")
    };
    let next = hears(&list, &second, &mut looking);
    assert!(matches!(next, Next::Over(Ended::Answered)), "{next:?}");
    assert!(looking.text().starts_with("Got: "), "{}", looking.text());

    let logged: Vec<_> = (0..2).map(|_| line.recv_timeout(LONG).unwrap()).collect();
    assert_eq!(
        logged,
        [
            "answered a call, 4 tools, 0 results",
            "answered a result, 4 tools, 1 results",
        ]
    );
    let kept = |n: &str| fs::read_to_string(dir.join(n)).unwrap();
    let (one, two) = (kept("1"), kept("2"));
    assert!(!one.contains("Suzuri") && !one.contains("Print Shop"));
    assert!(two.lines().any(|line| line.contains("Print Shop")));
    // `grep 'Suzuri.*/sys'` wants both in one line.
    let has = |line: &str| {
        line.split_once("Suzuri")
            .is_some_and(|(_, l)| l.contains("/sys"))
    };
    assert!(two.lines().any(has));
    assert!(!two.contains("signal"));

    // The next question (`SAW`): the model asks for the windows again, and then for what is in the terminal.
    conversation.user(Context::default().question(&code, "call look Suzuri"));
    let (mut looking, next) = Looking::begin(conversation.clone(), tools, &code);
    let mut next = match next {
        Next::Ask(first) => hears(&list, &first, &mut looking),
        next => panic!("{next:?}"),
    };
    let text = sumi_ai::list(&windows, &mut names, &code);
    for said in [text, "open: \"folder\" \"/sys\"\n".to_owned()] {
        let Next::Run { number, what } = next else {
            panic!("{next:?}")
        };
        if let Request::Look { window } = what {
            let its = names.target(window.as_str()).unwrap();
            assert!(its.is_window() && its.window == 0);
        }
        next = match looking.ran(number, Outcome::Good(said)) {
            Next::Ask(again) => hears(&list, &again, &mut looking),
            next => panic!("{next:?}"),
        };
    }
    assert!(matches!(next, Next::Over(Ended::Answered)), "{next:?}");
    let logged: Vec<_> = (0..3).map(|_| line.recv_timeout(LONG).unwrap()).collect();
    assert_eq!(
        logged,
        [
            "answered a call, 4 tools, 0 results",
            "answered a call, 4 tools, 1 results",
            "answered a result, 4 tools, 2 results",
        ]
    );
    let folder = "open: \"folder\" \"/sys\"";
    assert!(kept("5").lines().any(|line| line.contains(folder)) && !kept("4").contains("open: "));

    // The one after that (`FOUND`): it looks into Print Shop, and has its table searched.
    conversation.user(Context::default().question(&code, "call find Orders by Total"));
    let (mut looking, next) = Looking::begin(conversation.clone(), tools, &code);
    let mut next = match next {
        Next::Ask(first) => hears(&list, &first, &mut looking),
        next => panic!("{next:?}"),
    };
    let text = sumi_ai::list(&windows, &mut names, &code);
    let inside = "window \"Orders\" of app \"Print Shop\"\nopen: \"folder\" \"Orders 2026\"\n\
                  contents:\n  tab \"Orders\", selected\n  @orders3 table \"Orders\", 5,000 rows\n";
    for said in [
        text.clone(),
        inside.into(),
        "5,000 rows, all match\n".into(),
    ] {
        let Next::Run { number, what } = next else {
            panic!("{next:?}")
        };
        match what {
            Request::Look { window } => {
                assert_eq!(names.target(window.as_str()).unwrap().window, 1);
            }
            Request::Find(asked) => {
                assert_eq!(asked.table.as_str(), "@orders3");
                assert_eq!((asked.sort.as_deref(), asked.down), (Some("Total"), true));
            }
            _ => {}
        }
        next = match looking.ran(number, Outcome::Good(said)) {
            Next::Ask(again) => hears(&list, &again, &mut looking),
            next => panic!("{next:?}"),
        };
    }
    assert!(matches!(next, Next::Over(Ended::Answered)), "{next:?}");
    let logged: Vec<_> = (0..4).map(|_| line.recv_timeout(LONG).unwrap()).collect();
    assert_eq!(logged[2], "answered a call, 4 tools, 2 results");
    assert_eq!(logged[3], "answered a result, 4 tools, 3 results");

    // And the last ones: it offers what each customer spent as a file.
    conversation.user(Context::default().question(&code, "call save Orders"));
    let (mut looking, next) = Looking::begin(conversation, tools, &code);
    let mut next = match next {
        Next::Ask(first) => hears(&list, &first, &mut looking),
        next => panic!("{next:?}"),
    };
    let found = "5,000 rows, all match, in 6 groups. Kept as @rows1: 6 rows.\n";
    let mut offered = false;
    for said in [&*text, inside, found, "The user sees it.\n"] {
        let Next::Run { number, what } = next else {
            panic!("{next:?}")
        };
        match what {
            Request::Find(asked) => {
                assert_eq!(asked.group.as_deref(), Some("Customer"));
                assert_eq!(
                    (asked.of.as_deref(), asked.sort.as_deref()),
                    (Some("Total"), Some("sum"))
                );
            }
            Request::Save(asked) => {
                assert_eq!(asked.rows.as_str(), "@rows1");
                assert_eq!(asked.name, "Spending by customer");
                assert_eq!(asked.columns, ["Customer", "sum of Total"]);
                offered = true;
            }
            _ => {}
        }
        next = match looking.ran(number, Outcome::Good(said.into())) {
            Next::Ask(again) => hears(&list, &again, &mut looking),
            next => panic!("{next:?}"),
        };
    }
    assert!(matches!(next, Next::Over(Ended::Answered)), "{next:?}");
    assert!(offered);
    let logged: Vec<_> = (0..5).map(|_| line.recv_timeout(LONG).unwrap()).collect();
    assert_eq!(logged[3], "answered a call, 4 tools, 3 results");
    assert_eq!(logged[4], "answered a result, 4 tools, 4 results");
    fs::remove_dir_all(&dir).unwrap();
}

/// The other two models of the list: one is there, for `https`, and one cannot be used.
#[test]
fn the_list_of_the_disk() {
    let list = List::parse(LISTED).unwrap();
    let Found::Good(entry) = list.find("badcert") else {
        panic!("badcert");
    };
    assert!(entry.here && entry.address.secure());
    assert_eq!(entry.place, "The untrusted server");
    assert_eq!(
        list.find("plain"),
        Found::Bad("plain: plain http is not allowed for this address")
    );
}
