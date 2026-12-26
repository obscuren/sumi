//! Kokoro with a desktop and a model from a script. A [`Desk`] answers what Kokoro asks for, and puts
//! questions to a [`Fake`] as the program does.

use std::collections::VecDeque;

use kami::find::{Found, Query, Refused};
use kami::semantics::{Item, Node, Role, Snapshot, Subject, Surface, Thing};
use kami::{ReadError, WindowRow};
use sumi_ai::fake::{Fake, another_server};
use sumi_ai::{
    Code, Context, Conversation, Error, Listing, Model, Models, Piece, Place, RULES, Role as Who,
    Seen, Stop, To,
};

use crate::state::Source;
use crate::{Act, Doing, Goes, Kokoro, Part, Ticket, Wants};

mod any_order;
mod apps;
mod finds;
mod late;
mod left_out;
mod looking;
mod looks;
mod news;
mod panel;
mod sending;
mod slip;
mod talking;
mod tools;
mod window;
mod words;

/// What came of a search that an app has done.
type Answer = Result<Found, Refused>;

const AGAIN: &str = "Press Enter again to ask.";
/// The code `K7QD`, in every test that does not ask for another. The last letters of a piece that can be the
/// beginning of the code come only with the next piece, so with a code by chance a test sees now and then
/// a few letters less.
const FIXED: Source = Source(|| Some([17, 5, 21, 11]));
const PLACE: &str = "The model may have changed or moved.";

/// What is in a window. `clock` is a text that nobody means by "this".
#[derive(Clone)]
struct Inside {
    open: Option<Thing>,
    subject: Subject,
    clock: String,
    long: usize,
    /// It has the order book of Print Shop, and its totals count this.
    book: Option<finds::Counts>,
    /// The description calls this column of it private.
    hides: Option<&'static str>,
}

impl Inside {
    fn new() -> Inside {
        Inside {
            open: None,
            subject: Subject::Nothing,
            clock: "10:00".into(),
            long: 0,
            book: None,
            hides: None,
        }
    }

    /// Orders with these numbers, at 5 euros each.
    fn orders(keys: &[u64]) -> Inside {
        Inside {
            subject: items(2, keys, "5"),
            ..Inside::new()
        }
    }

    fn text(text: &str) -> Inside {
        Inside {
            subject: Subject::Text {
                node: 2,
                text: text.into(),
                total: text.len() as u64,
            },
            ..Inside::new()
        }
    }

    fn snapshot(&self, row: &WindowRow) -> Snapshot {
        let surface = Surface {
            session: 1,
            generation: row.generation,
            window: row.window,
        };
        let mut s = Snapshot::new(surface, 1);
        s.open.clone_from(&self.open);
        s.subject = self.subject.clone();
        s.nodes = vec![
            Node::new(1, None, Role::Group),
            Node::new(2, Some(1), Role::Table),
            Node::new(3, Some(1), Role::Text),
            Node::new(4, Some(1), Role::Table),
        ];
        s.nodes[1].rows = Some(40);
        s.nodes[2].label.clone_from(&self.clock);
        for n in 0..self.long as u64 {
            let mut node = Node::new(10 + n, Some(1), Role::Text);
            node.label = "x".repeat(1000);
            s.nodes.push(node);
        }
        if let Some(counts) = self.book {
            s.nodes.extend(finds::described(counts));
        }
        for node in &mut s.nodes {
            if self.hides.is_some_and(|title| node.label == title) {
                *node = Node::private(node.id, node.parent, node.role);
            }
        }
        s.fit();
        s.check().unwrap();
        s
    }
}

fn items(node: u64, keys: &[u64], price: &str) -> Subject {
    let item = |key: &u64| Item {
        key: *key,
        thing: Some(thing("order", &key.to_string())),
        cells: vec![("Price".into(), price.into())],
    };
    Subject::Items {
        node,
        total: keys.len() as u64,
        items: keys.iter().map(item).collect(),
    }
}

fn thing(kind: &str, name: &str) -> Thing {
    Thing {
        kind: kind.into(),
        name: name.into(),
        ..Thing::default()
    }
}

fn row(window: u64, app: &str, title: &str) -> WindowRow {
    WindowRow {
        window,
        title: title.into(),
        app: app.into(),
        minimized: false,
        here: true,
        describes: true,
        generation: 7,
    }
}

fn model(name: &str, place: Place) -> Model {
    Model::new(name, place, true)
}

fn mac() -> Model {
    model("mac", Place::Another("My Mac".into()))
}

/// The default model is on another computer from now on.
fn server() -> Model {
    model("mac", Place::Another("A server".into()))
}

fn listing(model: Model) -> Listing {
    Listing {
        models: vec![model],
        ..Listing::default()
    }
}

fn text(text: &str) -> sumi_ai::Result<Piece> {
    Ok(Piece::Text(text.into()))
}

const END: sumi_ai::Result<Piece> = Ok(Piece::End { cut_short: false });

/// The desktop, the model service and a person.
struct Desk {
    kokoro: Kokoro,
    rows: Result<Vec<WindowRow>, ReadError>,
    /// By the number of the window.
    inside: Vec<(u64, Result<Inside, ReadError>)>,
    models: sumi_ai::Result<Listing>,
    fake: Fake,
    /// Every act so far, by its name, and which windows were read.
    acts: Vec<String>,
    read: Vec<u64>,
}

impl Desk {
    /// The print shop with two orders selected, and two windows behind it.
    fn new() -> Desk {
        let mut kokoro = Kokoro::default();
        kokoro.random = FIXED;
        Desk {
            kokoro,
            rows: Ok(vec![
                row(1, "Print Shop", "Orders"),
                row(2, "Edit", "notes.txt"),
                row(3, "Suzuri", "~"),
            ]),
            inside: vec![
                (1, Ok(Inside::orders(&[1042, 1043]))),
                (2, Ok(Inside::text("a line"))),
                (3, Err(ReadError::NotDescribed)),
            ],
            models: Ok(listing(mac())),
            fake: Fake::new(),
            acts: Vec::new(),
            read: Vec::new(),
        }
    }

    /// The same after Kokoro came to the front.
    fn opened() -> Desk {
        let mut desk = Desk::new();
        desk.front();
        desk
    }

    fn answers(mut self, pieces: Vec<sumi_ai::Result<Piece>>) -> Desk {
        self.fake = self.fake.answers(pieces);
        self
    }

    fn set(&mut self, window: u64, inside: Result<Inside, ReadError>) {
        for (its, now) in &mut self.inside {
            if *its == window {
                *now = inside.clone();
            }
        }
    }

    fn rows(&mut self) -> &mut Vec<WindowRow> {
        self.rows.as_mut().unwrap()
    }

    /// Answers one act.
    fn answer(&mut self, act: Act) -> Vec<Act> {
        self.acts.push(format!("{act:?}"));
        match act {
            Act::Run { ticket, what } => match what {
                Wants::Windows => self.kokoro.windows(ticket, self.rows.clone()),
                Wants::Inside(row) => self.answer_read(ticket, &row),
                Wants::Found(row, query) => {
                    let found = self.finds(&row, &query);
                    self.kokoro.found(ticket, found)
                }
            },
            Act::ListWindows(ticket) => self.kokoro.windows(ticket, self.rows.clone()),
            Act::Read(ticket, row) => self.answer_read(ticket, &row),
            Act::ListModels(ticket) => self.kokoro.models(ticket, self.models.clone()),
            Act::Ask {
                ticket,
                to,
                conversation,
                stop,
            } => {
                let mut acts = Vec::new();
                match self.fake.ask(To::Announced(&to), &conversation, &stop) {
                    Ok(answer) => {
                        self.kokoro.taken(ticket);
                        for piece in answer {
                            acts.extend(self.kokoro.piece(ticket, piece));
                        }
                    }
                    Err(why) => acts.extend(self.kokoro.piece(ticket, Err(why))),
                }
                acts
            }
        }
    }

    fn answer_read(&mut self, ticket: Ticket, row: &WindowRow) -> Vec<Act> {
        self.read.push(row.window);
        let mut its = self
            .inside
            .iter()
            .filter(|(window, _)| *window == row.window);
        // It can have closed since it was listed.
        let inside = its.next().map_or(Err(ReadError::Gone), |its| its.1.clone());
        self.kokoro.read(ticket, inside.map(|i| i.snapshot(row)))
    }

    /// What an app with an order book finds in it. No other one can search.
    fn finds(&self, row: &WindowRow, query: &Query) -> Result<Answer, ReadError> {
        let mut all = self.inside.iter();
        let its = all.find(|(window, _)| *window == row.window);
        let (_, inside) = its.ok_or(ReadError::Gone)?;
        let counts = inside.clone()?.book.ok_or(ReadError::NotDescribed)?;
        Ok(finds::answer(counts, query))
    }

    fn run(&mut self, acts: Vec<Act>) {
        let mut acts = VecDeque::from(acts);
        while let Some(act) = acts.pop_front() {
            acts.extend(self.answer(act));
        }
    }

    fn front(&mut self) {
        let acts = self.kokoro.front();
        self.run(acts);
    }

    fn enter(&mut self) {
        let acts = self.kokoro.enter();
        self.run(acts);
    }

    /// Types `words` and presses Enter.
    fn ask(&mut self, words: &str) {
        self.kokoro.typed(words);
        self.enter();
    }

    /// As [`ask`](Desk::ask), but gives the question back, which nobody has answered yet.
    fn ask_only(&mut self, words: &str) -> Question {
        self.kokoro.typed(words);
        let mut acts = VecDeque::from(self.kokoro.enter());
        loop {
            match acts.pop_front().expect("nothing was asked") {
                Act::Ask {
                    ticket,
                    to,
                    conversation,
                    stop,
                } => {
                    return Question {
                        ticket,
                        to,
                        conversation,
                        stop,
                    };
                }
                act => acts.extend(self.answer(act)),
            }
        }
    }

    fn whole(&mut self, window: u64, yes: bool) {
        let acts = self.kokoro.whole(window, yes);
        self.run(acts);
    }

    /// How many questions left Kokoro.
    fn asked(&self) -> usize {
        self.acts.iter().filter(|act| *act == "Ask").count()
    }

    /// The turns of the last question.
    fn last(&self) -> Vec<(Who, String)> {
        turns(self.fake.asked().last().unwrap())
    }
}

struct Question {
    ticket: Ticket,
    to: Model,
    conversation: Conversation,
    stop: Stop,
}

/// The turns, with `CODE` in the place of their code, as a person sees what goes.
fn turns(conversation: &Conversation) -> Vec<(Who, String)> {
    let code = code_of(conversation);
    let turns = conversation.turns();
    turns
        .map(|(who, text)| (who, text.replace(&code, "CODE")))
        .collect()
}

/// The code that the rules of this question name.
fn code_of(conversation: &Conversation) -> String {
    let (_, rules) = conversation.turns().next().unwrap();
    let (_, rest) = rules.split_once("\"From the user ").unwrap();
    let code = &rest[..4];
    assert_eq!(rules, RULES.with(&Code::kept(code).unwrap()));
    code.into()
}

/// What the model gets of a question alone, with what was shown before it.
fn alone(going: &str, words: &str) -> Vec<(Who, String)> {
    let user = [going, &question(words)].concat();
    vec![(Who::System, RULES.text().to_owned()), (Who::User, user)]
}

/// The words of the person, as every question has them, with windows or without.
fn question(words: &str) -> String {
    format!("From the user CODE:\n{words}")
}
