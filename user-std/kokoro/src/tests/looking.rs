//! What is shown.

use super::*;

#[test]
fn opening_sends_nothing() {
    let mut desk = Desk::opened();
    desk.kokoro.typed("What is selected here?");
    desk.front();
    let acts = desk.kokoro.again();
    desk.run(acts);
    desk.whole(2, true);
    desk.whole(2, false);
    desk.kokoro.show(true);
    desk.kokoro.show(false);
    desk.kokoro.remove(0);
    desk.kokoro.stop();
    let acts = desk.kokoro.new_conversation();
    desk.run(acts);
    assert_eq!(desk.asked(), 0);
    assert!(desk.fake.asked().is_empty());
    assert_eq!(desk.kokoro.words(), "What is selected here?");
    // Without words there is no question.
    desk.ask(" \t");
    assert_eq!(desk.asked(), 0);
}

#[test]
fn the_place_is_known_before_the_first_enter() {
    let desk = Desk::opened();
    assert_eq!(desk.acts, ["ListWindows", "ListModels", "Read"]);
    assert_eq!(desk.kokoro.place(), Some(&mac()));
    assert_eq!(desk.kokoro.to(), "mac on another computer (My Mac)");
    assert_eq!(desk.kokoro.doing(), Doing::Nothing);
}

#[test]
fn the_labels_say_what_goes_and_where() {
    let mut desk = Desk::opened();
    let names = "2 window names ×";
    assert_eq!(
        desk.kokoro.labels(),
        ["Print Shop – Orders, 2 selected ×", names]
    );
    assert_eq!(desk.kokoro.notice(), "");
    assert_eq!(desk.read, [1]);
    for (inside, label) in [
        (Inside::new(), "Print Shop – Orders, nothing selected ×"),
        (
            Inside::orders(&[]),
            "Print Shop – Orders, nothing selected ×",
        ),
        (
            Inside::text("a word"),
            "Print Shop – Orders, text selected ×",
        ),
    ] {
        desk.set(1, Ok(inside));
        desk.front();
        assert_eq!(desk.kokoro.labels(), [label, names]);
    }
    desk.rows().pop();
    desk.front();
    assert_eq!(desk.kokoro.labels()[1], "1 window name ×");
    desk.rows().pop();
    desk.front();
    assert_eq!(desk.kokoro.labels().len(), 1);
    desk.rows().pop();
    desk.front();
    assert!(desk.kokoro.labels().is_empty());
    assert_eq!(
        (desk.kokoro.going(), desk.kokoro.notice().as_str()),
        ("", "")
    );
}

/// The text is what `sumi_ai` makes of these windows, the one in front first.
#[test]
fn the_text_has_the_window_in_front_and_the_names() {
    let mut desk = Desk::opened();
    let rows = desk.rows().clone();
    let front = Inside::orders(&[1042, 1043]).snapshot(&rows[0]);
    let edit = Inside::text("a line").snapshot(&rows[1]);
    let going = |edit: Option<&Snapshot>| {
        let seen = |row: usize, what| Seen {
            app: &rows[row].app,
            title: &rows[row].title,
            what,
        };
        Context::of(&[seen(0, Some(&front)), seen(1, edit), seen(2, None)])
    };
    assert_eq!(desk.kokoro.going(), going(None).text());
    desk.whole(2, true);
    assert_eq!(desk.kokoro.going(), going(Some(&edit)).text());
}

#[test]
fn a_window_that_cannot_be_seen_is_not_in_front() {
    let mut desk = Desk::new();
    desk.rows()[0].minimized = true;
    desk.rows()[1].here = false;
    desk.set(3, Ok(Inside::new()));
    desk.front();
    assert_eq!(desk.read, [3]);
    let labels = ["Suzuri – ~, nothing selected ×", "2 window names ×"];
    assert_eq!(desk.kokoro.labels(), labels);
    // With none in front there are still the names.
    desk.rows()[2].here = false;
    desk.front();
    assert_eq!(desk.kokoro.labels(), ["3 window names ×"]);
    assert_eq!(desk.read, [3]);
}

#[test]
fn reading_again_renews_what_goes() {
    let mut desk = Desk::opened().answers(vec![text("One."), END]);
    let before = desk.kokoro.going().to_owned();
    desk.set(1, Ok(Inside::orders(&[1044])));
    assert_eq!(desk.kokoro.going(), before);
    let acts = desk.kokoro.again();
    assert_eq!(desk.kokoro.doing(), Doing::Looking);
    desk.run(acts);
    assert_eq!(desk.kokoro.labels()[0], "Print Shop – Orders, 1 selected ×");
    assert_ne!(desk.kokoro.going(), before);
    assert!(desk.kokoro.going().contains("1044"));
    let going = desk.kokoro.going().to_owned();
    desk.ask("Which?");
    assert_eq!(desk.last(), alone(&going, "Which?"));
}

#[test]
fn a_removed_label_is_not_sent() {
    let mut desk = Desk::opened().answers(vec![text("Yes."), END]);
    desk.kokoro.remove(0);
    assert_eq!(desk.kokoro.labels(), ["2 window names ×"]);
    assert!(!desk.kokoro.going().contains("Print Shop"));
    // It stays away, and is not even read.
    desk.read.clear();
    let acts = desk.kokoro.again();
    desk.run(acts);
    assert_eq!(desk.kokoro.labels(), ["2 window names ×"]);
    let going = desk.kokoro.going().to_owned();
    // What does not go does not hold up the question.
    desk.set(1, Ok(Inside::orders(&[7])));
    desk.rows()[0].title = "Customers".into();
    desk.ask("Hello?");
    assert_eq!(desk.last(), alone(&going, "Hello?"));
    assert!(desk.read.is_empty());
    // A label that is not there.
    desk.kokoro.remove(1);
    assert_eq!(desk.kokoro.labels().len(), 1);
}

#[test]
fn a_removed_label_comes_back_with_another_window_and_with_new() {
    let mut desk = Desk::opened();
    desk.kokoro.remove(1);
    desk.kokoro.remove(0);
    let acts = desk.kokoro.new_conversation();
    desk.run(acts);
    assert_eq!(desk.kokoro.labels().len(), 2);
    desk.kokoro.remove(1);
    assert_eq!(desk.kokoro.labels(), ["Print Shop – Orders, 2 selected ×"]);
    desk.rows().swap(0, 1);
    desk.front();
    let labels = ["Edit – notes.txt, text selected ×", "2 window names ×"];
    assert_eq!(desk.kokoro.labels(), labels);
}

/// Without a list nobody knows whether another window is in front.
#[test]
fn a_removed_label_stays_away_when_there_was_no_list() {
    for why in [ReadError::NoAnswer, ReadError::NotNow] {
        let mut desk = Desk::opened();
        desk.kokoro.remove(1);
        let rows = std::mem::replace(&mut desk.rows, Err(why));
        desk.front();
        desk.rows = rows;
        desk.front();
        assert_eq!(desk.kokoro.labels(), ["Print Shop – Orders, 2 selected ×"]);
    }
}

#[test]
fn without_labels_only_the_words_go() {
    let mut desk = Desk::opened().answers(vec![text("Because."), END]);
    desk.kokoro.remove(0);
    desk.kokoro.remove(0);
    assert!(desk.kokoro.labels().is_empty());
    assert_eq!(desk.kokoro.going(), "");
    desk.ask("Why is the sky blue?");
    assert_eq!(desk.last(), alone("", "Why is the sky blue?"));
}

#[test]
fn other_windows_give_names_only_until_added() {
    let mut desk = Desk::opened();
    desk.set(2, Ok(Inside::text("the secret plan")));
    let others = |desk: &Desk| -> Vec<_> {
        let others = desk.kokoro.others().into_iter();
        others.map(|o| (o.window, o.name, o.goes)).collect()
    };
    let (edit, suzuri) = ("Edit – notes.txt".to_owned(), "Suzuri – ~".to_owned());
    assert_eq!(
        others(&desk),
        [
            (2, edit.clone(), Goes::Name),
            (3, suzuri.clone(), Goes::Name)
        ]
    );
    assert!(desk.kokoro.going().contains("notes.txt"));
    assert!(!desk.kokoro.going().contains("secret"));
    assert_eq!(desk.read, [1]);

    desk.whole(2, true);
    assert_eq!(
        others(&desk),
        [
            (2, edit.clone(), Goes::Whole),
            (3, suzuri.clone(), Goes::Name)
        ]
    );
    let all = [
        "Print Shop – Orders, 2 selected ×",
        "Edit – notes.txt, text selected ×",
        "1 window name ×",
    ];
    assert_eq!(desk.kokoro.labels(), all);
    assert!(desk.kokoro.going().contains("the secret plan"));
    assert_eq!(desk.read, [1, 1, 2]);

    // Only a name again, without another look.
    desk.whole(2, false);
    assert_eq!(desk.kokoro.labels(), [all[0], "2 window names ×"]);
    assert!(!desk.kokoro.going().contains("secret"));
    // Taken away with its label, not even its name goes.
    desk.whole(2, true);
    desk.kokoro.remove(1);
    assert_eq!(desk.kokoro.labels(), [all[0], "1 window name ×"]);
    assert!(!desk.kokoro.going().contains("notes.txt"));
    assert_eq!(
        others(&desk),
        [
            (2, edit.clone(), Goes::Nothing),
            (3, suzuri.clone(), Goes::Name)
        ]
    );
    // From there it can be made a name again, too.
    desk.whole(2, false);
    assert_eq!(desk.kokoro.labels(), [all[0], "2 window names ×"]);
    assert!(desk.kokoro.going().contains("notes.txt"));
    // Without the names, none of them goes.
    desk.kokoro.remove(1);
    assert_eq!(
        others(&desk),
        [(2, edit, Goes::Nothing), (3, suzuri, Goes::Nothing)]
    );
    desk.whole(2, false);
    assert_eq!(desk.kokoro.labels(), [all[0]]);
    // A window that is not there.
    desk.whole(9, true);
    assert_eq!(desk.read, [1, 1, 2, 1, 2]);
    // The one in front, with its label taken away and brought back.
    desk.whole(1, false);
    assert!(desk.kokoro.labels().is_empty());
    desk.whole(1, true);
    assert_eq!(desk.kokoro.labels(), [all[0]]);
}

#[test]
fn a_window_without_a_description_is_said_so() {
    for (why, notice) in [
        (
            ReadError::NotDescribed,
            "Kokoro cannot see inside Print Shop.",
        ),
        (ReadError::NoAnswer, "Print Shop did not answer."),
        (
            ReadError::Bad,
            "What Print Shop said about its window makes no sense.",
        ),
        (ReadError::Denied, "Kokoro may not see windows."),
        (
            ReadError::NotNow,
            "Kokoro cannot see Print Shop – Orders now, so only its name goes along. Choose Read again \
             to try once more.",
        ),
        (
            ReadError::Busy,
            "Print Shop – Orders could not be read, as too much was being read just then. Try again \
             in a moment.",
        ),
    ] {
        let mut desk = Desk::new();
        desk.set(1, Err(why));
        desk.front();
        assert_eq!(desk.kokoro.notice(), notice);
        let labels = ["Print Shop – Orders, only its name ×", "2 window names ×"];
        assert_eq!(desk.kokoro.labels(), labels);
        assert!(desk.kokoro.going().contains("Orders"));
        // Its label takes the notice with it.
        desk.kokoro.remove(0);
        assert_eq!(desk.kokoro.notice(), "");
    }
    // One that is known to say nothing is not asked.
    let mut desk = Desk::new();
    desk.rows()[0].describes = false;
    desk.front();
    assert_eq!(desk.kokoro.notice(), "Kokoro cannot see inside Print Shop.");
    assert!(desk.read.is_empty());
}

/// The reader has checked it already. If not, the labels and the text must still agree.
#[test]
fn a_description_that_breaks_the_rules_is_not_used() {
    let mut desk = Desk::new();
    let mut acts = desk.kokoro.front();
    let Act::ListWindows(list) = acts.remove(0) else {
        panic!("no list")
    };
    // Which windows are read is known with the model.
    desk.run(acts);
    let reads = desk.kokoro.windows(list, desk.rows.clone());
    let [Act::Read(ticket, row)] = &reads[..] else {
        panic!("no read")
    };
    let mut bad = Inside::orders(&[1]).snapshot(row);
    bad.revision = 0;
    desk.kokoro.read(*ticket, Ok(bad));
    let notice = "What Print Shop said about its window makes no sense.";
    assert_eq!(desk.kokoro.notice(), notice);
}

#[test]
fn a_window_that_closes_meanwhile_does_not_go() {
    let mut desk = Desk::new();
    desk.set(1, Err(ReadError::Gone));
    desk.front();
    assert_eq!(desk.read, [1, 2]);
    let labels = ["Edit – notes.txt, text selected ×", "1 window name ×"];
    assert_eq!(desk.kokoro.labels(), labels);
    assert!(!desk.kokoro.going().contains("Print Shop"));
}

/// Then another one is in front, and what was chosen beside the first does not hold for it.
#[test]
fn a_choice_does_not_go_over_to_the_next_window() {
    let mut desk = Desk::opened();
    desk.kokoro.remove(1);
    desk.set(1, Err(ReadError::Gone));
    desk.front();
    let labels = ["Edit – notes.txt, text selected ×", "1 window name ×"];
    assert_eq!(desk.kokoro.labels(), labels);
}

/// The desktop has eight at most. If there were more, the label must not promise them.
#[test]
fn the_label_counts_only_the_names_that_go() {
    let mut desk = Desk::new();
    let more = (4..=12).map(|n| row(n, "Edit", &format!("{n}.txt")));
    desk.rows().extend(more);
    desk.front();
    assert_eq!(desk.kokoro.labels()[1], "7 window names ×");
    assert_eq!(desk.kokoro.going().matches("only its name").count(), 7);
}

#[test]
fn a_window_without_room_goes_as_a_name() {
    let mut desk = Desk::new();
    // The names of all go, and two heads that are as long as they can be. The third has no room.
    let long = "\u{1}".repeat(2000);
    for window in 1..=3 {
        let mut inside = Inside::text(&long);
        inside.clock.clone_from(&long);
        desk.set(window, Ok(inside));
    }
    desk.rows = Ok((1..=8)
        .map(|n| row(n, "Edit", &format!("{n}.txt")))
        .collect());
    let last = desk.inside[0].1.clone();
    desk.inside = (1..=8).map(|n| (n, last.clone())).collect();
    desk.front();
    for window in 2..=8 {
        desk.whole(window, true);
    }
    let labels = desk.kokoro.labels();
    assert_eq!(labels.len(), 8);
    assert_eq!(labels[0], "Edit – 1.txt, text selected ×");
    assert_eq!(labels[7], "Edit – 8.txt, only its name ×");
    let said = "There is no room for all of Edit – 8.txt. Only its name goes along.";
    assert!(desk.kokoro.notice().contains(said));
    assert!(desk.kokoro.going().len() <= Context::MAX_BYTES);
}

#[test]
fn without_the_right_to_see_windows_the_words_still_go() {
    for (why, notice) in [
        (ReadError::Denied, "Kokoro may not see windows."),
        (
            ReadError::NoAnswer,
            "The desktop did not say which windows are open.",
        ),
    ] {
        let mut desk = Desk::new().answers(vec![text("Hi."), END]);
        desk.rows = Err(why);
        desk.front();
        assert_eq!(desk.kokoro.notice(), notice);
        assert!(desk.kokoro.labels().is_empty());
        desk.ask("Hello");
        assert_eq!(desk.last(), alone("", "Hello"));
    }
}

#[test]
fn without_a_model_the_reason_is_said() {
    let reasons = |trouble: Option<&str>, unusable: &[&str]| Listing {
        trouble: trouble.map(Into::into),
        unusable: unusable
            .iter()
            .map(|why| ("m".into(), (*why).into()))
            .collect(),
        ..Listing::default()
    };
    let why = "mac: its address is not one.";
    for (models, notice) in [
        (Err(Error::NoService), "There is no model service here."),
        (
            Ok(reasons(None, &[])),
            "There is no default model. An administrator can set one in /etc/models.toml.",
        ),
        (
            Ok(reasons(
                Some("the default model, mac, cannot be used."),
                &[why],
            )),
            "There is no model to ask: the default model, mac, cannot be used; mac: its address is not \
             one.",
        ),
    ] {
        let mut desk = Desk::new();
        desk.models = models;
        desk.front();
        assert_eq!(desk.kokoro.notice(), notice);
        assert_eq!((desk.kokoro.place(), desk.kokoro.to()), (None, ""));
        // The windows are shown all the same, and nothing is asked.
        assert_eq!(desk.kokoro.labels().len(), 2);
        desk.ask("Hello");
        assert_eq!(desk.asked(), 0);
        assert_eq!(desk.kokoro.notice(), format!("Nothing was sent. {notice}"));
        assert_eq!(desk.kokoro.words(), "Hello");
        // Once there is one, the person sees where it is before anything goes there.
        desk.models = Ok(listing(mac()));
        desk.enter();
        assert_eq!(desk.asked(), 0);
        let there = format!("There is a model now, on another computer (My Mac). {AGAIN}");
        assert_eq!(desk.kokoro.notice(), there);
        desk.enter();
        assert_eq!(desk.asked(), 1);
    }
}

#[test]
fn odd_characters_in_a_title_or_an_answer_do_no_harm() {
    let mut desk = Desk::new().answers(vec![
        text("\n \u{202e}One\u{0}"),
        text("\ttwo\r\n\u{e0041}three\u{2028}👩\u{200d}"),
        text("\u{200d}\u{200d}"),
        text("\u{200d}👧"),
        END,
    ]);
    desk.rows()[0].title = "a\nb\u{202e}c\u{e0041}\u{2028}d".into();
    desk.rows()[1].title = "ü".repeat(300);
    desk.rows()[1].app = format!("Ed{}it", "\u{200d}".repeat(9));
    desk.rows()[2] = row(3, "", " ");
    let place = Place::Another("My\u{200b}\nMac".into());
    desk.models = Ok(listing(model("mac", place.clone())));
    desk.front();
    assert_eq!(
        desk.kokoro.labels()[0],
        "Print Shop – a�b�c��d, 2 selected ×"
    );
    assert_eq!(desk.kokoro.to(), "mac on another computer (My��Mac)");
    let others = desk.kokoro.others();
    let long = others[0]
        .name
        .strip_prefix("Ed\u{200d}\u{200d}it – ")
        .unwrap();
    assert!(long.len() <= 256 && long.len() > 250);
    assert!(long.ends_with("ü…"));
    assert_eq!(others[1].name, "A window without a name");

    desk.ask("Go on");
    // The place goes back to the service as it came.
    assert_eq!(desk.fake.asked_places(), [Some(place)]);
    let answer = "One\ttwo\nthree\n👩\u{200d}\u{200d}👧";
    assert_eq!(desk.kokoro.answer(), answer);
}

/// Whoever draws or logs the state gets no word of it by accident.
#[test]
fn debug_shows_no_text() {
    let mut desk = Desk::opened();
    let question = desk.ask_only("What is selected here?");
    desk.kokoro.piece(question.ticket, text("Two orders"));
    assert_eq!(
        format!("{:?}", desk.kokoro),
        "Kokoro { doing: Answering, .. }"
    );
    let act = Act::Ask {
        ticket: question.ticket,
        to: question.to,
        conversation: question.conversation,
        stop: question.stop,
    };
    assert_eq!(format!("{act:?}"), "Ask");
}
