//! A model with tools looks into windows: which ones it can, what goes of them, and what the person reads.

use std::time::Duration;

use sumi::lifecycle::Event;
use sumi_ai::{Call, Entry, NAME};

use super::tools::{NOTHING, desk, last, results, until, with_tools};
use super::window::Rig;
use super::*;
use crate::view::{BOXES, FIELD, LABELS, SHOW};
use crate::{Step, StepState, did};

const WINDOWS: &str = "windows";

pub(super) fn call(name: &str, window: &str) -> sumi_ai::Result<Piece> {
    let arguments = match window {
        "" => "{}".into(),
        window => format!("{{\"window\": \"{window}\"}}"),
    };
    Ok(Piece::Call(Call {
        number: 1,
        name: name.into(),
        arguments,
    }))
}

/// The model says this and is done. What Kokoro does next.
pub(super) fn says(desk: &mut Desk, ticket: Ticket, piece: sumi_ai::Result<Piece>) -> Vec<Act> {
    assert!(desk.kokoro.piece(ticket, piece).is_empty());
    desk.kokoro.piece(ticket, END)
}

/// The next request, and the text of its last result.
pub(super) fn asked(desk: &mut Desk, acts: Vec<Act>) -> (Ticket, String) {
    match until(desk, acts, "Ask") {
        Act::Ask {
            ticket,
            conversation,
            ..
        } => {
            let last = conversation.entries().last().map(|entry| match entry {
                Entry::Result(_, text) => text.to_owned(),
                _ => String::new(),
            });
            (ticket, last.unwrap())
        }
        _ => unreachable!(),
    }
}

/// The name in the first line with this word.
pub(super) fn name(result: &str, word: &str) -> String {
    let line = result.lines().find(|line| line.contains(word)).unwrap();
    let name = line.split(' ').find(|word| word.starts_with('@'));
    name.unwrap().trim_end_matches([':', '.']).to_owned()
}

/// The person asks, and the model has the list of the windows.
pub(super) fn knows(desk: &mut Desk) -> (Ticket, String) {
    desk.front();
    lists(desk)
}

pub(super) fn lists(desk: &mut Desk) -> (Ticket, String) {
    let first = desk.ask_only("What is in it?");
    let acts = says(desk, first.ticket, call(WINDOWS, ""));
    asked(desk, acts)
}

/// Then it looks into the window with this word. The desktop has not answered yet.
fn looks(desk: &mut Desk, word: &str) -> Ticket {
    let (ticket, list) = knows(desk);
    let acts = says(desk, ticket, call("look", &name(&list, word)));
    let [Act::Run { ticket, what }] = &acts[..] else {
        panic!("{acts:?}")
    };
    assert!(matches!(what, Wants::Inside(_)));
    *ticket
}

/// The desktop answers with what is there.
pub(super) fn is_read(desk: &mut Desk, ticket: Ticket, window: u64) -> Vec<Act> {
    let row = desk.rows().iter().find(|row| row.window == window).cloned();
    desk.answer(Act::Run {
        ticket,
        what: Wants::Inside(row.unwrap()),
    })
}

pub(super) fn step(desk: &Desk) -> &Step {
    last(desk).steps.last().unwrap()
}

fn goes(desk: &Desk) -> Vec<(u64, bool)> {
    let others = desk.kokoro.others().into_iter();
    others
        .map(|its| (its.window, its.goes == Goes::Whole))
        .collect()
}

#[test]
fn the_label_counts_the_windows() {
    let mut desk = desk();
    desk.front();
    assert_eq!(desk.kokoro.labels(), ["5 windows ×"]);
    assert_eq!(goes(&desk), [1, 2, 3, 4, 5].map(|window| (window, true)));
    assert_eq!(desk.kokoro.others()[0].name, "Print Shop – Orders");
    let acts = desk.acts.len();
    // Also the one in front, and a terminal.
    for (window, label) in [(1, "4 windows ×"), (3, "3 windows ×"), (4, "2 windows ×")] {
        desk.whole(window, false);
        assert_eq!(desk.kokoro.labels(), [label]);
    }
    let names = "Edit – notes.txt\nEdit – a secret plan";
    assert_eq!(desk.kokoro.nameable(), Some(names));
    desk.whole(5, false);
    assert_eq!(desk.kokoro.labels(), ["1 window ×"]);
    desk.whole(3, true);
    assert_eq!(desk.kokoro.labels(), ["2 windows ×"]);
    // × takes out all, and then a box brings back only its own.
    desk.kokoro.remove(0);
    assert!(desk.kokoro.labels().is_empty());
    assert!(goes(&desk).iter().all(|(_, goes)| !goes));
    desk.whole(3, true);
    assert_eq!(desk.kokoro.labels(), ["1 window ×"]);
    assert_eq!(desk.kokoro.nameable(), Some("Suzuri – ~"));
    // It stays so, and no window was read for it.
    desk.front();
    assert_eq!(desk.kokoro.labels(), ["1 window ×"]);
    assert_eq!(desk.acts.len(), acts + 2);
    assert!(desk.read.is_empty());
}

/// What the person took out does not come back with a model that gets windows with the question.
#[test]
fn a_window_that_is_out_stays_out_for_another_model() {
    let mut desk = desk();
    desk.front();
    desk.whole(1, false);
    desk.whole(2, false);
    desk.models = Ok(listing(mac()));
    desk.front();
    assert_eq!(desk.kokoro.labels(), ["3 window names ×"]);
    // And a window that was only looked at does not go in full there.
    desk.models = Ok(with_tools(vec![mac()]));
    desk.front();
    desk.whole(2, true);
    desk.models = Ok(listing(mac()));
    desk.front();
    assert_eq!(desk.kokoro.labels(), ["4 window names ×"]);
    assert!(desk.read.is_empty());
}

/// The desk with each kind of model, by turns.
pub(super) fn answers_with(desk: &mut Desk, tools: bool) {
    desk.models = Ok(match tools {
        true => with_tools(vec![mac()]),
        false => listing(mac()),
    });
}

/// The × of `5 windows` is for each of them, also the one in front, and for any model.
#[test]
fn all_windows_taken_out_stay_out_for_another_model() {
    let mut desk = desk();
    desk.front();
    desk.kokoro.remove(0);
    assert!(desk.kokoro.labels().is_empty());
    // Also one that opens after that.
    desk.rows().push(row(6, "Edit", "a new one"));
    for tools in [false, true, false] {
        answers_with(&mut desk, tools);
        desk.front();
        assert!(desk.kokoro.labels().is_empty(), "{tools}");
        assert!(
            desk.kokoro
                .others()
                .iter()
                .all(|its| its.goes == Goes::Nothing)
        );
    }
    desk.ask("What is in it?");
    if desk.asked() == 0 {
        desk.ask("What is in it?");
    }
    assert_eq!(desk.asked(), 1);
    let asked = desk.fake.asked();
    let mut said = asked[0].entries().skip(1);
    assert!(said.all(|entry| match entry {
        Entry::Said(_, text) => !text.contains("Orders") && !text.contains("a new one"),
        _ => false,
    }));
    assert!(desk.read.is_empty());

    // With another window in front the choice is made anew, as ever.
    desk.rows().swap(0, 1);
    desk.front();
    assert_eq!(desk.kokoro.labels().len(), 2);
    assert_eq!(desk.read, [2]);
}

/// The model changes while the person asks: after the ×, and before Enter or before the answer is over.
#[test]
fn all_windows_stay_out_when_the_model_changes_later() {
    let mut desk = desk();
    desk.front();
    desk.kokoro.remove(0);
    answers_with(&mut desk, false);
    desk.ask("What is in it?");
    desk.front();
    assert!(desk.kokoro.labels().is_empty() && desk.read.is_empty());

    let mut desk = super::tools::desk();
    desk.front();
    let first = desk.ask_only("Hello?");
    desk.kokoro.remove(0);
    answers_with(&mut desk, false);
    says(&mut desk, first.ticket, text("Hello."));
    desk.front();
    assert!(desk.kokoro.labels().is_empty() && desk.read.is_empty());
}

/// The other way: the × of the names is for all windows but the one in front, and those that were added.
#[test]
fn names_taken_out_stay_out_for_a_model_with_tools() {
    let mut desk = desk();
    answers_with(&mut desk, false);
    desk.front();
    desk.whole(3, true);
    desk.kokoro.remove(2);
    assert_eq!(desk.kokoro.labels().len(), 2);
    desk.rows().push(row(6, "Edit", "a new one"));
    answers_with(&mut desk, true);
    desk.front();
    assert_eq!(desk.kokoro.labels(), ["2 windows ×"]);
    let names = "Print Shop – Orders\nSuzuri – ~";
    assert_eq!(desk.kokoro.nameable(), Some(names));
    let (_, list) = lists(&mut desk);
    assert!(list.contains("2 windows") && !list.contains("notes.txt"));
    assert!(!list.contains("a new one"));
}

/// Only that one, also for the other model, where it does not go in full.
#[test]
fn one_window_comes_back_alone() {
    let mut desk = desk();
    desk.front();
    desk.kokoro.remove(0);
    desk.whole(3, true);
    desk.rows().push(row(6, "Edit", "a new one"));
    for (tools, label) in [(true, "1 window ×"), (false, "1 window name ×")] {
        answers_with(&mut desk, tools);
        desk.front();
        assert_eq!(desk.kokoro.labels(), [label]);
    }
    assert!(desk.read.is_empty());
    // The × there takes the last one out, and the one in front does not come back by it.
    desk.kokoro.remove(0);
    desk.front();
    assert!(desk.kokoro.labels().is_empty() && desk.read.is_empty());

    // The one in front comes back in full, and the × of the names leaves it.
    let mut desk = super::tools::desk();
    desk.front();
    desk.kokoro.remove(0);
    desk.whole(1, true);
    desk.whole(3, true);
    answers_with(&mut desk, false);
    desk.front();
    assert_eq!(desk.kokoro.labels().len(), 2);
    desk.kokoro.remove(1);
    desk.front();
    let label = "Print Shop – Orders, 2 selected ×";
    assert_eq!(desk.kokoro.labels(), [label]);
    answers_with(&mut desk, true);
    desk.front();
    assert_eq!(desk.kokoro.nameable(), Some("Print Shop – Orders"));

    // Taken out once more, it is out again.
    desk.whole(1, false);
    for tools in [true, false] {
        answers_with(&mut desk, tools);
        desk.front();
        assert!(desk.kokoro.labels().is_empty(), "{tools}");
    }
    // And one that was added in full goes with all others.
    desk.whole(3, true);
    answers_with(&mut desk, true);
    desk.front();
    assert_eq!(desk.kokoro.nameable(), Some("Suzuri – ~"));
    desk.kokoro.remove(0);
    let read = desk.read.len();
    answers_with(&mut desk, false);
    desk.front();
    assert!(desk.kokoro.labels().is_empty() && desk.read.len() == read);
    // Not with another one that is put back either.
    answers_with(&mut desk, true);
    desk.front();
    desk.whole(2, true);
    answers_with(&mut desk, false);
    desk.front();
    assert_eq!(desk.kokoro.labels(), ["1 window name ×"]);
    assert_eq!(desk.read.len(), read);

    // Put back with the model without tools, it is there for the other one too.
    let mut desk = super::tools::desk();
    desk.front();
    desk.kokoro.remove(0);
    answers_with(&mut desk, false);
    desk.front();
    desk.whole(1, true);
    assert_eq!(desk.kokoro.labels(), [label]);
    answers_with(&mut desk, true);
    desk.front();
    assert_eq!(desk.kokoro.nameable(), Some("Print Shop – Orders"));
}

/// A minimised window can come back, and no other one was in front since.
#[test]
fn a_window_that_comes_back_to_the_front_stays_out() {
    let mut desk = desk();
    desk.rows().truncate(1);
    desk.front();
    desk.kokoro.remove(0);
    answers_with(&mut desk, false);
    for minimized in [true, false] {
        desk.rows()[0].minimized = minimized;
        desk.front();
        assert!(desk.kokoro.labels().is_empty(), "{minimized}");
    }
    assert!(desk.read.is_empty());
}

/// A minimised window has no label of its own. It is one of the names, and goes with them.
#[test]
fn the_x_of_the_names_takes_a_minimised_window_too() {
    for others in [0, 2] {
        let mut desk = Desk::new();
        desk.rows().truncate(1 + others);
        desk.rows()
            .iter_mut()
            .skip(1)
            .for_each(|row| row.here = false);
        desk.front();
        desk.rows()[0].minimized = true;
        desk.front();
        let label = ["1 window name ×", "", "3 window names ×"][others];
        assert_eq!(desk.kokoro.labels(), [label]);
        desk.kokoro.remove(0);
        assert!(desk.kokoro.labels().is_empty());
        // It does not come back with its place in front.
        desk.rows()[0].minimized = false;
        desk.front();
        assert!(desk.kokoro.labels().is_empty());
        desk = desk.answers(vec![text("Hello."), END]);
        desk.ask("Hello?");
        assert!(!desk.last().iter().any(|(_, text)| text.contains("Orders")));
    }
}

/// The × came while Kokoro looked, and the look has found another window in front already.
#[test]
fn the_x_is_also_for_a_look_under_way() {
    let mut desk = desk();
    desk.front();
    desk.rows().swap(0, 1);
    let acts = desk.kokoro.front();
    let mut rest = Vec::new();
    for act in acts {
        match act {
            Act::ListWindows(_) => rest.extend(desk.answer(act)),
            other => rest.push(other),
        }
    }
    desk.kokoro.remove(0);
    answers_with(&mut desk, false);
    desk.run(rest);
    assert!(
        desk.kokoro.labels().is_empty(),
        "{:?}",
        desk.kokoro.labels()
    );
    assert!(desk.read.is_empty());
}

/// Enter was for what stood there then.
#[test]
fn a_box_after_enter_calls_the_question_off() {
    for (window, yes) in [(2, false), (3, true)] {
        let mut desk = desk();
        desk.front();
        desk.whole(3, false);
        desk.kokoro.typed("What is in it?");
        let acts = desk.kokoro.enter();
        assert!(desk.kokoro.whole(window, yes).is_empty());
        desk.run(acts);
        assert_eq!(desk.asked(), 0);
        assert!(desk.kokoro.notice().contains("Press Enter again"));
    }
}

#[test]
fn a_window_without_its_box_cannot_be_looked_at() {
    let mut desk = desk();
    desk.front();
    desk.whole(1, false);
    desk.whole(5, false);
    let (ticket, list) = lists(&mut desk);
    assert!(list.contains("3 windows") && !list.contains("Orders") && !list.contains("plan"));
    // The one in front is not even read to say what is selected.
    assert!(desk.read.is_empty());
    // It has no name, whatever the model invents.
    let known = name(&list, "notes.txt");
    let other = format!("{}9", known.trim_end_matches(char::is_numeric));
    let mut ticket = ticket;
    for invented in [&*other, "@abc1"] {
        let acts = says(&mut desk, ticket, call("look", invented));
        let (next, result) = asked(&mut desk, acts);
        ticket = next;
        let told = format!("Sumi: \"{invented}\" is no name that was given. Call windows first.");
        assert_eq!(result, told);
        assert!(desk.read.is_empty());
        assert_eq!(step(&desk).says, "Looked for a window");
        let why = StepState::Refused("There is no such window here.".into());
        assert_eq!(step(&desk).state, why);
    }
}

#[test]
fn a_table_is_no_window() {
    let mut desk = desk();
    let ticket = looks(&mut desk, "Orders");
    let acts = is_read(&mut desk, ticket, 1);
    let (ticket, result) = asked(&mut desk, acts);
    let table = name(&result, "table @");
    let acts = says(&mut desk, ticket, call("look", &table));
    let (_, result) = asked(&mut desk, acts);
    assert_eq!(result, format!("Sumi: {table} is a table, not a window."));
    assert!(matches!(step(&desk).state, StepState::Refused(_)));
}

#[test]
fn with_no_window_left_a_look_is_refused_too() {
    let mut desk = desk().answers(vec![call("look", "@abc1"), END]);
    let mut desk = {
        desk.front();
        desk.kokoro.remove(0);
        desk.answers(vec![text("I see none."), END])
    };
    desk.ask("What is in it?");
    let told = "Sumi: The user lets you see no window for this question.";
    assert_eq!(results(&desk), [told]);
    assert!(desk.read.is_empty());
    assert_eq!(did(last(&desk)).unwrap(), NOTHING);
}

#[test]
fn a_look_shows_the_very_text_that_went() {
    let mut desk = desk();
    let ticket = looks(&mut desk, "Orders");
    assert_eq!(desk.kokoro.doing(), Doing::LookingUp);
    assert_eq!(step(&desk).says, "Print Shop: looking in “Orders”");
    assert_eq!(step(&desk).state, StepState::Runs);
    let acts = is_read(&mut desk, ticket, 1);
    let (ticket, result) = asked(&mut desk, acts);
    assert_eq!(step(&desk).says, "Print Shop: looked in “Orders”");
    assert_eq!(
        (&*step(&desk).beside, &step(&desk).state),
        ("", &StepState::Done)
    );
    let begin = "From outside K7QD:\nwindow \"Orders\" of app \"Print Shop\"\nselected: 2 rows";
    assert!(result.starts_with(begin), "{result}");
    assert!(result.contains("40 rows") && result.contains("\"10:00\""));
    assert_eq!(result.replace("K7QD", "CODE"), &*step(&desk).went);
    says(&mut desk, ticket, text("Two orders."));
    assert_eq!(desk.kokoro.answer(), "Two orders.");
    let line = did(last(&desk)).unwrap();
    assert_eq!(line, "2 steps: Print Shop. Nothing was changed.");
}

/// What the model hears of a window that could not be read.
fn told(error: ReadError) -> String {
    match sumi_ai::why(error) {
        sumi_ai::Outcome::Good(text) | sumi_ai::Outcome::Silent(text) => text,
        other => panic!("{other:?}"),
    }
}

/// "These" are the selected ones, so the model hears at once that there are none.
#[test]
fn these_files_with_nothing_selected() {
    let mut desk = desk();
    desk.rows().swap(0, 3);
    desk.set(4, Ok(Inside::new()));
    let (ticket, list) = knows(&mut desk);
    let line = "\"Letters\" of \"Files\", in front, nothing selected\n";
    assert!(list.contains(line), "{list}");
    assert_eq!(list.matches("selected").count(), 1);
    assert_eq!(desk.read, [4]);
    // Nothing that is in it went.
    says(&mut desk, ticket, text("Nothing is selected."));
    assert_eq!(did(last(&desk)).unwrap(), "1 step. Nothing was changed.");

    let mut desk = super::tools::desk();
    let (ticket, list) = knows(&mut desk);
    let line = "\"Orders\" of \"Print Shop\", in front, 2 selected: \"1042\", \"1043\"\n";
    assert!(list.contains(line), "{list}");
    says(&mut desk, ticket, text("Two orders."));
    let line = "1 step: Print Shop. Nothing was changed.";
    assert_eq!(did(last(&desk)).unwrap(), line);
}

/// The list goes all the same if the one in front does not say what is selected.
#[test]
fn the_list_does_not_need_the_window_in_front() {
    for why in [
        ReadError::NoAnswer,
        ReadError::NotDescribed,
        ReadError::Bad,
        ReadError::Denied,
    ] {
        let mut desk = desk();
        desk.set(1, Err(why));
        let (_, list) = knows(&mut desk);
        assert!(list.contains("\"Orders\" of \"Print Shop\", in front\n"));
        assert!(list.contains("5 windows"));
        assert_eq!(step(&desk).state, StepState::Done);
        assert_eq!(desk.read, [1]);
    }
    // One that has closed since is in no list.
    let mut desk = desk();
    desk.set(1, Err(ReadError::Gone));
    let (_, list) = knows(&mut desk);
    assert!(list.contains("4 windows") && !list.contains("Orders"));
    assert_eq!(step(&desk).beside, "4 names");
    // One that tells nothing is not asked, and a minimised one is not in front.
    let mut desk = super::tools::desk();
    desk.rows()[0].minimized = true;
    desk.rows()[1].describes = false;
    let (ticket, list) = knows(&mut desk);
    assert!(list.contains("\"notes.txt\" of \"Edit\", in front\n"));
    assert!(desk.read.is_empty());
    // Not for a look either.
    let its = name(&list, "notes.txt");
    let acts = says(&mut desk, ticket, call("look", &its));
    assert!(matches!(acts[..], [Act::Ask { .. }]), "{acts:?}");
    assert_eq!(
        step(&desk).says,
        "Edit: it does not say what is in its window"
    );
}

#[test]
fn a_covered_window_is_looked_at() {
    let mut desk = desk();
    let ticket = looks(&mut desk, "secret plan");
    let acts = is_read(&mut desk, ticket, 5);
    let (ticket, result) = asked(&mut desk, acts);
    assert!(result.contains("window \"a secret plan\" of app \"Edit\""));
    assert!(result.contains("\"inside\""), "{result}");
    assert_eq!(desk.read, [1, 5]);
    says(&mut desk, ticket, text("It says inside."));
    let line = "2 steps: Print Shop, Edit. Nothing was changed.";
    assert_eq!(did(last(&desk)).unwrap(), line);
}

/// `SAW` in `xtask/src/sdk/shop/kokoro.rs`: after a question that is over, about a terminal behind another
/// window. The list does not have its folder yet.
#[test]
fn a_terminal_tells_its_folder() {
    let mut desk = desk();
    let folder = Thing {
        kind: "folder".into(),
        name: "/sys".into(),
        ..Thing::default()
    };
    let mut terminal = Inside::new();
    terminal.open = Some(folder);
    desk.set(3, Ok(terminal));
    let (ticket, _) = knows(&mut desk);
    says(&mut desk, ticket, text("Five."));
    let (ticket, list) = lists(&mut desk);
    assert!(!list.contains("open: "));
    let name = name(&list, "Suzuri");
    let acts = says(&mut desk, ticket, call("look", &name));
    let (ticket, result) = asked(&mut desk, acts);
    assert!(result.contains("\nopen: \"folder\" \"/sys\"\n"), "{result}");
    says(&mut desk, ticket, text("It is there."));
    let line = did(last(&desk)).unwrap();
    assert!(line.starts_with("2 steps: ") && line.ends_with("Suzuri. Nothing was changed."));
}

/// The desktop reads 48 in ten seconds. One more try, a second later, and then the model hears of it.
#[test]
fn forty_nine_looks_wait() {
    let mut desk = desk();
    let ticket = looks(&mut desk, "notes.txt");
    let busy = |desk: &mut Desk, ticket| desk.kokoro.read(ticket, Err(ReadError::Busy));
    assert!(busy(&mut desk, ticket).is_empty());
    assert!(desk.kokoro.waits_in_front());
    let acts = desk.kokoro.front();
    let [
        Act::Run {
            ticket,
            what: Wants::Inside(row),
        },
    ] = &acts[..]
    else {
        panic!("{acts:?}")
    };
    assert_eq!(row.window, 2);
    let acts = busy(&mut desk, *ticket);
    let (ticket, result) = asked(&mut desk, acts);
    assert_eq!(result, told(ReadError::Busy));
    assert_eq!(step(&desk).says, "Edit: too much was being read just then");
    // It may try once more, and has another second.
    let name = name(&results_so_far(&desk), "notes.txt");
    let acts = says(&mut desk, ticket, call("look", &name));
    let [Act::Run { ticket, .. }] = acts[..] else {
        panic!("{acts:?}")
    };
    assert!(busy(&mut desk, ticket).is_empty());
    let acts = desk.kokoro.front();
    let (_, result) = asked(&mut desk, acts);
    assert!(result.contains("\"a line\""), "{result}");

    // The list has the same.
    let mut desk = super::tools::desk();
    desk.front();
    let first = desk.ask_only("What is in it?");
    let acts = says(&mut desk, first.ticket, call(WINDOWS, ""));
    let [Act::Run { ticket, .. }] = acts[..] else {
        panic!("{acts:?}")
    };
    assert!(desk.kokoro.windows(ticket, Err(ReadError::Busy)).is_empty());
    // And the window in front after it.
    let acts = desk.kokoro.front();
    let [Act::Run { ticket, .. }] = acts[..] else {
        panic!("{acts:?}")
    };
    let rows = Ok(desk.rows().clone());
    let acts = desk.kokoro.windows(ticket, rows);
    let [Act::Run { ticket, .. }] = acts[..] else {
        panic!("{acts:?}")
    };
    assert!(busy(&mut desk, ticket).is_empty() && desk.kokoro.waits_in_front());
    let acts = desk.kokoro.front();
    let (_, list) = asked(&mut desk, acts);
    assert!(list.contains("5 windows") && list.contains("2 selected"));
}

/// What went to the model in the steps before.
fn results_so_far(desk: &Desk) -> String {
    let went = last(desk).steps.iter().map(|step| &*step.went);
    went.collect::<Vec<_>>().join("\n")
}

/// A second after the first try the window asks again by itself.
#[test]
fn a_busy_desktop_is_asked_again_by_itself() {
    let mut rig = Rig::new(desk());
    rig.opens();
    let first = rig.ask_only("What is in it?");
    rig.hears(first.ticket(), call(WINDOWS, ""));
    rig.hears(first.ticket(), END);
    rig.window.done(first.ticket());
    // The list, and then the window in front.
    assert!(rig.look());
    rig.desk.set(1, Err(ReadError::Busy));
    assert!(rig.look() && !rig.look());
    rig.desk.set(1, Ok(Inside::orders(&[1042])));
    rig.window.turn(rig.now);
    assert!(!rig.look());
    rig.now += Duration::from_millis(1001);
    rig.window.turn(rig.now);
    assert!(rig.look() && !rig.look());
    assert!(rig.window.job().is_some());
}

/// The second counts from the "no", and not from the beginning of the step.
#[test]
fn a_slow_step_waits_a_whole_second_too() {
    let mut rig = Rig::new(desk());
    rig.opens();
    let first = rig.ask_only("What is in it?");
    rig.hears(first.ticket(), call(WINDOWS, ""));
    rig.hears(first.ticket(), END);
    rig.window.done(first.ticket());
    rig.window.turn(rig.now);
    // The list is slow.
    rig.now += Duration::from_millis(1200);
    rig.window.turn(rig.now);
    assert!(rig.look());
    rig.desk.set(1, Err(ReadError::Busy));
    assert!(rig.look());
    rig.desk.set(1, Ok(Inside::orders(&[1042])));
    let left = rig.window.turn(rig.now).unwrap();
    assert!(!rig.look() && left <= Duration::from_secs(1));
    rig.now += Duration::from_millis(900);
    let left = rig.window.turn(rig.now).unwrap();
    assert!(!rig.look() && left <= Duration::from_millis(100));
    rig.now += Duration::from_millis(100);
    rig.window.turn(rig.now);
    assert!(rig.look() && !rig.look());
    let job = rig.window.job().unwrap();
    rig.window.done(job.ticket());
    assert!(
        rig.window.face().turns[0].steps[0]
            .went
            .contains("1 selected")
    );
}

/// After each "no", also after one from before the person went away.
#[test]
fn every_no_has_its_own_second() {
    for leaves in [false, true] {
        let mut rig = Rig::new(desk());
        rig.opens();
        let first = rig.ask_only("What is in it?");
        rig.hears(first.ticket(), call(WINDOWS, ""));
        rig.hears(first.ticket(), END);
        rig.window.done(first.ticket());
        assert!(rig.look());
        rig.desk.set(1, Err(ReadError::NotNow));
        assert!(rig.look());
        rig.window.turn(rig.now);
        if leaves {
            rig.window.event(&Event::DidResignActive);
            rig.window.turn(rig.now);
        }
        rig.now += Duration::from_secs(1);
        match leaves {
            true => rig.window.event(&Event::DidBecomeActive),
            false => drop(rig.window.turn(rig.now)),
        }
        // The second "no", and nothing at once after it.
        assert!(rig.look());
        rig.window.turn(rig.now);
        assert!(!rig.look(), "{leaves}");
        rig.now += Duration::from_secs(1);
        rig.window.turn(rig.now);
        assert!(rig.look(), "{leaves}");
    }
}

/// Each says it in its own words, and none of it is the model's mistake.
#[test]
fn a_window_that_cannot_be_read_is_told_to_both() {
    let may_not = format!("{NAME} may not see windows");
    for (why, person, model) in [
        (
            ReadError::Gone,
            "the window is closed",
            "That window has been closed",
        ),
        (
            ReadError::NotDescribed,
            "it does not say what is in its window",
            "This app does not tell",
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
        (ReadError::Denied, &*may_not, "Windows may not be read."),
    ] {
        let mut desk = desk();
        let mut ticket = looks(&mut desk, "notes.txt");
        // Three wrong answers in a row would end it.
        for _ in 0..4 {
            let acts = desk.kokoro.read(ticket, Err(why));
            let (next, result) = asked(&mut desk, acts);
            assert!(result.starts_with(&format!("Sumi: {model}")), "{result}");
            assert_eq!(step(&desk).says, format!("Edit: {person}"));
            assert_eq!(step(&desk).state, StepState::Refused(String::new()));
            let name = name(&results_so_far(&desk), "notes.txt");
            let acts = says(&mut desk, next, call("look", &name));
            let [Act::Run { ticket: next, .. }] = acts[..] else {
                // The same call would give the same.
                break;
            };
            ticket = next;
        }
        assert_ne!(desk.kokoro.doing(), Doing::Nothing);
    }
    // Our own check of what came, as before.
    let mut desk = desk();
    let ticket = looks(&mut desk, "notes.txt");
    let mut odd = Inside::new().snapshot(&row(2, "Edit", "notes.txt"));
    odd.nodes[1].parent = Some(99);
    let acts = desk.kokoro.read(ticket, Ok(odd));
    let (_, result) = asked(&mut desk, acts);
    assert!(result.contains("makes no sense"), "{result}");
}

/// A window can have no title, and an app no name.
#[test]
fn a_look_without_a_name_still_reads_well() {
    for (app, title, says) in [
        ("Edit", "", "Edit: looked in its window"),
        ("", "notes", "Looked in “notes”"),
        ("", " ", "Looked in a window without a name"),
        ("A\u{202e}b", "c\nd", "A\u{fffd}b: looked in “c\u{fffd}d”"),
    ] {
        let mut desk = desk();
        desk.rows().truncate(1);
        desk.rows()[0] = row(2, app, title);
        let ticket = looks(&mut desk, " of ");
        let acts = is_read(&mut desk, ticket, 2);
        asked(&mut desk, acts);
        assert_eq!(step(&desk).says, says);
    }
}

#[test]
fn a_look_into_a_window_waits_for_the_front() {
    let mut desk = desk();
    let ticket = looks(&mut desk, "notes.txt");
    desk.kokoro.behind();
    let acts = desk.kokoro.read(ticket, Err(ReadError::NotNow));
    assert!(acts.is_empty() && desk.kokoro.waits_for_front());
    assert_eq!(step(&desk).beside, "Come back to the front to go on");
    // It goes on with the same window, and the list is not read again.
    let acts = desk.kokoro.front();
    assert_eq!(acts.len(), 1);
    let (_, result) = asked(&mut desk, acts);
    assert!(result.contains("\"a line\""));
    assert_eq!(desk.read, [1, 2]);
    // The same between the list and the window in front.
    let mut desk = super::tools::desk();
    desk.front();
    let first = desk.ask_only("What is in it?");
    let acts = says(&mut desk, first.ticket, call(WINDOWS, ""));
    let acts = acts.into_iter().flat_map(|act| desk.answer(act));
    let acts: Vec<_> = acts.collect();
    let [
        Act::Run {
            ticket,
            what: Wants::Inside(_),
        },
    ] = acts[..]
    else {
        panic!("{acts:?}")
    };
    desk.kokoro.behind();
    let acts = desk.kokoro.read(ticket, Err(ReadError::NotNow));
    assert!(acts.is_empty() && desk.kokoro.waits_for_front());
    let acts = desk.kokoro.front();
    let (_, list) = asked(&mut desk, acts);
    assert!(list.contains("2 selected"));
    // One that cannot be seen at all is given up.
    let ticket = looks(&mut super::tools::desk(), "notes.txt");
    let mut desk = super::tools::desk();
    let mut at = looks(&mut desk, "notes.txt");
    assert_eq!(at, ticket);
    for _ in 0..2 {
        assert!(desk.kokoro.read(at, Err(ReadError::NotNow)).is_empty());
        let acts = desk.kokoro.front();
        let [Act::Run { ticket, .. }] = acts[..] else {
            panic!("{acts:?}")
        };
        at = ticket;
    }
    let acts = desk.kokoro.read(at, Err(ReadError::NotNow));
    let (_, result) = asked(&mut desk, acts);
    assert_eq!(result, told(ReadError::NotNow));
    assert_eq!(step(&desk).says, "Edit: the window cannot be seen now");
}

/// Whatever comes after that does nothing, and no answer fits another act.
#[test]
fn stop_ends_a_look_into_a_window() {
    let mut desk = desk();
    let ticket = looks(&mut desk, "notes.txt");
    assert!(desk.kokoro.windows(ticket, desk.rows.clone()).is_empty());
    assert_eq!(step(&desk).state, StepState::Runs);
    desk.kokoro.stop();
    assert_eq!(step(&desk).says, "Edit: it was stopped");
    assert_eq!(step(&desk).state, StepState::Refused(String::new()));
    assert!(is_read(&mut desk, ticket, 2).is_empty());
    assert_eq!(desk.kokoro.doing(), Doing::Nothing);
    // Only the list went.
    let line = "1 step: Print Shop. Nothing was changed.";
    assert_eq!(did(last(&desk)).unwrap(), line);
    let mut desk = super::tools::desk();
    let ticket = looks(&mut desk, "notes.txt");
    desk.kokoro.new_conversation();
    assert!(is_read(&mut desk, ticket, 2).is_empty());
    assert!(desk.kokoro.turns().is_empty());
}

/// The boxes are for the next question. What the person took out meanwhile is still in this one.
#[test]
fn a_box_during_the_answer_is_for_the_next_question() {
    let mut desk = desk();
    let (ticket, list) = knows(&mut desk);
    desk.whole(2, false);
    assert_eq!(desk.kokoro.labels(), ["4 windows ×"]);
    let acts = says(&mut desk, ticket, call("look", &name(&list, "notes.txt")));
    let (ticket, _) = asked(&mut desk, acts);
    says(&mut desk, ticket, text("A line."));
    let (_, list) = lists(&mut desk);
    assert!(!list.contains("notes.txt"));
}

#[test]
fn debug_shows_no_window() {
    let mut desk = desk();
    let (ticket, list) = knows(&mut desk);
    let acts = says(&mut desk, ticket, call("look", &name(&list, "Orders")));
    assert_eq!(format!("{acts:?}"), "[Run]");
}

/// A press on the label lists the windows, each with its box.
#[test]
fn the_boxes_are_behind_the_label() {
    let mut rig = Rig::new(desk());
    rig.opens();
    rig.resize(640, 1600);
    assert!(rig.sees("5 windows ×"));
    rig.click(SHOW);
    assert!(rig.sees("The model can look into these windows:"));
    assert!(rig.sees("Edit – a secret plan"));
    assert_eq!((1..6).filter(|its| rig.there(BOXES + its)).count(), 5);
    rig.click(BOXES + 5);
    rig.run();
    assert!(rig.sees("4 windows ×"));
    assert!(!rig.window.face().going.text.contains("secret"));
    rig.click(BOXES + 5);
    rig.run();
    assert!(rig.sees("5 windows ×"));
    // The other way out is for all.
    rig.click(LABELS);
    rig.run();
    assert!(!rig.there(LABELS) && rig.there(BOXES + 5));
    rig.click(BOXES + 3);
    rig.run();
    assert!(rig.sees("1 window ×"));

    // While an answer runs it is too late for this question.
    let next = "For your next question the model can look into these windows:";
    assert!(!rig.sees(next));
    rig.click(FIELD);
    let job = rig.ask_only("Hello?");
    assert!(rig.sees(next));
    rig.hears(job.ticket(), text("Hello."));
    rig.hears(job.ticket(), END);
    rig.window.done(job.ticket());
    assert!(!rig.sees(next));

    // In the panel the words of the label open the list, and its × takes all out.
    let mut rig = Rig::panel(desk(), 1280);
    rig.moves(kami::At::Runner(65));
    rig.opens();
    rig.click(LABELS);
    rig.follows();
    rig.run();
    assert!(rig.sees("The model can look into these windows:"));
    assert!((1..6).all(|its| rig.there(BOXES + its)));
    rig.click(BOXES + 2);
    rig.run();
    assert!(rig.window.shown().contains("4 windows ×"));
    rig.click_cross(LABELS);
    rig.run();
    assert!(!rig.there(LABELS));
}

/// In a window and in the panel alike, with one row for each step and its reason in it.
#[test]
fn a_refused_look_is_one_line() {
    let mut rig = Rig::new(desk());
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    let mut desk = desk();
    let ticket = looks(&mut desk, "notes.txt");
    let acts = desk.kokoro.read(ticket, Err(ReadError::Gone));
    asked(&mut desk, acts);
    let said = crate::window::Said {
        question: Default::default(),
        answer: Default::default(),
        goes: true,
        steps: vec![step(&desk).clone()],
        did: None,
        numbers: None,
    };
    assert_eq!(crate::trail::steps(&rig.window, 0, &said).len(), 1);
}
