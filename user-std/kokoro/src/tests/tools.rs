//! A model that has tools: what it may see, each step of it, and what stands under its answer.

use std::time::{Duration, Instant};

use kami::At::{Conversation as Talk, Runner};
use kami::keys::{self, ESCAPE, HOME, RETURN};
use sumi::lifecycle::Event;
use sumi_ai::{Call, Entry, NAME, Role};

use super::window::Rig;
use super::*;
use crate::trail::{STEPS, did_key};
use crate::view::{FIELD, LABELS, NEW, SHOW, STOP, TALK};
use crate::work::Work;
use crate::{Did, StepState, Turn, did};

pub(super) const NOTHING: &str = "Nothing was looked up or changed.";

pub(super) fn call(name: &str) -> sumi_ai::Result<Piece> {
    Ok(Piece::Call(Call {
        number: 1,
        name: name.into(),
        arguments: "{}".into(),
    }))
}

/// The models as the service lists them. Only it can say that one has tools.
pub(super) fn with_tools(models: Vec<Model>) -> Listing {
    Fake::new().with_tools().with_models(models).list().unwrap()
}

/// Five windows, and a model with tools.
pub(super) fn desk() -> Desk {
    let mut desk = Desk::new();
    desk.models = Ok(with_tools(vec![mac()]));
    desk.fake = Fake::new().with_tools();
    let more = [row(4, "Files", "Letters"), row(5, "Edit", "a secret plan")];
    desk.rows().extend(more);
    desk.inside
        .extend([4, 5].map(|window| (window, Ok(Inside::text("inside")))));
    desk
}

/// The same, after a look, and the model asks for the windows and then says this.
fn asks_windows(answer: &str) -> Desk {
    let mut desk = desk()
        .answers(vec![call("windows"), END])
        .answers(vec![text(answer), END]);
    desk.front();
    desk
}

/// Up to the act with this name, which is not done.
pub(super) fn until(desk: &mut Desk, acts: Vec<Act>, name: &str) -> Act {
    let mut acts = VecDeque::from(acts);
    loop {
        let act = acts.pop_front().expect(name);
        if format!("{act:?}") == name {
            return act;
        }
        acts.extend(desk.answer(act));
    }
}

/// The step runs, and the desktop has not answered.
fn runs(desk: &mut Desk) -> Ticket {
    desk.kokoro.typed("What do I have open?");
    let acts = desk.kokoro.enter();
    match until(desk, acts, "Run") {
        Act::Run { ticket, what } => {
            assert!(matches!(what, Wants::Windows));
            ticket
        }
        _ => unreachable!(),
    }
}

pub(super) fn last(desk: &Desk) -> &Turn {
    desk.kokoro.turns().last().unwrap()
}

/// The results in the last request.
pub(super) fn results(desk: &Desk) -> Vec<String> {
    let asked = desk.fake.asked();
    let entries = asked.last().unwrap().entries();
    let results = entries.filter_map(|entry| match entry {
        Entry::Result(_, text) => Some(text.to_owned()),
        _ => None,
    });
    results.collect()
}

#[test]
fn with_tools_no_window_is_read_before_enter() {
    // Whatever comes first, the models or the windows.
    for models_first in [true, false] {
        let mut desk = desk().answers(vec![text("Hello."), END]);
        let mut acts = desk.kokoro.front();
        assert_eq!(acts.len(), 2);
        if models_first {
            acts.reverse();
        }
        desk.run(acts);
        assert_eq!(desk.kokoro.labels(), ["5 windows ×"]);
        assert_eq!(desk.kokoro.parts().len(), 1);
        assert_eq!(desk.kokoro.others().len(), 5);
        assert_eq!(desk.kokoro.going(), "");
        let names = desk.kokoro.nameable().unwrap();
        assert_eq!(names.lines().count(), 5);
        assert!(names.starts_with("Print Shop – Orders\n"));
        // Nor by a box, nor by Enter.
        assert!(desk.kokoro.whole(2, true).is_empty());
        desk.ask("Hello?");
        assert!(desk.read.is_empty());
        assert_eq!(desk.kokoro.answer(), "Hello.");
        let asked = desk.fake.asked();
        let sent: String = asked[0].turns().map(|(_, text)| text).collect();
        for text in ["Orders", "notes.txt", "secret"] {
            assert!(!sent.contains(text), "{text}");
        }
    }
}

/// Nobody knows then whether it would have tools. It is as with one that has none.
#[test]
fn without_a_list_of_models_the_windows_are_read_as_ever() {
    let empty = Listing::default();
    for models in [Err(Error::NoService), Err(Error::Gone), Ok(empty)] {
        let mut desk = Desk::new();
        desk.models = models;
        let mut acts = desk.kokoro.front();
        // The list of windows does not wait.
        let list = acts.remove(0);
        assert_eq!(format!("{list:?}"), "ListWindows");
        assert!(desk.answer(list).is_empty());
        assert_eq!(desk.kokoro.doing(), Doing::Looking);
        // This comes late.
        desk.run(acts);
        assert_eq!(desk.kokoro.doing(), Doing::Nothing);
        let labels = ["Print Shop – Orders, 2 selected ×", "2 window names ×"];
        assert_eq!(desk.kokoro.labels(), labels);
        assert!(!desk.kokoro.notice().is_empty());
        assert_eq!(desk.read, [1]);
    }
}

/// A model with tools that cannot be listed for a moment does not open the windows.
#[test]
fn a_list_that_fails_later_reads_nothing() {
    let mut desk = desk();
    desk.front();
    desk.models = Err(Error::Busy);
    desk.front();
    assert!(desk.read.is_empty());
    assert_eq!(desk.kokoro.labels(), ["5 windows ×"]);
    assert_ne!(desk.kokoro.notice(), "");
}

/// The label changes with the model, and nothing goes before the person has seen that.
#[test]
fn another_kind_of_model_is_shown_first() {
    let mut desk = Desk::opened().answers(vec![text("Hello."), END]);
    desk.models = Ok(with_tools(vec![mac()]));
    desk.kokoro.typed("Hello?");
    let mut acts = desk.kokoro.enter();
    acts.reverse();
    desk.run(acts);
    assert_eq!(desk.asked(), 0);
    assert_eq!(desk.kokoro.notice(), format!("{PLACE} {AGAIN}"));
    assert_eq!(desk.kokoro.labels(), ["3 windows ×"]);
    desk.read.clear();
    desk.enter();
    assert_eq!((desk.asked(), desk.read.len()), (1, 0));
    // And back.
    desk.models = Ok(listing(mac()));
    desk.front();
    assert_eq!(desk.kokoro.labels()[0], "Print Shop – Orders, 2 selected ×");
    assert_eq!(desk.read, [1]);
}

#[test]
fn without_tools_all_is_as_before() {
    let mut desk = Desk::opened().answers(vec![text("I saved the file."), END]);
    let going = desk.kokoro.going().to_owned();
    desk.ask("Which?");
    assert_eq!(desk.last(), alone(&going, "Which?"));
    let asked = desk.fake.asked();
    let mut same = Conversation::default();
    for (role, text) in asked[0].turns() {
        match role {
            Role::System => same.system(text),
            _ => same.user(text),
        }
    }
    // No tool is offered either.
    assert_eq!(asked[0], same);
    let turn = last(&desk);
    assert!(turn.steps.is_empty() && turn.did.is_none());
    assert_eq!(did(turn), None);
    assert_eq!(desk.kokoro.nameable(), None);
}

#[test]
fn what_do_i_have_open() {
    let mut desk = asks_windows("Your orders, and four others.");
    desk.ask("What do I have open?");
    assert_eq!(desk.kokoro.answer(), "Your orders, and four others.");
    assert_eq!(desk.asked(), 2);
    let turn = last(&desk);
    let [step] = &turn.steps[..] else {
        panic!("{} steps", turn.steps.len())
    };
    assert_eq!(
        (&*step.says, &*step.beside, &step.state),
        ("Looked which windows are open", "5 names", &StepState::Done)
    );
    // It is the very text that went.
    let went = &results(&desk)[0];
    assert_eq!(went.replace("K7QD", "CODE"), &*step.went);
    assert!(step.went.starts_with("From outside CODE:\n5 windows\n"));
    assert!(
        step.went
            .contains("\"Orders\" of \"Print Shop\", in front, 2 selected")
    );
    assert!(step.went.contains("\"a secret plan\" of \"Edit\"\n"));
    // Only the one in front was read, for what is selected in it.
    assert_eq!(desk.read, [1]);
    let line = "1 step: Print Shop. Nothing was changed.";
    assert_eq!(did(turn).unwrap(), line);
    assert_eq!(turn.did, Some(Did::Looked(vec!["Print Shop".into()])));
}

/// The names that stand in a result are for the model.
#[test]
fn names_are_not_in_the_answer() {
    let mut desk = asks_windows("");
    let ticket = runs(&mut desk);
    let rows = desk.rows.clone();
    let acts = desk.kokoro.windows(ticket, rows);
    let Act::Ask {
        ticket,
        conversation,
        ..
    } = until(&mut desk, acts, "Ask")
    else {
        unreachable!()
    };
    let went = conversation.entries().find_map(|entry| match entry {
        Entry::Result(_, text) => text.split_whitespace().find(|word| word.starts_with('@')),
        _ => None,
    });
    let name = went.unwrap().to_owned();
    let answer = format!("Two:\n- `Orders` {name}\n1. notes ({name})\n```\nls\n```");
    for c in answer.chars() {
        desk.kokoro.piece(ticket, text(&c.to_string()));
        assert!(!desk.kokoro.answer().contains(&name));
    }
    desk.kokoro.piece(ticket, END);
    assert_eq!(
        desk.kokoro.answer(),
        "Two:\n- `Orders`\n1. notes\n```\nls\n```"
    );
}

#[test]
fn a_window_taken_out_is_in_no_result() {
    // All of them. The desktop is not even asked.
    let mut desk = asks_windows("I see none.");
    desk.kokoro.remove(0);
    assert!(desk.kokoro.labels().is_empty());
    assert_eq!(desk.kokoro.nameable(), Some(""));
    desk.ask("What do I have open?");
    assert!(!desk.acts.contains(&"Run".to_owned()));
    let went = results(&desk);
    assert_eq!(
        went,
        ["Sumi: The user lets you see no window for this question."]
    );
    let step = &last(&desk).steps[0];
    let why = "You took the windows away.".to_owned();
    assert_eq!(step.state, StepState::Refused(why));
    assert_eq!(did(last(&desk)).unwrap(), NOTHING);

    // One, before the model got its tools.
    let mut desk = asks_windows("Four.");
    let tools = std::mem::replace(&mut desk.models, Ok(listing(mac())));
    desk.front();
    desk.kokoro.remove(0);
    desk.models = tools;
    desk.front();
    assert_eq!(desk.kokoro.labels(), ["4 windows ×"]);
    desk.ask("What do I have open?");
    let went = &results(&desk)[0];
    assert!(went.contains("4 windows") && !went.contains("Orders"));
}

#[test]
fn a_window_opened_after_enter_is_in_no_result() {
    let mut desk = asks_windows("Four.");
    let ticket = runs(&mut desk);
    // One is new, one is closed, one has another title, and one number belongs to another app now.
    let mut rows = desk.rows.clone().unwrap();
    rows.push(row(6, "Mail", "New letter"));
    rows.remove(3);
    rows[1].title = "changed".into();
    rows[2].app = "Mail".into();
    let acts = desk.kokoro.windows(ticket, Ok(rows));
    desk.run(acts);
    let went = &results(&desk)[0];
    assert!(went.contains("3 windows"), "{went}");
    for text in ["Mail", "New letter", "Letters", "changed", "Suzuri"] {
        assert!(!went.contains(text), "{text}");
    }
    // The name that the person saw goes.
    assert!(went.contains("notes.txt"));
    assert_eq!(last(&desk).steps[0].beside, "3 names");
}

/// Another window than those that are shown is news, as ever. Another title is none.
#[test]
fn enter_compares_the_names() {
    let mut desk = desk().answers(vec![text("Yes."), END]);
    desk.front();
    desk.rows()[1].title = "other.txt".into();
    desk.rows().push(row(6, "Mail", "New letter"));
    desk.ask("Well?");
    assert_eq!(desk.asked(), 0);
    let notice = format!("The windows have changed. {AGAIN}");
    assert_eq!(desk.kokoro.notice(), notice);
    assert_eq!(desk.kokoro.labels(), ["6 windows ×"]);
    desk.rows()[1].title = "third.txt".into();
    desk.enter();
    assert_eq!(desk.asked(), 1);
}

#[test]
fn a_look_waits_until_kokoro_is_in_front() {
    let mut desk = asks_windows("Five.");
    let ticket = runs(&mut desk);
    desk.kokoro.behind();
    assert!(
        desk.kokoro
            .windows(ticket, Err(ReadError::NotNow))
            .is_empty()
    );
    let step = &last(&desk).steps[0];
    assert_eq!(step.says, "Looking which windows are open");
    assert_eq!(step.beside, "Come back to the front to go on");
    assert_eq!(desk.kokoro.doing(), Doing::LookingUp);
    assert!(desk.kokoro.waits_for_front());
    // The old ticket does nothing any more, and nothing else goes on by itself.
    assert!(desk.kokoro.windows(ticket, desk.rows.clone()).is_empty());
    let acts = desk.kokoro.front();
    assert_eq!(format!("{acts:?}"), "[Run]");
    assert!(desk.kokoro.front().is_empty());
    assert!(!desk.kokoro.waits_for_front());
    assert_eq!(last(&desk).steps[0].beside, "");
    desk.run(acts);
    assert_eq!(desk.kokoro.answer(), "Five.");
    assert_eq!(last(&desk).steps.len(), 1);
}

/// Only what a desktop says to a Kokoro in front counts as a try. It can be left as often as one likes.
#[test]
fn leaving_often_does_not_end_the_step() {
    let calls = || vec![call("windows"), END];
    let mut desk = desk().answers(calls()).answers(calls());
    desk.front();
    let mut ticket = runs(&mut desk);
    for _ in 0..9 {
        desk.kokoro.behind();
        desk.kokoro.windows(ticket, Err(ReadError::NotNow));
        assert!(desk.kokoro.waits_for_front());
        let acts = desk.kokoro.front();
        let [Act::Run { ticket: next, .. }] = acts[..] else {
            panic!("{acts:?}")
        };
        ticket = next;
    }
    // New leaves it in front.
    let acts = desk.kokoro.new_conversation();
    desk.run(acts);
    let ticket = runs(&mut desk);
    desk.kokoro.windows(ticket, Err(ReadError::NotNow));
    assert!(desk.kokoro.waits_in_front());
}

/// So much room is kept for the results that more of the old part stays behind than without tools.
#[test]
fn an_old_part_makes_room_for_the_steps() {
    let long = "a".repeat(Conversation::MAX_BYTES / 2 - 8000);
    let ask = |mut desk: Desk| {
        desk = (0..3).fold(desk, |desk, _| desk.answers(vec![text("Yes."), END]));
        desk.front();
        desk.ask(&long);
        desk.ask(&"b".repeat(Conversation::MAX_BYTES / 4));
        let goes: Vec<_> = desk.kokoro.turns().iter().map(|turn| turn.goes).collect();
        goes
    };
    let mut plain = desk();
    (plain.models, plain.fake) = (Ok(listing(mac())), Fake::new());
    assert_eq!(ask(plain), [true, true]);
    assert_eq!(ask(desk()), [false, true]);
}

/// It can be closed too, and the lock says the same.
#[test]
fn a_look_waits_while_the_panel_is_closed() {
    let mut desk = asks_windows("Five.");
    let ticket = runs(&mut desk);
    desk.kokoro.put_away(false);
    desk.kokoro.windows(ticket, Err(ReadError::NotNow));
    assert!(desk.kokoro.waits_for_front());
    desk.front();
    assert_eq!(desk.kokoro.answer(), "Five.");
}

/// In front, "not now" is said by a slow desktop. It is asked a few times and not for ever.
#[test]
fn a_desktop_that_is_never_ready_is_given_up() {
    let mut desk = asks_windows("I could not look.");
    let mut ticket = runs(&mut desk);
    for _ in 0..2 {
        assert!(
            desk.kokoro
                .windows(ticket, Err(ReadError::NotNow))
                .is_empty()
        );
        assert!(desk.kokoro.waits_in_front());
        assert_eq!(last(&desk).steps[0].beside, "");
        let acts = desk.kokoro.front();
        let Act::Run { ticket: next, .. } = acts[0] else {
            unreachable!()
        };
        ticket = next;
    }
    let acts = desk.kokoro.windows(ticket, Err(ReadError::NotNow));
    desk.run(acts);
    assert_eq!(desk.kokoro.answer(), "I could not look.");
    assert!(matches!(last(&desk).steps[0].state, StepState::Refused(_)));
    assert_eq!(did(last(&desk)).unwrap(), NOTHING);
}

#[test]
fn a_refused_list_is_told_to_both() {
    let mut desk = asks_windows("I may not.");
    let ticket = runs(&mut desk);
    let acts = desk.kokoro.windows(ticket, Err(ReadError::Denied));
    desk.run(acts);
    let step = &last(&desk).steps[0];
    let why = format!("{NAME} may not see windows.");
    assert_eq!(step.state, StepState::Refused(why));
    assert!(step.went.starts_with("Sumi: The open windows could not"));
}

fn job(goes_on: bool, stop: &Stop) -> crate::Job {
    let mut conversation = Conversation::default();
    conversation.user("Hello?");
    crate::Job {
        ticket: ticket(),
        work: Work::Ask {
            to: Fake::new().list().unwrap().models.remove(0),
            conversation,
            stop: stop.clone(),
            goes_on,
        },
    }
}

fn ticket() -> Ticket {
    match Kokoro::default().front().remove(0) {
        Act::ListWindows(ticket) => ticket,
        _ => unreachable!(),
    }
}

fn heard(job: crate::Job, fake: &Fake) -> Vec<sumi_ai::Result<Piece>> {
    let mut all = Vec::new();
    job.run(fake, |heard| {
        if let crate::work::What::Piece(piece) = heard.0 {
            all.push(piece);
        }
        true
    });
    all
}

#[test]
fn a_busy_service_is_asked_again() {
    let busy = || vec![Err(Error::Busy)];
    let fake = Fake::new().answers(busy()).answers(busy());
    let fake = fake.answers(vec![text("Yes."), END]);
    assert_eq!(heard(job(true, &Stop::new()), &fake), [text("Yes."), END]);
    // Not for ever.
    let fake = (0..40).fold(Fake::new(), |fake, _| fake.answers(busy()));
    let begun = Instant::now();
    assert_eq!(heard(job(true, &Stop::new()), &fake), busy());
    let took = begun.elapsed();
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(4));
    // Any other error is told at once.
    for why in [Error::Gone, Error::NoService, Error::NoModel] {
        let fake = Fake::new().answers(vec![Err(why.clone())]);
        let fake = fake.answers(vec![text("Yes."), END]);
        assert_eq!(heard(job(true, &Stop::new()), &fake), [Err(why)]);
    }
    // Stop ends that too.
    let stop = Stop::new();
    stop.stop();
    assert_eq!(heard(job(true, &stop), &fake), [Err(Error::Stopped)]);
}

#[test]
fn a_busy_first_request_is_told_at_once() {
    let fake = Fake::new()
        .answers(vec![Err(Error::Busy)])
        .answers(vec![END]);
    let all = heard(job(false, &Stop::new()), &fake);
    assert_eq!(all, [Err(Error::Busy)]);
    // The window tells the two apart.
    let mut rig = Rig::new(asks_windows("Five."));
    rig.window.event(&Event::DidBecomeActive);
    rig.run();
    let first = rig.ask_only("What do I have open?");
    let goes_on = |job: &crate::Job| matches!(job.work, Work::Ask { goes_on: true, .. });
    assert!(!goes_on(&first));
    let ticket = first.ticket();
    rig.hears(ticket, call("windows"));
    rig.hears(ticket, END);
    while rig.look() {}
    // The thread is not done with the first one, and nobody hears of that.
    assert!(!rig.sees("The last answer is still ending"));
    rig.window.done(ticket);
    assert!(goes_on(&rig.window.job().unwrap()));
    assert!(rig.asks());
}

#[test]
fn a_service_that_is_lost_ends_the_question() {
    let mut desk = desk()
        .answers(vec![call("windows"), END])
        .answers(vec![Err(Error::Gone)]);
    desk.front();
    desk.ask("What do I have open?");
    assert_eq!(desk.kokoro.doing(), Doing::Nothing);
    assert_ne!(desk.kokoro.notice(), "");
    // The person sees what went, and can ask again.
    assert_eq!(desk.kokoro.words(), "What do I have open?");
    assert_eq!(last(&desk).steps.len(), 1);
    assert!(!last(&desk).goes);
}

#[test]
fn the_line_of_what_was_done_does_not_come_from_the_answer() {
    let mut desk = desk().answers(vec![text("I saved the file. 3 steps."), END]);
    desk.front();
    desk.ask("Save it.");
    assert_eq!(did(last(&desk)).unwrap(), NOTHING);
    // Not while it runs.
    let mut desk = asks_windows("I saved the file.");
    runs(&mut desk);
    assert_eq!(did(last(&desk)), None);
    // The other lines, which later steps need.
    let line = |its: Did, steps: usize| {
        let mut desk = asks_windows("");
        desk.ask("What do I have open?");
        let step = last(&desk).steps[0].clone();
        did(&Turn {
            question: String::new(),
            answer: String::new(),
            goes: true,
            steps: vec![step; steps],
            did: Some(its),
            numbers: Vec::new(),
        })
        .unwrap()
    };
    let shop = || Did::Looked(vec!["Print Shop".into()]);
    assert_eq!(line(shop(), 3), "3 steps: Print Shop. Nothing was changed.");
    assert_eq!(line(Did::Offered, 1), "Nothing is saved yet.");
    assert_eq!(line(Did::Saved, 1), "Saved in documents.");
    assert_eq!(line(Did::NotSaved, 1), "Nothing was saved.");
}

#[test]
fn what_stands_beside_a_call_is_no_answer() {
    let mut desk = desk()
        .answers(vec![text("I will look."), call("windows"), END])
        .answers(vec![text("Five."), END]);
    desk.front();
    desk.ask("What do I have open?");
    assert_eq!(desk.kokoro.answer(), "Five.");
    assert_eq!(&*last(&desk).steps[0].wrote, "I will look.");
}

#[test]
fn a_model_that_gets_nowhere_is_told() {
    let mut desk = (0..9).fold(desk(), |desk, _| {
        desk.answers(vec![text("Hm."), call("save"), END])
    });
    desk.front();
    desk.ask("What do I have open?");
    let notice = format!("{NAME} did not manage to look this up.");
    assert_eq!(desk.kokoro.notice(), notice);
    assert_eq!(desk.kokoro.words(), "What do I have open?");
    assert_eq!(desk.kokoro.answer(), "");
}

#[test]
fn stop_ends_the_step_too() {
    for how in 0..3 {
        // What stands beside the call is no answer, however the question ends.
        let mut desk = desk().answers(vec![text("I saved the file."), call("windows"), END]);
        desk.front();
        let ticket = runs(&mut desk);
        assert_eq!(desk.kokoro.answer(), "");
        if how == 1 {
            desk.kokoro.behind();
            desk.kokoro.windows(ticket, Err(ReadError::NotNow));
        }
        if how == 2 {
            let acts = desk.kokoro.new_conversation();
            assert_eq!(format!("{acts:?}"), "[ListWindows, ListModels]");
            assert!(desk.kokoro.turns().is_empty());
        } else {
            desk.kokoro.stop();
            let step = &last(&desk).steps[0];
            assert_eq!(step.says, "Stopped looking which windows are open");
            assert_eq!(step.state, StepState::Refused(String::new()));
            assert_eq!(&*step.wrote, "I saved the file.");
            assert_eq!(desk.kokoro.answer(), "");
            assert!(!last(&desk).goes);
            assert_eq!(did(last(&desk)).unwrap(), NOTHING);
            assert_eq!(desk.kokoro.doing(), Doing::Nothing);
            assert_eq!(desk.kokoro.words(), "What do I have open?");
        }
        // What still comes does nothing.
        assert!(desk.kokoro.windows(ticket, desk.rows.clone()).is_empty());
        assert_eq!(desk.asked(), 1);
        // Nor does it go with the next question.
        desk.fake = Fake::new().with_tools().answers(vec![text("Yes."), END]);
        desk.front();
        desk.ask("Sure?");
        let asked = desk.fake.asked();
        let all: Vec<_> = asked[0].turns().map(|(_, text)| text).collect();
        assert!(!all.concat().contains("I saved the file."));
        assert_eq!(all.len(), 2);
    }
}

/// The call is there, and the end of the answer is not.
#[test]
fn an_answer_that_ends_after_a_call_is_none() {
    let cut_short = Ok(Piece::End { cut_short: true });
    for end in [None, Some(Err(Error::Gone)), Some(cut_short)] {
        for its in [call("windows"), Ok(Piece::BrokenCall)] {
            let mut desk = desk();
            desk.front();
            let ticket = desk.ask_only("What do I have open?").ticket;
            desk.kokoro.piece(ticket, text("I saved the file."));
            assert_eq!(desk.kokoro.answer(), "I saved the file.");
            desk.kokoro.piece(ticket, its.clone());
            match &end {
                None => desk.kokoro.stop(),
                // The loop asks once more then.
                Some(Ok(_)) if its == Ok(Piece::BrokenCall) => continue,
                Some(end) => drop(desk.kokoro.piece(ticket, end.clone())),
            }
            assert_eq!(desk.kokoro.doing(), Doing::Nothing);
            assert_eq!(desk.kokoro.answer(), "");
            assert!(desk.kokoro.turns().is_empty());
            assert_eq!(desk.kokoro.words(), "What do I have open?");
        }
    }
}

/// Up to the second request, which has the names of the windows. Nobody has taken it yet.
fn has_names(desk: &mut Desk) -> Ticket {
    let ticket = runs(desk);
    let rows = desk.rows.clone();
    let acts = desk.kokoro.windows(ticket, rows);
    match until(desk, acts, "Ask") {
        Act::Ask { ticket, .. } => ticket,
        _ => unreachable!(),
    }
}

#[test]
fn a_text_went_only_if_the_service_took_it() {
    type End = fn(&mut Desk, Ticket);
    let ends: [(End, bool); 6] = [
        (|desk, _| desk.kokoro.stop(), false),
        (
            |desk, at| drop(desk.kokoro.piece(at, Err(Error::PlaceChanged))),
            false,
        ),
        (
            |desk, at| drop(desk.kokoro.piece(at, Err(Error::Busy))),
            false,
        ),
        (
            |desk, at| {
                desk.kokoro.taken(at);
                desk.kokoro.stop();
            },
            true,
        ),
        // The word of it can come after Stop.
        (
            |desk, at| {
                desk.kokoro.stop();
                desk.kokoro.taken(at);
            },
            true,
        ),
        // A piece says the same.
        (
            |desk, at| {
                desk.kokoro.piece(at, Ok(Piece::Thinking));
                desk.kokoro.stop();
            },
            true,
        ),
    ];
    for (at, (end, taken)) in ends.into_iter().enumerate() {
        let mut desk = asks_windows("");
        let ticket = has_names(&mut desk);
        let step = &last(&desk).steps[0];
        assert!(step.went.contains("Orders") && !step.taken, "{at}");
        end(&mut desk, ticket);
        assert!(last(&desk).did.is_some(), "{at}");
        assert_eq!(last(&desk).steps[0].taken, taken, "{at}");
        assert!(last(&desk).steps[0].went.contains("Orders"));
    }
    // The word on another request says nothing of this one, nor does that on the first.
    let mut desk = asks_windows("");
    let first = runs(&mut desk);
    let rows = desk.rows.clone();
    let acts = desk.kokoro.windows(first, rows);
    until(&mut desk, acts, "Ask");
    desk.kokoro.taken(first);
    assert!(!last(&desk).steps[0].taken);
    let mut desk = asks_windows("");
    has_names(&mut desk);
    desk.kokoro.stop();
    let other = desk.ask_only("Sure?").ticket;
    desk.kokoro.stop();
    desk.kokoro.taken(other);
    assert!(!last(&desk).steps[0].taken);
}

/// The window says it so, and its thread tells when the service took the question.
#[test]
fn show_says_whether_the_text_went() {
    let not = "The model service has not said that it took this:";
    let mut rig = at_step();
    while rig.look() {}
    rig.draw();
    rig.click(STEPS);
    assert!(rig.sees(not) && !rig.sees("This went to the model:"));
    rig.key(ESCAPE);
    assert!(rig.sees(not) && !rig.sees("This went to the model:"));

    let mut rig = at_step();
    while rig.look() {}
    let job = rig.window.job().unwrap();
    let (ticket, fake) = (job.ticket(), std::mem::take(&mut rig.desk.fake));
    let mut heard = Vec::new();
    // Nothing of the answer is there yet.
    job.run(&fake, |its| {
        heard.push(its);
        heard.len() < 2
    });
    assert!(matches!(heard[0].0, crate::work::What::Taken));
    rig.window.heard(ticket, heard.remove(0));
    rig.draw();
    rig.click(STEPS);
    assert!(rig.sees("This went to the model:") && !rig.sees(not));
}

#[test]
fn a_step_that_did_not_run_does_not_say_that_it_did() {
    let says = |desk: &Desk| last(desk).steps[0].says.clone();
    let mut desk = asks_windows("I see none.");
    desk.kokoro.remove(0);
    desk.ask("What do I have open?");
    assert_eq!(says(&desk), "Did not look which windows are open");
    let mut desk = asks_windows("I may not.");
    let ticket = runs(&mut desk);
    let acts = desk.kokoro.windows(ticket, Err(ReadError::Denied));
    desk.run(acts);
    assert_eq!(says(&desk), "Could not look which windows are open");
}

/// The request that runs is stopped, also if it is not the first.
#[test]
fn stop_ends_each_request() {
    let mut desk = asks_windows("Five.");
    let ticket = runs(&mut desk);
    let rows = desk.rows.clone();
    let acts = desk.kokoro.windows(ticket, rows);
    let Act::Ask { stop, ticket, .. } = until(&mut desk, acts, "Ask") else {
        unreachable!()
    };
    assert!(!stop.stopped());
    // A second Enter in the middle does nothing.
    desk.kokoro.typed("And?");
    assert!(desk.kokoro.enter().is_empty());
    desk.kokoro.piece(ticket, text("Fi"));
    desk.kokoro.stop();
    assert!(stop.stopped());
    assert_eq!(desk.kokoro.answer(), "Fi");
}

#[test]
fn results_do_not_go_with_the_next_question() {
    let mut desk = asks_windows("Five windows.").answers(vec![text("Yes."), END]);
    desk.ask("What do I have open?");
    desk.ask("Sure?");
    assert!(results(&desk).is_empty());
    let asked = desk.fake.asked();
    let entries: Vec<_> = asked.last().unwrap().entries().skip(1).collect();
    let code = code_in(asked.last().unwrap());
    let user = |words: &str| format!("From the user {code}:\n{words}");
    let [first, last] = ["What do I have open?", "Sure?"].map(user);
    assert_eq!(
        entries,
        [
            Entry::Said(Role::User, &first),
            Entry::Said(Role::Assistant, "Five windows."),
            Entry::Said(Role::User, &last),
        ]
    );
}

fn code_in(conversation: &Conversation) -> String {
    let (_, words) = conversation.turns().last().unwrap();
    words.split_whitespace().nth(3).unwrap()[..4].into()
}

/// Such a name would come to the model as `@…`, and no call with it would run.
#[test]
fn no_name_has_the_code() {
    thread_local!(static DRAWN: std::cell::Cell<u8> = const { std::cell::Cell::new(0) });
    let mut desk = asks_windows("Five.");
    desk.kokoro.random = crate::state::Source(|| {
        let n = DRAWN.replace(DRAWN.get() + 1);
        // The code `KQZ2`, the letters `kqz` twice, and then `abc`.
        Some(
            [
                [17, 21, 30, 0],
                [10, 16, 25, 0],
                [10, 16, 25, 0],
                [0, 1, 2, 0],
            ][usize::from(n.min(3))],
        )
    });
    desk.ask("What do I have open?");
    assert_eq!(code_in(&desk.fake.asked()[0]), "KQZ2");
    let result = &results(&desk)[0];
    assert!(
        result.contains("@abc1") && !result.contains('…'),
        "{result}"
    );

    // A source that gives nothing else ends it, and nothing goes.
    let mut desk = asks_windows("Five.");
    DRAWN.set(0);
    desk.kokoro.random = crate::state::Source(|| {
        let n = DRAWN.replace(1);
        Some([[17, 21, 30, 0], [10, 16, 25, 0]][usize::from(n)])
    });
    desk.ask("What do I have open?");
    assert_eq!(desk.asked(), 0);
}

/// The code is new if a title has it, or if the model said it.
#[test]
fn no_title_has_the_code() {
    let mut desk = asks_windows("CODE is K7QD.").answers(vec![text("Yes."), END]);
    desk.ask("What do I have open?");
    assert!(!desk.kokoro.answer().contains("K7QD"));
    desk.kokoro.random = crate::state::Source(|| Some([18, 6, 22, 12]));
    desk.ask("Sure?");
    assert_ne!(code_in(desk.fake.asked().last().unwrap()), "K7QD");

    let mut desk = asks_windows("Five.");
    desk.rows()[1].title = "K7QD".into();
    desk.front();
    // The only number there is gives the code that the title has.
    desk.ask("What do I have open?");
    assert_eq!(desk.asked(), 0);
}

#[test]
fn debug_shows_no_step() {
    let mut desk = desk()
        .answers(vec![text("I will look."), call("windows"), END])
        .answers(vec![text("Five."), END]);
    desk.front();
    desk.kokoro.typed("What do I have open?");
    let acts = desk.kokoro.enter();
    let run = until(&mut desk, acts, "Run");
    assert_eq!(format!("{run:?}"), "Run");
    desk.run(vec![run]);
    let turn = last(&desk);
    let shown = format!("{:?} {:?} {:?}", desk.kokoro, turn.steps, turn.did);
    assert_eq!(
        shown,
        "Kokoro { doing: Nothing, .. } [Step { state: Done, .. }] Some(Looked)"
    );
    let refused = StepState::Refused("secret".into());
    let looked = Did::Looked(vec!["secret".into()]);
    assert_eq!(format!("{refused:?} {looked:?}"), "Refused Looked");
}

/// At the top of the desktop, before the question.
fn panel(width: u32) -> Rig {
    let desk = desk()
        .answers(vec![text("I will look."), call("windows"), END])
        .answers(vec![text("Five windows."), END]);
    let mut rig = Rig::panel(desk, width);
    rig.moves(Runner(65));
    rig.opens();
    // As high as the labels need it.
    rig.moves(Runner(rig.high()));
    rig
}

#[test]
fn the_steps_stand_above_the_answer() {
    for width in [380, 470, 490, 700, 1280] {
        let mut rig = panel(width);
        let first = rig.ask_only("What do I have open?");
        rig.follows();
        rig.moves(Talk(400));
        let ticket = first.ticket();
        rig.hears(ticket, call("windows"));
        rig.hears(ticket, END);
        rig.window.done(ticket);
        // It runs, and can be stopped.
        let all = rig.draw().join(" ");
        assert!(
            all.contains("Looking which") && all.contains("0 s"),
            "{all}"
        );
        assert!(rig.there(STOP) && rig.there(STEPS));
        rig.run();
        let all = rig.draw().join(" ");
        assert!(all.contains("5 names"), "{width}: {all}");
        assert!(all.contains("Five windows."), "{width}: {all}");
        assert!(all.contains("Nothing was changed."), "{width}: {all}");
        // At 380 points the answer has a little less room than it needs, and the line is as wide.
        assert!(rig.whole(STEPS), "{width}");
        let answer = rig.whole(crate::view::TEXTS + 1);
        assert_eq!(rig.whole(did_key(0)), answer, "{width}");
        assert!(rig.place(STEPS).w >= 49, "{width}");
        assert!(rig.place(STEPS).y < rig.place(did_key(0)).y);
        // The very text that went.
        assert!(!rig.sees("This went to the model:"));
        rig.click(STEPS);
        assert!(rig.sees("This went to the model:"));
        let drawn = rig.draw().join(" ");
        assert!(drawn.contains("5 windows"), "{width}: {drawn}");
        rig.click(STEPS);
        assert!(!rig.sees("This went to the model:"));
    }
}

/// The window form has the same.
#[test]
fn the_window_shows_the_steps() {
    let desk = desk()
        .answers(vec![call("windows"), END])
        .answers(vec![text("Five windows."), END]);
    let mut rig = Rig::new(desk);
    rig.opens();
    rig.ask("What do I have open?");
    assert!(rig.sees("5 names") && rig.sees("Nothing was changed."));
    // `kokoro-check` hears of it too, by the line alone.
    let shown = rig.window.shown();
    assert!(
        shown.ends_with(" | 1 step: Print Shop. Nothing was changed."),
        "{shown}"
    );
    assert!(!shown.contains("orders"), "{shown}");
    rig.click(STEPS);
    assert!(rig.sees("This went to the model:"));
    // The first step of a new conversation is another one.
    rig.click(NEW);
    rig.run();
    assert!(!rig.there(STEPS));
    let fake = std::mem::take(&mut rig.desk.fake).answers(vec![call("windows"), END]);
    rig.desk.fake = fake.answers(vec![text("Five windows."), END]);
    rig.click(FIELD);
    rig.ask("What do I have open?");
    assert!(rig.sees("5 names") && !rig.sees("This went to the model:"));
}

/// With more than one, those that were done are behind the line. One that was refused stays.
#[test]
fn many_steps_fold() {
    let mut desk = asks_windows("Five windows.");
    desk.ask("What do I have open?");
    let done = last(&desk).steps[0].clone();
    let mut refused = done.clone();
    refused.state = StepState::Refused("It is closed.".into());
    let said = crate::window::Said {
        question: Default::default(),
        answer: Default::default(),
        goes: true,
        steps: vec![done.clone(), refused, done],
        did: Some("2 steps. Nothing was changed.".into()),
        numbers: None,
    };
    let rig = Rig::new(Desk::new());
    let many = |rig: &Rig| crate::trail::steps(&rig.window, 0, &said).len();
    // One row and its reason.
    assert_eq!(many(&rig), 2);
    rig.window.open_step(did_key(0));
    assert_eq!(many(&rig), 4);
    // While the question runs all are there.
    rig.window.open_step(did_key(0));
    let runs = crate::window::Said {
        did: None,
        ..said.clone()
    };
    assert_eq!(crate::trail::steps(&rig.window, 0, &runs).len(), 4);
}

/// What goes along is told in full there.
#[test]
fn show_tells_what_the_model_can_ask_for() {
    let mut rig = Rig::new(desk());
    rig.opens();
    rig.resize(640, 1600);
    rig.click(SHOW);
    let all = rig.draw().join(" ");
    for text in [
        "No window goes along with your question.",
        "Print Shop – Orders",
        "Edit – a secret plan",
        "- Begin with windows.",
        "From outside CODE",
    ] {
        assert!(all.contains(text), "{text}: {all}");
    }
    assert!(!all.contains("K7QD") && !all.contains("Add all of a window"));
    // The rules are those that go.
    let rules = rig.window.face().rules.clone().unwrap();
    rig.click(SHOW);
    rig.click(FIELD);
    rig.desk.fake = std::mem::take(&mut rig.desk.fake).answers(vec![text("Hello."), END]);
    rig.ask("Hello?");
    let asked = rig.desk.fake.asked();
    let (_, sent) = asked[0].turns().next().unwrap();
    let code = code_in(&asked[0]);
    assert_eq!(sent.replace(&code, "CODE"), *rules);
}

fn at_step() -> Rig {
    let mut rig = Rig::new(asks_windows("Five."));
    rig.opens();
    let first = rig.ask_only("What do I have open?");
    rig.hears(first.ticket(), call("windows"));
    rig.hears(first.ticket(), END);
    rig.window.done(first.ticket());
    rig
}

fn answers_not_now(rig: &mut Rig) {
    let rows = std::mem::replace(&mut rig.desk.rows, Err(ReadError::NotNow));
    assert!(rig.look());
    rig.desk.rows = rows;
}

/// The time in which a step waits for the person does not count, and the rest does.
#[test]
fn five_minutes_count_without_the_wait() {
    let mut rig = at_step();
    let turn = |rig: &mut Rig, seconds: u64| {
        rig.now += Duration::from_secs(seconds);
        rig.window.turn(rig.now)
    };
    turn(&mut rig, 0);
    turn(&mut rig, 200);
    rig.window.event(&Event::DidResignActive);
    answers_not_now(&mut rig);
    turn(&mut rig, 0);
    assert!(turn(&mut rig, 3600).is_some());
    rig.window.event(&Event::DidBecomeActive);
    turn(&mut rig, 0);
    assert!(rig.sees("Looking which windows are open"));
    // 200 of the 300 seconds are used, so the model may still look.
    turn(&mut rig, 99);
    while rig.look() {}
    let last_step = "No more steps are left.";
    let left = |rig: &mut Rig| {
        let job = rig.window.job().unwrap();
        let Work::Ask { conversation, .. } = job.work else {
            unreachable!()
        };
        let text = conversation.entries().last().map(|entry| match entry {
            Entry::Result(_, text) | Entry::Said(_, text) => text.contains(last_step),
            Entry::Calls(_) => false,
        });
        text.unwrap()
    };
    assert!(!left(&mut rig));

    let mut rig = at_step();
    turn(&mut rig, 0);
    turn(&mut rig, 299);
    turn(&mut rig, 1);
    while rig.look() {}
    assert!(left(&mut rig));
}

/// A desktop that is slow is asked again after a second, though the person does nothing.
#[test]
fn a_step_tries_again_by_itself() {
    let mut rig = at_step();
    answers_not_now(&mut rig);
    rig.window.turn(rig.now);
    assert!(!rig.look());
    rig.now += Duration::from_millis(1001);
    rig.window.turn(rig.now);
    assert!(rig.look());
    rig.run();
    assert!(rig.sees("Five."));
}

#[test]
fn closing_ends_all_of_it() {
    for event in [Event::WillClose, Event::DesktopLost, Event::WillTerminate] {
        let mut rig = at_step();
        rig.window.event(&event);
        while rig.look() {}
        assert!(rig.window.job().is_none());
        assert_eq!(rig.window.turn(rig.now + Duration::from_secs(9)), None);
    }
    // Escape stops first.
    let mut rig = at_step();
    rig.key(ESCAPE);
    assert!(!rig.asks() && !rig.there(STOP));
    while rig.look() {}
    assert!(rig.window.job().is_none());
}

/// The panel and the apps do not wait for the models.
#[test]
fn the_first_picture_waits_for_no_model() {
    let mut rig = Rig::panel(desk(), 1280);
    rig.moves(Runner(65));
    rig.window.event(&Event::DidBecomeActive);
    while rig.look() {}
    // Nobody has answered for the models.
    rig.draw();
    assert!(rig.there(FIELD) && !rig.there(LABELS));
    rig.types("a question");
    assert_eq!(rig.field(), "a question");
    rig.key(RETURN);
    assert_eq!(rig.asked(), 0);
    rig.run();
    assert!(rig.there(LABELS));
}

/// As in the last steps of `kokoro-check`, which waits for these heights in Sumi: the panel was closed after a
/// question that was stopped, and the default model is another one by then. What is new stands there before
/// Enter, so one is enough. The person saw that answer, so there is no room to read before the next question.
#[test]
fn a_new_default_model_is_asked_with_one_enter() {
    let fake = Model::new("fake", Place::ThisComputer("Sumi".into()), true);
    let calls = Model::new("calls", Place::ThisComputer("Sumi".into()), true);
    let mut desk = Desk::new();
    desk.models = Ok(Fake::new().with_models(vec![fake]).list().unwrap());
    let mut rig = Rig::panel(desk, 1280);
    rig.moves(Runner(65));
    rig.opens();
    assert_eq!(rig.high(), 65);
    let first = rig.ask_only("silent");
    assert_eq!(rig.follows(), Some(Talk(222)));
    rig.hears(first.ticket(), text("wait"));
    rig.key(ESCAPE);
    rig.window.done(first.ticket());
    rig.draw();
    rig.key(ESCAPE);
    assert_eq!(rig.follows(), Some(kami::At::Closed));

    rig.desk.models = Ok(with_tools(vec![calls.clone()]));
    let answers = Fake::new().with_tools().with_models(vec![calls]);
    rig.desk.fake = answers
        .answers(vec![call("windows"), END])
        .answers(vec![text("Got: windows"), END]);
    rig.moves(Runner(65));
    rig.opens();
    assert_eq!(rig.high(), 87);
    rig.moves(Runner(87));
    // As long as the walk waits.
    rig.after(1200);
    rig.draw();
    let notice = rig.window.shown();
    assert!(notice.starts_with("calls on this computer | "), "{notice}");
    rig.types("call windows");
    rig.key(RETURN);
    rig.run();
    assert_eq!(rig.asked(), 2, "{}", rig.window.shown());
    assert_eq!(rig.follows(), Some(Talk(222)));
    let shown = rig.window.shown();
    assert!(shown.ends_with("1 step: Print Shop. Nothing was changed."));
    // It is over, so one Escape closes.
    rig.key(ESCAPE);
    assert_eq!(rig.follows(), Some(kami::At::Closed));
}

/// 19 windows, so what a step shows is higher than the area.
fn many(answer: &str) -> Desk {
    let mut desk = desk()
        .answers(vec![call("windows"), END])
        .answers(vec![text(answer), END]);
    let more = (6..20).map(|n| row(n, "Edit", &format!("letter {n}")));
    desk.rows().extend(more);
    desk.inside
        .extend((6..20).map(|n| (n, Ok(Inside::text("")))));
    desk
}

/// Opens the text of a step. Its button and the beginning of the text have to be in view then.
fn shows_in_place(rig: &mut Rig, area: u64, what: &str) {
    if !rig.whole(STEPS) {
        let id = rig.scene.id(area).unwrap();
        rig.scene.focus(id).unwrap();
        rig.key(HOME);
    }
    assert!(rig.whole(STEPS), "{what}");
    let was = rig.place(STEPS);
    rig.click(STEPS);
    assert!(rig.whole(STEPS), "{what}");
    assert!(rig.place(STEPS).y <= was.y, "{what}");
    assert!(rig.sees("This went to the model:"), "{what}");
    let open = rig.place(STEPS);
    // Nor does more of it move it.
    rig.draw();
    assert_eq!(rig.place(STEPS), open, "{what}");
}

#[test]
fn show_leaves_its_button_in_view() {
    let long: String = (0..14).map(|n| format!("Line {n}\n")).collect();
    for (high, answer) in [
        (222, "Nineteen."),
        (222, &*long),
        (400, "Nineteen."),
        (400, &*long),
    ] {
        let mut rig = Rig::panel(many(answer), 1280);
        rig.moves(Runner(65));
        rig.opens();
        rig.moves(Talk(high));
        rig.ask("What do I have open?");
        shows_in_place(
            &mut rig,
            TALK + (1 << 40),
            &format!("{high} {}", answer.len()),
        );
    }
}

/// An area that was full stays where it is to the point.
#[test]
fn show_moves_nothing_in_a_full_area() {
    let long: String = (0..60).map(|n| format!("Line {n}\n")).collect();
    let mut panel = Rig::panel(many(&long), 1280);
    panel.moves(Runner(65));
    panel.opens();
    panel.moves(Talk(400));
    for (mut rig, area) in [(panel, TALK + (1 << 40)), (Rig::new(many(&long)), TALK)] {
        rig.opens();
        rig.ask("What do I have open?");
        let id = rig.scene.id(area).unwrap();
        rig.scene.focus(id).unwrap();
        rig.key(HOME);
        let was = rig.place(STEPS);
        rig.click(STEPS);
        assert_eq!(rig.place(STEPS), was);
        rig.click(STEPS);
        assert_eq!(rig.place(STEPS), was);
    }
}

/// In a window all questions are in one area, and the step can be that of an earlier one.
#[test]
fn show_at_an_earlier_question_stays_in_view() {
    let desk = many("Nineteen.").answers(vec![text("Yes."), END]);
    let mut rig = Rig::new(desk);
    rig.resize(640, 420);
    rig.opens();
    rig.ask("What do I have open?");
    rig.ask("Sure?");
    shows_in_place(&mut rig, TALK, "earlier");
    // More of a later answer does not move it either.
    let was = rig.place(STEPS);
    let fake = std::mem::take(&mut rig.desk.fake);
    rig.desk.fake = fake.answers(vec![text("One.\nTwo."), END]);
    rig.click(STEPS);
    rig.click(FIELD);
    let job = rig.ask_only("More?");
    rig.hears(job.ticket(), text("One.\n"));
    rig.click(STEPS);
    let open = rig.place(STEPS);
    assert!(rig.whole(STEPS) && open.y <= was.y);
    rig.hears(job.ticket(), text(&"Two.\n".repeat(30)));
    assert_eq!(rig.place(STEPS), open);
    // Closed again, it holds nothing: from the end on more comes into view.
    rig.click(STEPS);
    let area = rig.scene.id(TALK).unwrap();
    rig.scene.focus(area).unwrap();
    rig.key(keys::END);
    rig.hears(
        job.ticket(),
        text(&format!("{}The end.", "Two.\n".repeat(30))),
    );
    assert!(!rig.whole(STEPS) && rig.sees("The end."));
}

/// With a step open the next answer is in view all the same, in a window too.
#[test]
fn the_next_answer_comes_into_view() {
    let long: String = (0..60).map(|n| format!("Line {n}\n")).collect();
    let desk = many("Nineteen.").answers(vec![text(&format!("{long}The end.")), END]);
    let mut rig = Rig::new(desk);
    // Without the text of the step all of it fits.
    rig.resize(640, 330);
    rig.opens();
    rig.ask("What do I have open?");
    assert!(rig.whole(STEPS) && rig.sees("Nothing was changed."));
    shows_in_place(&mut rig, TALK, "window");
    assert!(!rig.sees("Nothing was changed."));
    rig.click(FIELD);
    rig.ask("And now?");
    assert!(rig.sees("The end."));
}

/// The model said it, in this answer or beside an earlier call, however the question ends.
#[test]
fn the_code_is_new_after_each_end() {
    type End = fn(&mut Desk, Ticket);
    let ends: [End; 5] = [
        |desk, at| drop(desk.kokoro.piece(at, END)),
        |desk, at| drop(desk.kokoro.piece(at, Ok(Piece::End { cut_short: true }))),
        |desk, at| drop(desk.kokoro.piece(at, Err(Error::Gone))),
        |desk, _| desk.kokoro.stop(),
        |desk, _| drop(desk.kokoro.new_conversation()),
    ];
    for (at, end) in ends.into_iter().enumerate() {
        for beside in [false, true] {
            let said = |yes: bool| text(if yes { "CODE is K7QD." } else { "Well." });
            let mut desk = desk();
            let ticket = asks_once(&mut desk, vec![said(beside), call("windows"), END]);
            desk.kokoro.piece(ticket, said(!beside));
            end(&mut desk, ticket);
            desk.kokoro.random = crate::state::Source(|| Some([18, 6, 22, 12]));
            desk.fake = Fake::new().with_tools().answers(vec![text("Yes."), END]);
            desk.front();
            desk.ask("Sure?");
            let asked = desk.fake.asked();
            assert_ne!(code_in(asked.last().unwrap()), "K7QD", "{at} {beside}");
        }
    }
}

/// It is looked for at the end of an answer, and not at each piece, or a long one holds the window up.
#[test]
fn a_long_answer_holds_nothing_up() {
    let mut desk = desk();
    let ticket = asks_once(&mut desk, vec![call("windows"), END]);
    let begun = Instant::now();
    for _ in 0..20_000 {
        desk.kokoro.piece(ticket, text(" abcd"));
    }
    let took = begun.elapsed();
    assert_eq!(desk.kokoro.answer().len(), 99_999);
    assert!(took < Duration::from_secs(10), "{took:?}");
}

/// A call that the model wrote as text is one too, also if it had only begun. What stands before it is no
/// answer, and does not go along with the next question.
#[test]
fn text_before_a_call_as_text_is_no_answer() {
    type End = fn(&mut Desk, Ticket);
    let ends: [End; 3] = [
        |desk, _| desk.kokoro.stop(),
        |desk, at| drop(desk.kokoro.piece(at, Ok(Piece::End { cut_short: true }))),
        |desk, at| drop(desk.kokoro.piece(at, Err(Error::Gone))),
    ];
    for (at, end) in ends.into_iter().enumerate() {
        for (sign, is_call) in [
            ("<tool_call>{\"name\"", true),
            ("<tool_ca", true),
            ("<b", false),
        ] {
            let mut desk = desk();
            let ticket = asks_once(&mut desk, vec![call("windows"), END]);
            desk.kokoro.piece(ticket, text("I saved the file. "));
            desk.kokoro.piece(ticket, text(sign));
            end(&mut desk, ticket);
            assert_eq!(last(&desk).answer.is_empty(), is_call, "{at} {sign}");
            desk.fake = Fake::new().with_tools().answers(vec![text("Yes."), END]);
            desk.front();
            desk.ask("Sure?");
            let asked = desk.fake.asked();
            let turns: String = asked[0].turns().map(|(_, text)| text).collect();
            assert_eq!(!turns.contains("I saved"), is_call, "{at} {sign}");
        }
    }
}

/// The next try is a whole second later than the one before.
#[test]
fn each_try_waits_a_second() {
    let mut rig = at_step();
    for _ in 0..2 {
        answers_not_now(&mut rig);
        rig.window.turn(rig.now);
        rig.now += Duration::from_millis(900);
        rig.window.turn(rig.now);
        assert!(!rig.look());
        rig.now += Duration::from_millis(101);
        rig.window.turn(rig.now);
    }
    assert!(rig.look());
}

/// Each step has seconds of its own, also the second of two calls in one answer.
#[test]
fn the_seconds_begin_anew_with_each_step() {
    let mut rig = Rig::new(asks_windows("Five."));
    rig.opens();
    let first = rig.ask_only("What do I have open?");
    rig.hears(first.ticket(), call("windows"));
    rig.hears(first.ticket(), call("windows"));
    rig.hears(first.ticket(), END);
    rig.window.done(first.ticket());
    // The first one is not done, so the second one is not the same again.
    let rows = std::mem::replace(&mut rig.desk.rows, Err(ReadError::Denied));
    rig.window.turn(rig.now);
    rig.now += Duration::from_secs(5);
    rig.window.turn(rig.now);
    assert_eq!(rig.window.seconds(), 5);
    assert!(rig.look());
    rig.desk.rows = rows;
    assert_eq!(rig.window.face().turns[0].steps.len(), 2);
    assert_eq!(rig.window.seconds(), 0);
    rig.now += Duration::from_secs(3);
    rig.window.turn(rig.now);
    rig.now += Duration::from_secs(2);
    rig.window.turn(rig.now);
    assert_eq!(rig.window.seconds(), 2);
}

/// The time of one question is not that of the next.
#[test]
fn each_question_has_five_minutes() {
    let mut rig = at_step();
    rig.window.turn(rig.now);
    rig.now += Duration::from_secs(299);
    rig.window.turn(rig.now);
    rig.run();
    assert!(rig.sees("Five."));
    let fake = std::mem::take(&mut rig.desk.fake);
    rig.desk.fake = fake.answers(vec![call("windows"), END]);
    let first = rig.ask_only("And now?");
    rig.hears(first.ticket(), call("windows"));
    rig.hears(first.ticket(), END);
    rig.window.done(first.ticket());
    rig.window.turn(rig.now);
    rig.now += Duration::from_secs(10);
    rig.window.turn(rig.now);
    while rig.look() {}
    let job = rig.window.job().unwrap();
    let Work::Ask { conversation, .. } = job.work else {
        unreachable!()
    };
    let last = conversation.entries().last();
    assert!(matches!(last, Some(Entry::Result(_, text)) if !text.contains("No more steps")));
}

/// After the results the model has said nothing yet, whatever it did before.
#[test]
fn the_next_request_waits_before_it_thinks() {
    let mut desk = desk();
    let ticket = asks_once(&mut desk, vec![Ok(Piece::Thinking), call("windows"), END]);
    assert_eq!(desk.kokoro.doing(), Doing::Waiting);
    desk.kokoro.piece(ticket, Ok(Piece::Thinking));
    assert_eq!(desk.kokoro.doing(), Doing::Thinking);
}

/// The person had it before, but it is in no view now.
#[test]
fn a_minimised_window_is_not_in_front() {
    let mut desk = asks_windows("Five.");
    desk.kokoro.typed("What do I have open?");
    let acts = desk.kokoro.enter();
    let act = until(&mut desk, acts, "Run");
    for (at, row) in desk.rows().iter_mut().enumerate() {
        (row.here, row.minimized) = (at < 2, at == 0);
    }
    let acts = desk.answer(act);
    desk.run(acts);
    let went = &last(&desk).steps[0].went;
    let mut front = went.lines().filter(|line| line.contains("in front"));
    assert!(front.next().unwrap().contains("notes.txt"), "{went}");
    assert_eq!(front.next(), None);
}

/// Asks, gives the windows, and says the ticket of the request after them, which has no answer yet.
fn asks_once(desk: &mut Desk, first: Vec<sumi_ai::Result<Piece>>) -> Ticket {
    desk.front();
    desk.kokoro.typed("What do I have open?");
    let acts = desk.kokoro.enter();
    let Act::Ask { ticket, .. } = until(desk, acts, "Ask") else {
        unreachable!()
    };
    let acts: Vec<_> = first
        .into_iter()
        .flat_map(|piece| desk.kokoro.piece(ticket, piece))
        .collect();
    let Act::Ask { ticket, .. } = until(desk, acts, "Ask") else {
        unreachable!()
    };
    ticket
}
