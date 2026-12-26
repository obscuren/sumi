//! How much memory the largest answer to a search takes, and an answer of the model after one. Kokoro has 22 MiB
//! for everything.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

use kami::WindowRow;
use kami::find::{Cell, FoundColumn, PAGE, Query, ROWS};
use kami::semantics::{Node, Role, Snapshot, Surface, Worth};
use kokoro::{Act, Kokoro, StepState, Ticket, Wants};
use sumi_ai::fake::Fake;
use sumi_ai::{Call, Entry, Model, Models, Piece, Place};
use sumi_exchange::find::{Assembler, Engine, Rows, parts};

/// Counts what is allocated. While something grows, its old place and its new one both count.
struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);
/// All threads are counted together, so one test runs at a time.
static ONE: Mutex<()> = Mutex::new(());

#[global_allocator]
static COUNTING: Counting = Counting;

// SAFETY: every call goes on to the system's allocator with the same arguments.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = NOW.fetch_add(layout.size(), Relaxed) + layout.size();
        MOST.fetch_max(now, Relaxed);
        // SAFETY: as the caller has to see to it.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Relaxed);
        // SAFETY: as the caller has to see to it.
        unsafe { System.dealloc(at, layout) }
    }
}

const TABLE: u64 = 900;
/// Half of what Kokoro may have, so that its window and its conversation have the rest.
const HALF: usize = 11 << 20;

/// So many rows, each in a group of its own. The cells of the first column have `long` letters.
struct Short {
    rows: usize,
    long: usize,
}

impl Rows for Short {
    fn len(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> Vec<FoundColumn> {
        let worth = |digits| {
            let unit = String::new();
            Some(Worth { digits, unit })
        };
        let column = |name: &str, worth| FoundColumn {
            name: name.into(),
            worth,
        };
        vec![column("A", None), column("B", worth(0))]
    }

    fn cell(&self, at: usize, column: usize) -> Cell {
        match column {
            0 => Cell {
                text: format!("{at:0>long$}", long = self.long),
                amount: None,
            },
            _ => Cell {
                text: "1".into(),
                amount: Some(1),
            },
        }
    }
}

/// What the app sends for this search, or nothing if it is too much for one answer.
fn sent(rows: &Short, query: &Query) -> Option<Vec<Vec<u8>>> {
    let place = |id: u64| Some(id.checked_sub(TABLE + 1)? as usize);
    let mut engine = Engine::new(query.clone(), rows, &place).ok()?;
    while !engine.step(rows, 1_000).ok()? {}
    parts(&Ok(engine.end())).ok()
}

fn shop() -> (WindowRow, Snapshot) {
    let row = WindowRow {
        window: 1,
        generation: 1,
        app: "Print Shop".into(),
        title: "Orders".into(),
        here: true,
        describes: true,
        ..WindowRow::default()
    };
    let window = Node::new(1, None, Role::Group);
    let mut table = Node::new(TABLE, Some(1), Role::Table);
    table.label = "Orders".into();
    table.rows = Some(ROWS as u64);
    let header = |(at, name): (u64, &str)| {
        let mut header = Node::new(TABLE + at, Some(TABLE), Role::Header);
        header.label = name.into();
        header.worth = (at == 2).then(Worth::default);
        header
    };
    let headers = [(1, "A"), (2, "B")].map(header);
    let surface = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    let mut snapshot = Snapshot::new(surface, 1);
    snapshot.nodes = [window, table].into_iter().chain(headers).collect();
    snapshot.check().unwrap();
    (row, snapshot)
}

/// The name after which this stands in what the model got.
fn name(told: &str, what: &str) -> String {
    let line = told.lines().find(|line| line.contains(what)).unwrap();
    let names = line.split(|c: char| c != '@' && !c.is_ascii_alphanumeric());
    names
        .into_iter()
        .find(|n| n.starts_with('@'))
        .unwrap()
        .into()
}

/// What the model was told last, and the ticket for what it says now.
fn asked(acts: Vec<Act>) -> (Ticket, String) {
    let Some(Act::Ask {
        ticket,
        conversation,
        ..
    }) = acts.into_iter().last()
    else {
        panic!("nothing is asked")
    };
    let told = match conversation.entries().last() {
        Some(Entry::Result(_, text)) => text.into(),
        _ => String::new(),
    };
    (ticket, told)
}

fn calls(kokoro: &mut Kokoro, ticket: Ticket, name: &str, arguments: String) -> (Ticket, Wants) {
    let call = Call {
        number: 1,
        name: name.into(),
        arguments,
    };
    assert!(kokoro.piece(ticket, Ok(Piece::Call(call))).is_empty());
    let mut acts = kokoro.piece(ticket, Ok(Piece::End { cut_short: false }));
    match acts.pop() {
        Some(Act::Run { ticket, what }) => (ticket, what),
        _ => panic!("nothing runs"),
    }
}

/// Kokoro waits for what the app finds.
fn searches(rest: &str) -> (Kokoro, Ticket, Query) {
    searches_for("Which is the largest?", rest)
}

fn searches_for(question: &str, rest: &str) -> (Kokoro, Ticket, Query) {
    let model = Model::new("mac", Place::Another("My Mac".into()), true);
    let models = Fake::new().with_tools().with_models(vec![model]);
    let mut kokoro = Kokoro::default();
    let (row, inside) = shop();
    for act in kokoro.front() {
        match act {
            Act::ListModels(ticket) => drop(kokoro.models(ticket, models.list())),
            Act::ListWindows(ticket) => drop(kokoro.windows(ticket, Ok(vec![row.clone()]))),
            _ => panic!("no window is read here"),
        }
    }
    kokoro.typed(question);
    let mut acts = kokoro.enter();
    while let Some(act) = acts.pop_if(|act| !matches!(act, Act::Ask { .. })) {
        acts.extend(match act {
            Act::ListModels(ticket) => kokoro.models(ticket, models.list()),
            Act::ListWindows(ticket) => kokoro.windows(ticket, Ok(vec![row.clone()])),
            _ => panic!("no window is read here"),
        });
    }
    let (ticket, _) = asked(acts);
    let (ticket, _) = calls(&mut kokoro, ticket, "windows", "{}".into());
    // The list tells a little of the window in front.
    let mut acts = kokoro.windows(ticket, Ok(vec![row.clone()]));
    let Some(Act::Run { ticket, .. }) = acts.pop() else {
        panic!("nothing is read")
    };
    let (ticket, list) = asked(kokoro.read(ticket, Ok(inside.clone())));
    let window = format!("{{\"window\": \"{}\"}}", name(&list, "Print Shop"));
    let (ticket, _) = calls(&mut kokoro, ticket, "look", window);
    let (ticket, inside) = asked(kokoro.read(ticket, Ok(inside)));
    let find = format!("{{\"in\": \"{}\", {rest}}}", name(&inside, "rows"));
    let (ticket, what) = calls(&mut kokoro, ticket, "find", find);
    let Wants::Found(_, query) = what else {
        panic!("no search")
    };
    (kokoro, ticket, query)
}

/// From the first part to the text for the model, on top of what was there. Then nothing of it is left.
fn takes(kokoro: &mut Kokoro, ticket: Ticket, sent: &[Vec<u8>]) -> usize {
    let before = NOW.load(Relaxed);
    MOST.store(before, Relaxed);
    let mut whole = Assembler::new();
    let mut acts = Vec::new();
    for part in sent {
        if let Some(answer) = whole.push(part).unwrap() {
            acts = kokoro.found(ticket, Ok(answer));
        }
    }
    let most = MOST.load(Relaxed) - before;
    let (_, told) = asked(acts);
    let turn = kokoro.turns().last().unwrap();
    assert_eq!(turn.steps.last().unwrap().state, StepState::Done, "{told}");
    // The text stands in the conversation and for the person, and not much else.
    let left = NOW.load(Relaxed) - before;
    assert!(left < 256 << 10, "{left}");
    most
}

/// There is one at a time: Kami asks an app one thing after the other, and Kokoro drops what was found as soon as
/// it has the text of it.
#[test]
fn the_largest_answer_takes_less_than_half() {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    const GROUPS: &str = r#""group": "A", "of": "B", "sort": "sum""#;
    let (_, _, query) = searches(GROUPS);
    // Very many short groups take the most. Fewer long ones fill the answer too.
    for (long, least) in [(5, 18_000), (900, 500)] {
        let sizes = (1..=ROWS / 500).rev().map(|n| n * 500);
        let mut all = sizes.filter_map(|rows| Some((rows, sent(&Short { rows, long }, &query)?)));
        let (rows, sent) = all.next().unwrap();
        assert!(rows >= least, "{rows}");
        let (mut kokoro, ticket, _) = searches(GROUPS);
        let most = takes(&mut kokoro, ticket, &sent);
        println!("{rows} groups take {most} bytes");
        assert!(most < HALF, "{most}");
    }
    let (mut kokoro, ticket, query) = searches(&format!("\"first\": {PAGE}"));
    let rows = Short {
        rows: ROWS,
        long: 1024,
    };
    let most = takes(&mut kokoro, ticket, &sent(&rows, &query).unwrap());
    println!("a page takes {most} bytes");
    assert!(most < 1 << 20, "{most}");
}

/// The numbers of the answer are compared with all that the model was told. A long list of them, of the model or of
/// the person, takes little more than its text.
#[test]
fn an_answer_full_of_numbers_takes_little() {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    const REST: &str = r#""first": 1"#;
    let ones = "1 ".repeat(50 << 10);
    let many: String = (0..100 << 10)
        .step_by(8)
        .map(|n| format!("{n:07} "))
        .collect();
    let short = "It is 77.7.".to_string();
    let answers = [
        ("Which?", "1 ".repeat(128 << 10)),
        ("Which?", "1-".repeat(128 << 10)),
        ("Which?", many.repeat(2)),
        (&*ones, short.clone()),
        (&*many, short),
    ];
    for (question, answer) in answers {
        let (mut kokoro, ticket, query) = searches_for(question, REST);
        let rows = Short { rows: 10, long: 5 };
        let mut whole = Assembler::new();
        let mut acts = Vec::new();
        for part in sent(&rows, &query).unwrap() {
            if let Some(answer) = whole.push(&part).unwrap() {
                acts = kokoro.found(ticket, Ok(answer));
            }
        }
        let (ticket, _) = asked(acts);
        let size = answer.len();
        let before = NOW.load(Relaxed);
        MOST.store(before, Relaxed);
        for part in answer.as_bytes().chunks(1 << 10) {
            let part = str::from_utf8(part).unwrap().into();
            assert!(kokoro.piece(ticket, Ok(Piece::Text(part))).is_empty());
        }
        assert!(
            kokoro
                .piece(ticket, Ok(Piece::End { cut_short: false }))
                .is_empty()
        );
        let most = MOST.load(Relaxed) - before;
        println!("{} and {size} bytes take {most}", question.len());
        assert!(kokoro.turns().last().unwrap().did.is_some());
        assert!(most < 3 << 20, "{most}");
    }
}
