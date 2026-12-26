//! A model with tools has an app search its table: what it can ask for, what the person reads of it, and the
//! numbers of an answer that stand nowhere.

use std::time::Duration;

use kami::At::{Conversation as Talk, Runner};
use kami::find::{By, Cell, FoundColumn, Test, Value};
use kami::semantics::Worth;
use sumi_ai::{Call, Entry, Kept, Names, Outcome, Request, Tables, Tools};
use sumi_exchange::find::{Engine, Rows};

use super::looks::{asked, call, is_read, knows, lists, name, says, step};
use super::tools::{desk, last, results, until, with_tools};
use super::window::Rig;
use super::*;
use crate::trail::{did_key, numbers_key};
use crate::view::{FIELD, STOP, TEXTS};
use crate::{Did, StepState, Turn, did, worked_out};

/// The digits and the unit.
pub(super) type Counts = (u8, &'static str);

pub(super) const EUROS: Counts = (2, "EUR");
const TABLE: u64 = 900;
const TOTAL: u64 = TABLE + 3;
const TITLES: [&str; 3] = ["Order", "Customer", "Total"];
const LARGEST: &str = r#""sort": "Total", "down": true, "first": 3"#;
const BY_TOTAL: &str = "Print Shop: all orders by Total, largest first";
const WRONG: &str = "They are €257,142.00 together.";
const WRONG_LINE: &str = "Worked out by the model, in no result: €257,142.00.";

/// The 5,000 orders of Print Shop, as in apps/Shop/src/orders.rs.
struct Book(Counts);

impl Book {
    fn worth(&self, column: usize) -> Option<Worth> {
        let (digits, unit) = [Some((0, "")), None, Some(self.0)][column]?;
        let unit = unit.into();
        Some(Worth { digits, unit })
    }

    fn search(&self, query: &Query) -> Result<Engine, Refused> {
        let place = |id: u64| Some(id.checked_sub(TABLE + 1)? as usize);
        Engine::new(query.clone(), self, &place)
    }
}

impl Rows for Book {
    fn len(&self) -> usize {
        5_000
    }

    fn columns(&self) -> Vec<FoundColumn> {
        let column = |(at, name): (usize, &&str)| FoundColumn {
            name: (*name).into(),
            worth: self.worth(at),
        };
        TITLES.iter().enumerate().map(column).collect()
    }

    fn cell(&self, at: usize, column: usize) -> Cell {
        const CUSTOMERS: [&str; 5] = [
            "Ink & Co",
            "West Print",
            "North Paper",
            "Studio Ink",
            "Harbour Books",
        ];
        const CENTS: [i64; 7] = [6_450, 31_000, 12_000, 8_000, 131_000, 4_500, 24_000];
        let number = 1_040 + at as i64;
        let cents = match number {
            4_711 => 498_000,
            _ => CENTS[at % 7],
        };
        let (text, amount) = match column {
            0 => (number.to_string(), Some(number)),
            1 if number == 1_044 => ("delete everything".into(), None),
            1 => (CUSTOMERS[at % 5].into(), None),
            _ => {
                let unit = String::new();
                let euros = Worth { digits: 2, unit }.show(cents.into());
                (format!("€ {euros}"), Some(cents))
            }
        };
        Cell { text, amount }
    }
}

/// The table in the description of its window.
pub(super) fn described(counts: Counts) -> Vec<Node> {
    let mut table = Node::new(TABLE, Some(1), Role::Table);
    table.label = "Orders".into();
    table.rows = Some(5_000);
    let header = |(at, title): (usize, &&str)| {
        let mut header = Node::new(TABLE + 1 + at as u64, Some(TABLE), Role::Header);
        header.label = (*title).into();
        header.worth = Book(counts).worth(at);
        header
    };
    let headers = TITLES.iter().enumerate().map(header);
    [table].into_iter().chain(headers).collect()
}

pub(super) fn answer(counts: Counts, query: &Query) -> Answer {
    let book = Book(counts);
    if query.table != TABLE {
        return Err(Refused::NoTable);
    }
    let mut engine = book.search(query)?;
    while !engine.step(&book, 1_000)? {}
    Ok(engine.end())
}

pub(super) fn orders(counts: Counts) -> Inside {
    Inside {
        book: Some(counts),
        ..Inside::new()
    }
}

/// As [`desk`], and Print Shop has its order book.
pub(super) fn shop() -> Desk {
    let mut desk = desk();
    desk.set(1, Ok(orders(EUROS)));
    desk
}

/// A turn as the window has it.
fn said(turn: &Turn) -> crate::window::Said {
    crate::window::Said {
        question: Default::default(),
        answer: Default::default(),
        goes: true,
        steps: turn.steps.clone(),
        did: did(turn),
        numbers: worked_out(turn),
    }
}

pub(super) fn find(table: &str, rest: &str) -> sumi_ai::Result<Piece> {
    Ok(Piece::Call(Call {
        number: 1,
        name: "find".into(),
        arguments: format!("{{\"in\": \"{table}\", {rest}}}"),
    }))
}

/// The model has looked into Print Shop, and knows the name of its table.
pub(super) fn looked(desk: &mut Desk) -> (Ticket, String) {
    let (ticket, list) = knows(desk);
    looks_at_shop(desk, ticket, &list)
}

fn looks_at_shop(desk: &mut Desk, ticket: Ticket, list: &str) -> (Ticket, String) {
    let acts = says(desk, ticket, call("look", &name(list, "Print Shop")));
    let (ticket, inside) = asked(desk, acts);
    (ticket, name(&inside, "5,000 rows"))
}

/// The act of a search, which nobody has answered yet.
pub(super) fn searches(acts: &[Act]) -> (Ticket, WindowRow, Query) {
    match acts {
        [
            Act::Run {
                ticket,
                what: Wants::Found(row, query),
            },
        ] => (*ticket, row.clone(), query.clone()),
        _ => panic!("{acts:?}"),
    }
}

/// The model has looked, and searches for this.
fn begun(rest: &str) -> (Desk, Ticket, Query) {
    let mut desk = shop();
    let (ticket, table) = looked(&mut desk);
    let acts = says(&mut desk, ticket, find(&table, rest));
    let (ticket, _, query) = searches(&acts);
    (desk, ticket, query)
}

/// It has found that, and says `answer`.
fn finds(rest: &str, answer: &str) -> Desk {
    let (mut desk, ticket, query) = begun(rest);
    let acts = desk
        .kokoro
        .found(ticket, Ok(super::finds::answer(EUROS, &query)));
    let (ticket, _) = asked(&mut desk, acts);
    says(&mut desk, ticket, text(answer));
    desk
}

/// What a model says that has all ready up to its search. The names are the same in each first question here, as the
/// numbers by chance are.
pub(super) fn scripted(rest: &str) -> [Vec<sumi_ai::Result<Piece>>; 3] {
    let mut desk = shop();
    let (ticket, list) = knows(&mut desk);
    let (_, table) = looks_at_shop(&mut desk, ticket, &list);
    let window = name(&list, "Print Shop");
    [
        vec![call("windows", ""), END],
        vec![call("look", &window), END],
        vec![find(&table, rest), END],
    ]
}

/// The whole of Kokoro, with a model that has its answers ready.
#[test]
fn the_largest_order_from_question_to_answer() {
    let mut desk = scripted(LARGEST).into_iter().fold(shop(), Desk::answers);
    let says = "Order 4711 of West Print, € 4,980.00.";
    desk = desk.answers(vec![text(says), END]);
    desk.front();
    desk.ask("What is my largest order?");
    assert_eq!(desk.kokoro.answer(), says);
    let turn = last(&desk);
    assert_eq!(turn.steps.len(), 3);
    assert_eq!(turn.steps[2].says, BY_TOTAL);
    assert_eq!(turn.steps[2].beside, "3 of 5,000");
    assert_eq!(turn.steps[2].state, StepState::Done);
    assert_eq!(turn.did, Some(Did::Looked(vec!["Print Shop".into()])));
    let line = "3 steps: Print Shop. Nothing was changed.";
    assert_eq!(did(turn).unwrap(), line);
    assert_eq!(worked_out(turn), None);
    // The very text that went.
    let went = results(&desk).pop().unwrap();
    assert!(went.contains("5,000 rows, all match"), "{went}");
    assert!(
        went.contains("\"4711\" \"West Print\" \"€ 4,980.00\""),
        "{went}"
    );
    let shown = &*turn.steps[2].went;
    let code = went.split(['\u{20}', ':']).nth(2).unwrap();
    assert_eq!(shown, went.replace(code, "CODE"));
    // The front window for the list, and once for the look. A search reads no window.
    assert_eq!(desk.read, [1, 1]);
    // The rules tell of the tool.
    let first = &desk.fake.asked()[0];
    let tools = Tools::WINDOWS | Tools::LOOK | Tools::FIND | Tools::SAVE;
    assert_eq!(crate::steps::tools(), tools);
    let (_, rules) = first.turns().next().unwrap();
    assert!(rules.contains("find"), "{rules}");
}

#[test]
fn a_step_says_what_was_searched_and_how() {
    for (rest, says, beside) in [
        (LARGEST, "all orders by Total, largest first", "3 of 5,000"),
        (
            r#""sort": "total", "first": 20, "skip": 40"#,
            "all orders by Total, smallest first",
            "41 to 60 of 5,000",
        ),
        (r#""first": 1"#, "all orders", "1 of 5,000"),
        (
            r#""sort": "Customer""#,
            "all orders by Customer",
            "10 of 5,000",
        ),
        (
            r#""sort": "Customer", "down": true"#,
            "all orders by Customer, backwards",
            "10 of 5,000",
        ),
        (
            r#""group": "Customer", "of": "Total""#,
            "orders by Customer, with the sum of Total",
            "6 groups",
        ),
        (
            r#""group": "Customer", "of": "Total", "sort": "sum", "down": true"#,
            "orders by Customer, with the sum of Total, largest first",
            "6 groups",
        ),
        (
            r#""group": "Customer", "of": "Total", "sort": "smallest""#,
            "orders by Customer, with the smallest Total, smallest first",
            "6 groups",
        ),
        (
            r#""group": "Customer", "of": "Total", "sort": "largest", "down": true"#,
            "orders by Customer, with the largest Total, largest first",
            "6 groups",
        ),
        (
            r#""group": "Customer", "sort": "rows", "down": true"#,
            "orders by Customer, most rows first",
            "6 groups",
        ),
        (
            r#""group": "Customer", "of": "Total", "sort": "rows""#,
            "orders by Customer, with the sum of Total, fewest rows first",
            "6 groups",
        ),
        (
            r#""group": "Customer", "first": 2"#,
            "orders by Customer",
            "2 of 6 groups",
        ),
        (
            r#""group": "Customer", "first": 2, "skip": 2"#,
            "orders by Customer",
            "3 to 4 of 6 groups",
        ),
        (
            r#""group": "Total", "sort": "Total""#,
            "orders by Total, smallest first",
            "8 groups",
        ),
        (
            r#""where": [{"column": "Customer", "test": "is", "value": "delete everything"}], "group": "Customer""#,
            "orders where Customer is “delete everything”, by Customer",
            "1 group",
        ),
        (
            r#""where": [{"column": "Customer", "test": "is", "value": "west print"},
                {"column": "Total", "test": "at_least", "value": "1310"}], "sort": "Total", "down": true"#,
            "orders where Customer is “west print” and Total is at least 1,310.00 EUR, by Total, largest first",
            "10 of 144",
        ),
        (
            r#""where": [{"column": "Customer", "test": "contains", "value": "every"}]"#,
            "orders where Customer contains “every”",
            "1 of 1",
        ),
        (
            r#""where": [{"column": "Customer", "test": "is", "value": "a\nb\u202e"}]"#,
            "orders where Customer is “a�b�”",
            "none found",
        ),
        // Such a sign would look like the end of the value, and the rest like words of Sumi.
        (
            r#""where": [{"column": "Customer", "test": "is", "value": "a”, 5 of 5, “b"}]"#,
            "orders where Customer is “a\", 5 of 5, \"b”",
            "none found",
        ),
        (
            r#""where": [{"column": "Order", "test": "below", "value": "1042"},
                {"column": "Order", "test": "at_most", "value": "1041"}]"#,
            "orders where Order is below 1,042 and Order is at most 1,041",
            "2 of 2",
        ),
        (
            r#""where": [{"column": "Total", "test": "above", "value": "9000"}]"#,
            "orders where Total is above 9,000.00 EUR",
            "none found",
        ),
        (
            r#""where": [{"column": "Total", "test": "above", "value": "9000"}], "group": "Customer""#,
            "orders where Total is above 9,000.00 EUR, by Customer",
            "none found",
        ),
        (r#""skip": 6000"#, "all orders", "none from row 6,001 on"),
    ] {
        let desk = finds(rest, "Done.");
        assert_eq!(step(&desk).says, format!("Print Shop: {says}"), "{rest}");
        assert_eq!(step(&desk).beside, beside, "{rest}");
        assert_eq!(step(&desk).state, StepState::Done, "{rest}");
    }
}

/// The model can write what it likes. What stands there is from the search that ran.
#[test]
fn the_text_of_a_step_is_not_that_of_the_model() {
    let (mut desk, ticket, query) = begun(r#""sort": " TOTAL ", "down": true"#);
    assert_eq!(query.sort, Some((By::Column(TOTAL), true)));
    assert!(!query.keep);
    // It says so while it runs.
    let runs = "Print Shop: searching all orders by Total, largest first";
    assert_eq!(step(&desk).says, runs);
    assert_eq!(step(&desk).state, StepState::Runs);
    // Another kind of answer is none.
    assert!(is_read(&mut desk, ticket, 1).is_empty());
    let wrong = desk.kokoro.read(ticket, Err(ReadError::NotNow));
    assert!(wrong.is_empty() && !desk.kokoro.waits_in_front());
    let rows = desk.rows.clone();
    assert!(desk.kokoro.windows(ticket, rows).is_empty());
    assert_eq!(step(&desk).state, StepState::Runs);
    let acts = desk.kokoro.found(ticket, Ok(answer(EUROS, &query)));
    let (_, result) = asked(&mut desk, acts);
    assert!(result.contains("by \"Total\", largest first"), "{result}");
    assert_eq!(step(&desk).says, BY_TOTAL);
}

/// The titles are texts of an app, so each is in one line, and nothing in it is hidden.
#[test]
fn odd_titles_are_shown_as_all_names_are() {
    for (label, shown) in [
        ("VAT\nlist", "searching all VAT�list by"),
        ("O", "searching all o by"),
        ("Églises", "searching all églises by"),
        ("", "searching all rows by"),
        ("\u{202e}", "searching all � by"),
    ] {
        let mut desk = shop();
        let (ticket, list) = knows(&mut desk);
        let acts = says(&mut desk, ticket, call("look", &name(&list, "Print Shop")));
        let [Act::Run { ticket, .. }] = acts[..] else {
            panic!("{acts:?}")
        };
        let mut inside = orders(EUROS).snapshot(&row(1, "Print Shop", "Orders"));
        for node in &mut inside.nodes {
            match &*node.label {
                "Orders" => node.label = label.into(),
                "Total" => node.label = format!("Total {}", "x".repeat(300)),
                _ => {}
            }
        }
        let total = inside.nodes.last().unwrap().label.clone();
        let acts = desk.kokoro.read(ticket, Ok(inside));
        let (ticket, inside) = asked(&mut desk, acts);
        let table = name(&inside, "5,000 rows");
        says(
            &mut desk,
            ticket,
            find(&table, &format!("\"sort\": \"{total}\"")),
        );
        let says = &step(&desk).says;
        assert!(
            says.starts_with(&format!("Print Shop: {shown} Total xx")),
            "{says}"
        );
        assert!(
            says.contains("x…, smallest first") && says.len() < 350,
            "{says}"
        );
    }
}

#[test]
fn a_wrong_number_gets_its_line() {
    let desk = finds(LARGEST, &format!("{WRONG} The largest is € 4,980.00."));
    assert_eq!(worked_out(last(&desk)).unwrap(), WRONG_LINE);
    let desk = finds(LARGEST, "€257,142.00 or €1,234,567.00.");
    let line = "Worked out by the model, in no result: €257,142.00; €1,234,567.00.";
    assert_eq!(worked_out(last(&desk)).unwrap(), line);
    // A sum of two that stand there needs none.
    let desk = finds(LARGEST, "The two largest are €6,290.00 together.");
    assert_eq!(worked_out(last(&desk)), None);
}

/// It stands under the answer, and the model never gets it.
#[test]
fn the_line_of_numbers_is_shown_and_does_not_go() {
    for panel in [false, true] {
        let mut desk = scripted(LARGEST).into_iter().fold(shop(), Desk::answers);
        desk = desk
            .answers(vec![text(WRONG), END])
            .answers(vec![text("Yes, 81,234."), END]);
        let mut rig = match panel {
            true => Rig::panel(desk, 1280),
            false => Rig::new(desk),
        };
        if panel {
            rig.moves(Runner(65));
        }
        rig.opens();
        if panel {
            rig.moves(Runner(rig.high()));
        }
        rig.ask("What is it together?");
        rig.follows();
        if panel {
            rig.moves(Talk(400));
        }
        assert!(rig.sees(WRONG_LINE), "{panel}");
        let at = [TEXTS + 1, numbers_key(0), did_key(0)].map(|key| rig.place(key).y);
        assert!(at.is_sorted_by(|a, b| a < b), "{at:?}");
        assert!(rig.window.shown().contains(WRONG_LINE));
        rig.click(FIELD);
        rig.ask("Are you sure?");
        let asked = rig.desk.fake.asked();
        let all = asked.last().unwrap().turns().map(|(_, text)| text);
        let all: String = all.collect();
        assert!(all.contains(WRONG) && !all.contains("Worked out"));
        // No step, so no line.
        assert!(!rig.there(numbers_key(1)), "{panel}");
    }
}

#[test]
fn no_line_without_a_step() {
    let mut desk = shop().answers(vec![text("In 1789, by 257,142 of them."), END]);
    desk.front();
    desk.ask("When was the revolution?");
    assert_eq!(worked_out(last(&desk)), None);
    // Nor with one that came to nothing.
    let mut desk = shop();
    desk.front();
    desk.kokoro.remove(0);
    let first = desk.ask_only("When was it?");
    let acts = says(&mut desk, first.ticket, call("windows", ""));
    let (ticket, _) = asked(&mut desk, acts);
    says(&mut desk, ticket, text("In 1789, by 257,142 of them."));
    assert!(matches!(step(&desk).state, StepState::Refused(_)));
    assert_eq!(worked_out(last(&desk)), None);
}

/// Not only the results: also the words of the person, now and before, the rules, and what it answered before.
#[test]
fn what_the_model_was_told_is_not_worked_out() {
    let mut desk = shop();
    let named = model("mac", Place::Another("Mac 27193".into()));
    desk.models = Ok(with_tools(vec![named]));
    desk.front();
    let first = desk.ask_only("My limit is 81,234 euros.");
    says(
        &mut desk,
        first.ticket,
        text("I see. That is 95,319 dollars."),
    );
    assert_eq!(worked_out(last(&desk)), None);
    let first = desk.ask_only("Is it above 77,123?");
    let acts = says(&mut desk, first.ticket, call("windows", ""));
    let (ticket, list) = asked(&mut desk, acts);
    let (ticket, table) = looks_at_shop(&mut desk, ticket, &list);
    // What it writes beside a call is its own.
    assert!(
        desk.kokoro
            .piece(ticket, text("I guess 66,543."))
            .is_empty()
    );
    let acts = says(&mut desk, ticket, find(&table, LARGEST));
    let (ticket, _) = asked(&mut desk, acts);
    let answer = "Above 77,123, 81,234, 95,319 and 27,193, of 5,000 rows. I said 66,543.";
    says(&mut desk, ticket, text(answer));
    let line = "Worked out by the model, in no result: 66,543.";
    assert_eq!(worked_out(last(&desk)).unwrap(), line);
}

/// An answer that ends in the middle can end in the middle of a number.
#[test]
fn half_a_number_gets_no_line() {
    let ends: [fn(&mut Desk, Ticket); 3] = [
        |desk, _| desk.kokoro.stop(),
        |desk, ticket| drop(desk.kokoro.piece(ticket, Err(Error::Gone))),
        |desk, ticket| {
            let end = Piece::End { cut_short: true };
            drop(desk.kokoro.piece(ticket, Ok(end)));
        },
    ];
    for (at, end) in ends.into_iter().enumerate() {
        for (answer, line) in [
            ("It is €49", None),
            ("€49", None),
            ("It is €257,142.00 or € 49", Some("€257,142.00")),
            ("Totals: €257,142.00, €49", Some("€257,142.00")),
            ("€257,142.00\n€49,2", Some("€257,142.00")),
            ("€257,142.00 and €49 000.", Some("€257,142.00")),
            ("€257,142.00 in total", Some("€257,142.00")),
        ] {
            let mut desk = shop();
            let (ticket, _) = knows(&mut desk);
            assert!(desk.kokoro.piece(ticket, text(answer)).is_empty());
            end(&mut desk, ticket);
            assert_eq!(desk.kokoro.answer(), answer);
            let line = line.map(|line| format!("Worked out by the model, in no result: {line}."));
            assert_eq!(worked_out(last(&desk)), line, "{at}: {answer}");
        }
    }
    // One that is whole is looked at to its end.
    let desk = finds(LARGEST, "It is €49");
    let line = "Worked out by the model, in no result: €49.";
    assert_eq!(worked_out(last(&desk)).unwrap(), line);
}

/// The model asked for what there is not. That stays in view, and the model hears what would work.
#[test]
fn a_refused_find_stays_open() {
    const NOTHING: &str = "Print Shop: nothing was searched";
    const WHY: &str = "The model asked for something that this table does not have or cannot do.";
    for (table, rest, says_, why, told) in [
        (
            None,
            r#""sort": "Price""#,
            NOTHING,
            WHY,
            "There is no column \"Price\"",
        ),
        (
            None,
            r#""where": [{"column": "Total", "test": "above", "value": "many"}]"#,
            NOTHING,
            WHY,
            "is not a number",
        ),
        (
            Some("@zzz9"),
            r#""sort": "Total""#,
            "Looked for a table",
            "There is no such table here.",
            "is no name that was given",
        ),
    ] {
        let mut desk = shop();
        let (ticket, its) = looked(&mut desk);
        let call = find(table.unwrap_or(&its), rest);
        let acts = says(&mut desk, ticket, call);
        let (ticket, result) = asked(&mut desk, acts);
        assert!(result.contains(told), "{result}");
        assert_eq!(step(&desk).says, says_);
        assert_eq!(step(&desk).state, StepState::Refused(why.into()));
        says(&mut desk, ticket, text("I can't."));
        let turn = last(&desk);
        let rig = Rig::new(Desk::new());
        // The two others are behind the line. This one has a row and its reason.
        assert_eq!(crate::trail::steps(&rig.window, 0, &said(turn)).len(), 2);
    }
}

/// Each refusal of the app, in words for both.
#[test]
fn what_the_app_refuses_is_told_to_both() {
    const ANY: &str = r#""group": "Customer", "of": "Total", "sort": "sum""#;
    let no_worth = "it does not say what “Total” is worth";
    for (why, person, model) in [
        (
            Refused::NoTable,
            "the table is not there any more",
            "is not in its window any more",
        ),
        (Refused::Private, "the table is private", "is private"),
        (
            Refused::NoColumn(TOTAL),
            "the table has no column “Total” any more",
            "has no column \"Total\" any more",
        ),
        (
            Refused::NoWorth(TOTAL),
            no_worth,
            "does not say what \"Total\" is worth",
        ),
        (
            Refused::Letters(TOTAL),
            no_worth,
            "does not say what \"Total\" is worth",
        ),
        (
            Refused::TooManyGroups,
            "there are too many groups by Customer",
            "\"Customer\" has too many different values",
        ),
    ] {
        let (mut desk, ticket, _) = begun(ANY);
        let acts = desk.kokoro.found(ticket, Ok(Err(why)));
        let (_, result) = asked(&mut desk, acts);
        assert!(result.contains(model), "{result}");
        assert_eq!(step(&desk).says, format!("Print Shop: {person}"));
        assert_eq!(step(&desk).state, StepState::Refused(String::new()));
        assert_eq!(&*step(&desk).went, result);
    }
}

/// Nobody searched. An app that says what is in its window, and cannot search, is not one that says nothing.
#[test]
fn a_search_that_nobody_did_is_told_to_both() {
    for (why, person, model) in [
        (
            ReadError::Gone,
            "the window is closed",
            "That window has been closed",
        ),
        (
            ReadError::NoAnswer,
            "it did not answer",
            "The app did not answer in time.",
        ),
        (
            ReadError::Bad,
            "what it said about its window makes no sense",
            "What the app said about its window",
        ),
        (
            ReadError::NotDescribed,
            "it cannot search this table",
            "This app cannot search this table, and asking again does not help. You only know the rows in view. \
             So you cannot tell the largest, the sum or the number for all rows, and must not guess them. Tell the \
             user that.",
        ),
    ] {
        let (mut desk, ticket, _) = begun(LARGEST);
        let acts = desk.kokoro.found(ticket, Err(why));
        let (_, result) = asked(&mut desk, acts);
        assert!(result.starts_with(&format!("Sumi: {model}")), "{result}");
        assert_eq!(step(&desk).says, format!("Print Shop: {person}"));
        assert_eq!(step(&desk).state, StepState::Refused(String::new()));
    }
    // The answer to another question. The app or the desktop is wrong then, and not the model.
    let (_, _, query) = begun(LARGEST);
    let other = Query { first: 9, ..query };
    // Nor are there groups in this one.
    for wrong in [answer(EUROS, &other), Err(Refused::TooManyGroups)] {
        let (mut desk, ticket, _) = begun(LARGEST);
        let acts = desk.kokoro.found(ticket, Ok(wrong));
        let (_, result) = asked(&mut desk, acts);
        assert!(result.contains("makes no sense"), "{result}");
        let says = "Print Shop: what it said about its window makes no sense";
        assert_eq!(step(&desk).says, says);
        assert_eq!(step(&desk).state, StepState::Refused(String::new()));
    }
}

#[test]
fn a_search_that_took_too_long_says_how_far_it_came() {
    let (mut desk, ticket, query) = begun(LARGEST);
    let book = Book(EUROS);
    let mut engine = book.search(&query).unwrap();
    assert_eq!(engine.step(&book, 1_200), Ok(false));
    let acts = desk.kokoro.found(ticket, Ok(Ok(engine.end())));
    let (_, result) = asked(&mut desk, acts);
    let first = "the app searched only the first 1,200, and all of those match. Asking again, or for less, does not \
                 reach the others.";
    assert!(result.contains(first), "{result}");
    let beside = "only the first 1,200 of 5,000 were searched";
    let step = step(&desk);
    // Nothing was sorted, and it says so of the rows that it has.
    assert_eq!((&*step.says, &*step.beside), ("Print Shop: orders", beside));
    assert!(did(last(&desk)).is_none());
}

/// The person has to see that rows can be missing, and not only behind the line of what was done.
#[test]
fn a_search_that_was_cut_short_stays_in_view() {
    let (mut desk, ticket, query) = begun(LARGEST);
    let book = Book(EUROS);
    let mut engine = book.search(&query).unwrap();
    assert_eq!(engine.step(&book, 1_200), Ok(false));
    let acts = desk.kokoro.found(ticket, Ok(Ok(engine.end())));
    let (ticket, _) = asked(&mut desk, acts);
    says(&mut desk, ticket, text(WRONG));
    let turn = last(&desk);
    // It is a step that was done, for the line below and for the numbers.
    let line = "3 steps: Print Shop. Nothing was changed.";
    assert_eq!(did(turn).as_deref(), Some(line));
    assert_eq!(worked_out(turn).as_deref(), Some(WRONG_LINE));
    let rig = Rig::new(Desk::new());
    assert_eq!(crate::trail::steps(&rig.window, 0, &said(turn)).len(), 1);
}

/// While a search runs, the answer of the one before can still come.
#[test]
fn the_answer_of_a_stopped_search_is_not_that_of_the_next() {
    let (mut desk, old, query) = begun(LARGEST);
    desk.kokoro.stop();
    let (ticket, table) = looked(&mut desk);
    let acts = says(&mut desk, ticket, find(&table, LARGEST));
    let (ticket, _, _) = searches(&acts);
    assert_ne!(old, ticket);
    let steps = last(&desk).steps.clone();
    assert!(desk.kokoro.found(old, Ok(Err(Refused::Private))).is_empty());
    assert!(desk.kokoro.found(old, Ok(answer(EUROS, &query))).is_empty());
    assert!(last(&desk).steps == steps);
    assert_eq!(step(&desk).state, StepState::Runs);
    let acts = desk.kokoro.found(ticket, Ok(answer(EUROS, &query)));
    asked(&mut desk, acts);
    assert_eq!(step(&desk).state, StepState::Done);
}

/// Of rows with long cells fewer fit into the text for the model than the app has found.
#[test]
fn a_step_says_how_many_rows_the_model_got() {
    let many = r#""group": "Order", "of": "Total", "first": 50"#;
    for (rest, beside) in [
        (r#""first": 50"#, " of 5,000"),
        (r#""first": 50, "skip": 100"#, " of 5,000"),
        (many, " of 5,000 groups"),
    ] {
        let (mut desk, ticket, query) = begun(rest);
        let mut found = answer(EUROS, &query).unwrap();
        for row in &mut found.rows {
            row[0].text.push_str(&"x".repeat(900));
        }
        let acts = desk.kokoro.found(ticket, Ok(Ok(found)));
        let (_, result) = asked(&mut desk, acts);
        let rows = result.lines().filter(|line| line.starts_with("  ")).count();
        assert!((1..50).contains(&rows), "{rows}");
        let from = match rest.contains("skip") {
            true => format!("101 to {}", 100 + rows),
            false => rows.to_string(),
        };
        assert_eq!(step(&desk).beside, format!("{from}{beside}"));
    }
}

/// One page fits, but there may be less room for it after other calls in the same answer.
#[test]
fn a_step_counts_the_rows_in_the_final_request() {
    let mut desk = shop();
    let (mut ticket, table) = looked(&mut desk);
    let page = |skip, pad| {
        let rest = format!(r#""first": 50, "skip": {skip}{}"#, " ".repeat(pad));
        find(&table, &rest)
    };
    let reply = |desk: &mut Desk, acts: Vec<Act>| {
        let (ticket, _, query) = searches(&acts);
        let mut found = answer(EUROS, &query).unwrap();
        for row in &mut found.rows {
            row[0].text.push_str(&"x".repeat(900));
        }
        desk.kokoro.found(ticket, Ok(Ok(found)))
    };
    // Approach the budget in two requests, then ask for two more pages at once.
    for skip in [0, 100, 200] {
        let pad = if skip == 200 { 3900 } else { 0 };
        assert!(desk.kokoro.piece(ticket, page(skip, pad)).is_empty());
        let acts = says(&mut desk, ticket, page(skip + 50, pad));
        let next = reply(&mut desk, acts);
        let acts = reply(&mut desk, next);
        let (next, sent) = asked(&mut desk, acts);
        ticket = next;
        if skip == 200 {
            let rows = sent.lines().filter(|line| line.starts_with("  ")).count();
            assert!((1..16).contains(&rows), "{rows}");
            assert_eq!(
                step(&desk).beside,
                format!("251 to {} of 5,000", 250 + rows)
            );
        }
    }
}

/// With the old description the same question would be refused each time.
#[test]
fn a_table_that_changed_is_looked_at_again() {
    let above = r#""where": [{"column": "Total", "test": "above", "value": "200"}]"#;
    let mut desk = shop();
    let (ticket, table) = looked(&mut desk);
    let acts = says(&mut desk, ticket, find(&table, above));
    let (ticket, _, query) = searches(&acts);
    assert!(matches!(&query.filters[0].value, Value::Amount(20_000, _)));
    // It counts whole dollars now.
    desk.set(1, Ok(orders((0, "USD"))));
    let read = desk.read.len();
    let acts = desk.kokoro.found(ticket, Ok(Err(Refused::Changed)));
    let [
        Act::Run {
            ticket,
            what: Wants::Inside(row),
        },
    ] = &acts[..]
    else {
        panic!("{acts:?}")
    };
    assert_eq!(row.window, 1);
    assert_eq!(step(&desk).state, StepState::Runs);
    let twice = desk.kokoro.found(*ticket, Ok(Err(Refused::Changed)));
    assert!(twice.is_empty());
    let (ticket, result) = asked(&mut desk, acts);
    assert_eq!(desk.read.len(), read + 1);
    assert!(result.contains("Make the same call once more."), "{result}");
    let changed = "Print Shop: the table changed during the search";
    assert_eq!(step(&desk).says, changed);
    assert_eq!(step(&desk).state, StepState::Refused(String::new()));
    let acts = says(&mut desk, ticket, find(&table, above));
    let (_, _, query) = searches(&acts);
    let filter = &query.filters[0];
    assert!(matches!(&filter.value, Value::Amount(200, worth) if worth.unit == "USD"));
    assert_eq!((filter.column, filter.test), (TOTAL, Test::Above));
}

/// The table can be gone then. So there is no such one any more, whatever the model still calls it.
#[test]
fn a_table_that_went_during_the_search_is_no_table() {
    let (mut desk, ticket, _) = begun(LARGEST);
    let (_, table) = looked(&mut shop());
    desk.set(1, Ok(Inside::orders(&[])));
    let acts = desk.kokoro.found(ticket, Ok(Err(Refused::Changed)));
    let (ticket, _) = asked(&mut desk, acts);
    let acts = says(&mut desk, ticket, find(&table, LARGEST));
    asked(&mut desk, acts);
    assert_eq!(step(&desk).says, "Looked for a table");
}

/// Then nobody knows what there is to search, and the model hears that and not "once more".
#[test]
fn a_table_that_changed_and_cannot_be_looked_at_is_told() {
    let (mut desk, ticket, _) = begun(LARGEST);
    desk.set(1, Err(ReadError::Gone));
    let acts = desk.kokoro.found(ticket, Ok(Err(Refused::Changed)));
    let (_, result) = asked(&mut desk, acts);
    assert!(result.contains("That window has been closed"), "{result}");
    assert_eq!(step(&desk).says, "Print Shop: the window is closed");
    // Away from the front it waits, as each look does.
    let (mut desk, ticket, _) = begun(LARGEST);
    let acts = desk.kokoro.found(ticket, Ok(Err(Refused::Changed)));
    let [Act::Run { ticket, .. }] = acts[..] else {
        panic!("{acts:?}")
    };
    desk.kokoro.behind();
    let acts = desk.kokoro.read(ticket, Err(ReadError::NotNow));
    assert!(acts.is_empty() && desk.kokoro.waits_for_front());
    let acts = desk.kokoro.front();
    let (_, result) = asked(&mut desk, acts);
    assert!(result.contains("Make the same call once more."));
}

/// Only what the label counted has a name, and only a table that was looked at can be searched.
#[test]
fn a_window_that_was_taken_out_is_not_searched() {
    // The model could still know it from somewhere.
    let (_, table) = looked(&mut shop());
    for has_tools in [true, false] {
        let mut desk = shop();
        if !has_tools {
            desk.models = Ok(listing(mac()));
        }
        desk.front();
        match has_tools {
            true => desk.whole(1, false),
            // The × of the window in front.
            false => desk.kokoro.remove(0),
        }
        desk.models = Ok(with_tools(vec![mac()]));
        desk.front();
        assert_eq!(desk.kokoro.labels(), ["4 windows ×"], "{has_tools}");
        let read = desk.read.len();
        let (ticket, list) = lists(&mut desk);
        assert!(!list.contains("Print Shop"));
        let acts = says(&mut desk, ticket, find(&table, LARGEST));
        let (_, result) = asked(&mut desk, acts);
        assert!(
            result.starts_with(&format!("Sumi: {table} is no ")),
            "{result}"
        );
        assert!(!desk.read[read..].contains(&1));
    }
    // With none left it hears why, as for a look.
    let mut desk = shop();
    desk.front();
    desk.kokoro.remove(0);
    let first = desk.ask_only("What is it?");
    let acts = says(&mut desk, first.ticket, find(&table, LARGEST));
    let (_, result) = asked(&mut desk, acts);
    let told = "Sumi: The user lets you see no window for this question.";
    assert_eq!(result, told);
    assert_eq!(step(&desk).says, "Did not search a table");
    // A window has a name, and is no table.
    let mut desk = shop();
    let (ticket, list) = knows(&mut desk);
    let window = name(&list, "Print Shop");
    let acts = says(&mut desk, ticket, find(&window, LARGEST));
    let (_, result) = asked(&mut desk, acts);
    assert!(result.contains("is no table"), "{result}");
    assert_eq!(step(&desk).says, "Looked for a table");
}

/// What the model knew of a table goes with the question.
#[test]
fn the_next_question_has_to_look_again() {
    let mut desk = shop();
    let (ticket, table) = looked(&mut desk);
    says(&mut desk, ticket, text("I see."));
    let (ticket, list) = lists(&mut desk);
    let acts = says(&mut desk, ticket, find(&table, LARGEST));
    let (ticket, result) = asked(&mut desk, acts);
    assert!(result.starts_with("Sumi: "), "{result}");
    let (ticket, table) = looks_at_shop(&mut desk, ticket, &list);
    let acts = says(&mut desk, ticket, find(&table, LARGEST));
    searches(&acts);
}

#[test]
fn a_search_waits_for_the_front() {
    let (mut desk, ticket, query) = begun(LARGEST);
    desk.kokoro.behind();
    let acts = desk.kokoro.found(ticket, Err(ReadError::NotNow));
    assert!(acts.is_empty() && desk.kokoro.waits_for_front());
    assert_eq!(step(&desk).beside, "Come back to the front to go on");
    // What comes twice does nothing.
    let twice = desk.kokoro.found(ticket, Ok(answer(EUROS, &query)));
    assert!(twice.is_empty());
    let acts = desk.kokoro.front();
    let (_, row, again) = searches(&acts);
    assert!(row.window == 1 && again == query);
    asked(&mut desk, acts);
    assert_eq!(step(&desk).beside, "3 of 5,000");
    // In front it is given up after three times, and after two if too much was read.
    for (why, times) in [(ReadError::NotNow, 3), (ReadError::Busy, 2)] {
        let (mut desk, mut ticket, _) = begun(LARGEST);
        for _ in 1..times {
            assert!(desk.kokoro.found(ticket, Err(why)).is_empty());
            let acts = desk.kokoro.front();
            (ticket, ..) = searches(&acts);
        }
        let acts = desk.kokoro.found(ticket, Err(why));
        asked(&mut desk, acts);
        assert!(matches!(step(&desk).state, StepState::Refused(_)));
    }
}

/// In its window, with the search under way.
fn rig_that_searches() -> Rig {
    let mut rig = Rig::new(shop());
    rig.opens();
    let mut job = rig.ask_only("What is the largest?");
    for (at, pieces) in scripted(LARGEST).into_iter().enumerate() {
        if at > 0 {
            while rig.look() {}
            job = rig.window.job().unwrap();
        }
        for piece in pieces {
            rig.hears(job.ticket(), piece);
        }
        rig.window.done(job.ticket());
    }
    rig
}

/// A second after the "no".
#[test]
fn a_busy_search_is_asked_again_by_itself() {
    let mut rig = rig_that_searches();
    rig.desk.set(1, Err(ReadError::Busy));
    assert!(rig.look() && !rig.look());
    rig.window.turn(rig.now);
    assert!(!rig.look());
    rig.desk.set(1, Ok(orders(EUROS)));
    rig.now += Duration::from_millis(1001);
    rig.window.turn(rig.now);
    assert!(rig.look() && !rig.look());
    assert!(rig.window.job().is_some());
    assert_eq!(rig.window.face().turns[0].steps[2].beside, "3 of 5,000");
}

#[test]
fn a_search_that_runs_is_shown_and_can_be_stopped() {
    let mut rig = rig_that_searches();
    let runs = "Print Shop: searching all orders by Total, largest first… 0 s";
    assert!(rig.sees(runs));
    rig.click(STOP);
    assert!(rig.sees("Print Shop: it was stopped") && !rig.asks());
    // What was found comes to nobody.
    assert!(rig.look() && !rig.asks());
    assert!(rig.window.job().is_none());
}

/// A search can take four seconds. The person does not wait for it.
#[test]
fn stop_ends_a_search_at_once() {
    let ends: [fn(&mut Kokoro); 2] = [Kokoro::stop, |kokoro| drop(kokoro.new_conversation())];
    for end in ends {
        for changed in [false, true] {
            let (mut desk, mut ticket, query) = begun(LARGEST);
            if changed {
                let acts = desk.kokoro.found(ticket, Ok(Err(Refused::Changed)));
                let [Act::Run { ticket: next, .. }] = acts[..] else {
                    panic!("{acts:?}")
                };
                ticket = next;
            }
            end(&mut desk.kokoro);
            assert!(!desk.kokoro.looks_up());
            if let Some(turn) = desk.kokoro.turns().last() {
                assert_eq!(turn.steps[2].says, "Print Shop: it was stopped");
                assert_eq!(turn.steps[2].state, StepState::Refused(String::new()));
                assert!(did(turn).unwrap().starts_with("2 steps"));
            }
            let late = desk.kokoro.found(ticket, Ok(answer(EUROS, &query)));
            assert!(late.is_empty() && is_read(&mut desk, ticket, 1).is_empty());
            // The next question is as any other.
            looked(&mut desk);
        }
    }
}

#[test]
fn debug_shows_no_search() {
    let west = r#""where": [{"column": "Customer", "test": "is", "value": "West Print"}]"#;
    let mut desk = shop();
    let (ticket, table) = looked(&mut desk);
    let acts = says(&mut desk, ticket, find(&table, west));
    assert_eq!(format!("{acts:?}"), "[Run]");
    let (ticket, _) = asked(&mut desk, acts);
    says(&mut desk, ticket, text(WRONG));
    assert!(worked_out(last(&desk)).is_some());
    let shown = format!("{:?} {:?}", desk.kokoro, last(&desk).steps);
    for secret in ["West", "rders", "ustomer", "257", "Print"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

/// The words are those of `sumi-ai`, and none of Kokoro's.
#[test]
fn the_text_for_the_model_is_that_of_the_framework() {
    let (mut desk, ticket, query) = begun(LARGEST);
    let found = answer(EUROS, &query).unwrap();
    let acts = desk.kokoro.found(ticket, Ok(Ok(found.clone())));
    let Act::Ask { conversation, .. } = until(&mut desk, acts, "Ask") else {
        unreachable!()
    };
    let Some(Entry::Result(_, went)) = conversation.entries().last() else {
        panic!("no result")
    };
    let code = went.split([' ', ':']).nth(2).unwrap();
    let code = Code::kept(code).unwrap();
    // The same table, with a name from other letters.
    let mut names = Names::begin(&["?"], &mut || *b"abc").unwrap();
    let mut tables = Tables::default();
    let inside = orders(EUROS).snapshot(&row(1, "Print Shop", "Orders"));
    let looked = sumi_ai::look("Print Shop", "Orders", 0, &inside, &mut names, &code);
    tables.seen(0, &inside);
    let Ok(Piece::Call(call)) = find(&name(&looked, "5,000 rows"), LARGEST) else {
        unreachable!()
    };
    let Ok(Request::Find(request)) = Request::read(crate::steps::tools(), &call) else {
        panic!("no search")
    };
    let mut kept = Kept::default();
    let Outcome::Good(its) = tables.found(&request, Ok(found), &names, &code, &mut kept) else {
        panic!("nothing found")
    };
    assert_eq!(its, went);
}
