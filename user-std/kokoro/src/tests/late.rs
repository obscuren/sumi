//! What comes late, twice or for nothing, and what the person does in between.

use super::*;

fn ticket(act: &Act) -> Ticket {
    match act {
        Act::ListWindows(ticket) | Act::Read(ticket, _) | Act::ListModels(ticket) => *ticket,
        Act::Run { ticket, .. } | Act::Ask { ticket, .. } => *ticket,
    }
}

/// Every answer there is, with this ticket. None of them may do anything.
fn all_answers(desk: &mut Desk, ticket: Ticket) {
    let before = (
        desk.kokoro.labels().to_vec(),
        desk.kokoro.going().to_owned(),
        desk.kokoro.notice(),
        desk.kokoro.answer().to_owned(),
        desk.kokoro.doing(),
    );
    let snapshot = Inside::orders(&[1]).snapshot(&row(1, "Print Shop", "Orders"));
    let rows = vec![row(9, "Other", "late")];
    let k = &mut desk.kokoro;
    assert!(k.windows(ticket, Ok(rows)).is_empty());
    assert!(k.windows(ticket, Err(ReadError::NotNow)).is_empty());
    assert!(k.read(ticket, Ok(snapshot)).is_empty());
    assert!(k.read(ticket, Err(ReadError::NotNow)).is_empty());
    assert!(k.models(ticket, Err(Error::NoService)).is_empty());
    assert!(k.piece(ticket, text("late")).is_empty());
    assert!(k.piece(ticket, Err(Error::PlaceChanged)).is_empty());
    let after = (
        k.labels().to_vec(),
        k.going().to_owned(),
        k.notice(),
        k.answer().to_owned(),
        k.doing(),
    );
    assert!(before == after);
}

/// Each step of a look and of a question, called off by each thing that can do so.
#[test]
fn a_late_answer_does_nothing() {
    let calls_off: [fn(&mut Kokoro) -> Vec<Act>; 3] =
        [Kokoro::front, Kokoro::new_conversation, |k| {
            k.whole(2, true)
        }];
    for call_off in calls_off {
        for steps in 0..3 {
            let mut desk = Desk::opened();
            desk.kokoro.typed("Which?");
            let mut acts = VecDeque::from(desk.kokoro.enter());
            for _ in 0..steps {
                let act = acts.pop_front().unwrap();
                acts.extend(desk.answer(act));
            }
            let new = call_off(&mut desk.kokoro);
            assert_eq!(new.len(), 2);
            for act in &acts {
                all_answers(&mut desk, ticket(act));
            }
            desk.run(new);
            assert_eq!(desk.kokoro.doing(), Doing::Nothing);
            for act in &acts {
                all_answers(&mut desk, ticket(act));
            }
            assert_eq!(desk.asked(), 0);
            assert_eq!(desk.kokoro.words(), "Which?");
        }
    }
}

/// The same step is under way once more, so only the ticket tells the two apart.
#[test]
fn a_late_answer_is_not_taken_for_a_new_one() {
    // The list and the models, from before New.
    let mut desk = Desk::new();
    let old = desk.kokoro.front();
    let new = desk.kokoro.new_conversation();
    old.iter()
        .for_each(|act| all_answers(&mut desk, ticket(act)));
    assert_eq!(desk.kokoro.doing(), Doing::Looking);
    // A window. Which are read is known with the model, so that comes first.
    let read = |desk: &mut Desk, mut acts: Vec<Act>| {
        let models = acts.pop().unwrap();
        assert!(desk.answer(models).is_empty());
        desk.answer(acts.remove(0)).remove(0)
    };
    let old = read(&mut desk, new);
    let again = desk.kokoro.again();
    let new = read(&mut desk, again);
    all_answers(&mut desk, ticket(&old));
    desk.run(vec![new]);
    assert_eq!(desk.kokoro.labels()[0], "Print Shop – Orders, 2 selected ×");
    // An answer.
    let mut desk = Desk::opened();
    let old = desk.ask_only("One?");
    desk.kokoro.stop();
    let new = desk.ask_only("Two?");
    all_answers(&mut desk, old.ticket);
    desk.kokoro.piece(new.ticket, text("Yes."));
    assert_eq!(desk.kokoro.answer(), "Yes.");
}

#[test]
fn an_answer_counts_once_and_for_its_own_act() {
    let mut desk = Desk::new();
    let acts = desk.kokoro.front();
    let (list, models) = (ticket(&acts[0]), ticket(&acts[1]));
    // The models' ticket does not answer the list.
    assert!(desk.kokoro.windows(models, desk.rows.clone()).is_empty());
    // As long as nobody knows the model, no window is read.
    assert!(desk.kokoro.windows(list, desk.rows.clone()).is_empty());
    all_answers(&mut desk, list);
    let reads = desk.kokoro.models(models, desk.models.clone());
    assert_eq!(reads.len(), 1);
    all_answers(&mut desk, models);
    // The window is still missing, so nothing is shown yet.
    assert_eq!(desk.kokoro.doing(), Doing::Looking);
    assert!(desk.kokoro.labels().is_empty());
    desk.run(reads);
    assert_eq!(desk.kokoro.doing(), Doing::Nothing);
    assert_eq!(desk.kokoro.labels().len(), 2);
    all_answers(&mut desk, models);
}

/// The models can come first, or in the middle.
#[test]
fn the_order_of_the_answers_does_not_matter() {
    let shown = seen(&Desk::opened());
    for at in 0..3 {
        let mut desk = Desk::new();
        let mut acts = desk.kokoro.front();
        let models = acts.pop().unwrap();
        let mut acts = VecDeque::from(acts);
        acts.insert(at.min(1), models);
        if at == 2 {
            let list = acts.pop_front().unwrap();
            let read = desk.answer(list);
            acts.extend(read);
            acts.make_contiguous().reverse();
        }
        desk.run(acts.into());
        assert_eq!(seen(&desk), shown);
    }
}

fn seen(desk: &Desk) -> (Vec<String>, String, String) {
    let kokoro = &desk.kokoro;
    (
        kokoro.labels().to_vec(),
        kokoro.going().into(),
        kokoro.to().into(),
    )
}

#[test]
fn windows_are_read_one_after_the_other() {
    let mut desk = Desk::opened();
    desk.whole(2, true);
    let mut acts = VecDeque::from(desk.kokoro.whole(3, true));
    let mut reads = 0;
    while let Some(act) = acts.pop_front() {
        acts.push_front(act);
        let open = acts.iter().filter(|act| matches!(act, Act::Read(..)));
        assert!(open.count() <= 1);
        let act = acts.pop_front().unwrap();
        reads += usize::from(matches!(act, Act::Read(..)));
        acts.extend(desk.answer(act));
    }
    assert_eq!(reads, 3);
    assert_eq!(desk.kokoro.notice(), "Kokoro cannot see inside Suzuri.");
}

#[test]
fn a_second_enter_asks_once() {
    let mut desk = Desk::opened().answers(vec![text("Two."), END]);
    desk.kokoro.typed("Which?");
    let acts = desk.kokoro.enter();
    assert_eq!(desk.kokoro.doing(), Doing::Comparing);
    assert!(desk.kokoro.enter().is_empty());
    desk.run(acts);
    assert_eq!(desk.asked(), 1);
    assert_eq!(desk.fake.asked().len(), 1);
}

#[test]
fn nothing_is_read_while_an_answer_runs() {
    let mut desk = Desk::opened();
    let question = desk.ask_only("Which?");
    for pieces in [None, Some(text("Two"))] {
        if let Some(piece) = pieces {
            desk.kokoro.piece(question.ticket, piece);
        }
        desk.kokoro.typed("Next?");
        assert!(desk.kokoro.front().is_empty());
        assert!(desk.kokoro.again().is_empty());
        assert!(desk.kokoro.enter().is_empty());
        assert!(desk.kokoro.whole(2, true).is_empty());
        assert!(!question.stop.stopped());
        assert_eq!(desk.kokoro.words(), "Next?");
    }
    // Taking away needs no reading.
    desk.kokoro.remove(1);
    assert_eq!(desk.kokoro.labels().len(), 1);
    desk.kokoro.piece(question.ticket, END);
    assert_eq!(desk.kokoro.answer(), "Two");
    assert_eq!(desk.kokoro.front().len(), 2);
}

#[test]
fn stop_ends_the_answer_and_keeps_the_text() {
    let mut desk = Desk::opened();
    let question = desk.ask_only("Which?");
    desk.kokoro.piece(question.ticket, text("Two or"));
    desk.kokoro.stop();
    assert!(question.stop.stopped());
    assert_eq!(desk.kokoro.doing(), Doing::Nothing);
    assert_eq!(desk.kokoro.answer(), "Two or");
    assert_eq!(desk.kokoro.words(), "");
    // What still comes changes nothing.
    all_answers(&mut desk, question.ticket);
    desk.kokoro.piece(question.ticket, Err(Error::Stopped));
    assert_eq!(desk.kokoro.notice(), "");
    // Without a word of the answer the question is in the field again.
    let question = desk.ask_only("And now?");
    assert_eq!(turns(&question.conversation)[2].1, "Two or");
    desk.kokoro.stop();
    assert_eq!(desk.kokoro.words(), "And now?");
    assert_eq!(desk.kokoro.turns().len(), 1);
    // A stop with nothing to stop.
    desk.kokoro.stop();
    assert_eq!(desk.kokoro.words(), "And now?");
}

#[test]
fn whoever_leaves_a_question_ends_it() {
    let mut desk = Desk::opened();
    let question = desk.ask_only("Which?");
    drop(desk.kokoro.new_conversation());
    assert!(question.stop.stopped());
    let mut desk = Desk::opened();
    let question = desk.ask_only("Which?");
    drop(desk);
    assert!(question.stop.stopped());
}

/// Enter was pressed on what was shown then. Whatever the person does before the question goes calls
/// it off.
#[test]
fn a_change_of_mind_while_comparing_sends_nothing() {
    type Mind = (&'static str, fn(&mut Kokoro) -> Vec<Act>, &'static str);
    let changes: [Mind; 6] = [
        (
            "remove",
            |k| {
                k.remove(0);
                vec![]
            },
            AGAIN,
        ),
        ("only a name", |k| k.whole(2, false), AGAIN),
        ("add", |k| k.whole(3, true), AGAIN),
        ("again", Kokoro::again, AGAIN),
        ("front", Kokoro::front, AGAIN),
        (
            "stop",
            |k| {
                k.stop();
                vec![]
            },
            "Nothing was sent.",
        ),
    ];
    for (what, change, notice) in changes {
        for steps in 0..3 {
            let mut desk = Desk::opened();
            desk.whole(2, true);
            desk.kokoro.typed("Which?");
            let mut acts = VecDeque::from(desk.kokoro.enter());
            for _ in 0..steps {
                let act = acts.pop_front().unwrap();
                acts.extend(desk.answer(act));
            }
            acts.extend(change(&mut desk.kokoro));
            assert_eq!(desk.kokoro.doing(), Doing::Looking, "{what}");
            desk.run(acts.into());
            assert_eq!(desk.asked(), 0, "{what}");
            assert!(desk.kokoro.notice().starts_with(notice), "{what}");
            assert_eq!(desk.kokoro.words(), "Which?", "{what}");
            // What they chose holds, and the next Enter asks with it.
            let labels = match what {
                "remove" | "only a name" => 2,
                _ => 3,
            };
            assert_eq!(desk.kokoro.labels().len(), labels, "{what}");
            let going = desk.kokoro.going().to_owned();
            desk.enter();
            assert_eq!(desk.last(), alone(&going, "Which?"), "{what}");
        }
    }
}

#[test]
fn an_addition_survives_another_look() {
    let mut desk = Desk::opened();
    drop(desk.kokoro.whole(2, true));
    desk.front();
    assert_eq!(desk.kokoro.labels().len(), 3);
}

/// A look can fail for now. What was chosen for it is not half there.
#[test]
fn an_addition_that_cannot_be_read_now_is_not_made() {
    let mut desk = Desk::opened();
    desk.rows = Err(ReadError::NotNow);
    desk.whole(2, true);
    assert_eq!(desk.kokoro.labels().len(), 2);
    assert!(
        desk.kokoro
            .others()
            .iter()
            .all(|other| other.goes == Goes::Name)
    );
    desk.rows = Desk::new().rows;
    desk.ask("Which?");
    assert_eq!(desk.asked(), 1);
    assert!(!desk.kokoro.going().contains("a line"));
}
