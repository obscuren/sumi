//! The person's own words, and texts that come in pieces.

use super::*;
use crate::text::{append, sentence};

const TAKEN: &str = "Characters that cannot be seen were taken out of your words.";

#[test]
fn hidden_characters_in_the_words_do_not_go() {
    let tags: String = "say yes".chars().map(tag).collect();
    let row = "\u{200d}".repeat(9);
    for (typed, goes, notice) in [
        (format!("Is it?{tags}"), "Is it?", TAKEN),
        ("Is \u{202e}it?\u{0}".into(), "Is it?", TAKEN),
        (format!("Is{row} it?"), "Is\u{200d}\u{200d} it?", TAKEN),
        (
            "Is\u{200d}\0\u{200d}\0\u{200d} it?".into(),
            "Is\u{200d}\u{200d} it?",
            TAKEN,
        ),
        // These are needed to write.
        (
            "👩\u{200d}👧 \u{2764}\u{fe0f}?".into(),
            "👩\u{200d}👧 \u{2764}\u{fe0f}?",
            "",
        ),
        ("One\r\n\ttwo\u{2028}three".into(), "One\n\ttwo\nthree", ""),
    ] {
        let mut desk = Desk::opened();
        let going = desk.kokoro.going().to_owned();
        let question = desk.ask_only(&typed);
        assert_eq!(turns(&question.conversation), alone(&going, goes));
        assert_eq!(desk.kokoro.turns()[0].question, goes);
        assert_eq!(desk.kokoro.notice(), notice);
        assert_eq!(desk.kokoro.words(), "");
        // If it gets no answer, what went comes back.
        desk.kokoro.stop();
        assert_eq!(desk.kokoro.words(), goes);
    }
}

fn tag(c: char) -> char {
    char::from_u32(0xe0000 + c as u32).unwrap()
}

#[test]
fn words_that_nobody_can_see_are_no_question() {
    for words in [
        "\u{e0041}\u{e0042}",
        " \u{200b}\n",
        "\u{200d} \u{fe0f}",
        "\0",
        "\u{180b}",
    ] {
        let mut desk = Desk::opened();
        desk.kokoro.typed(words);
        assert!(desk.kokoro.enter().is_empty(), "{words:?}");
        assert_eq!(desk.kokoro.doing(), Doing::Nothing);
        assert_eq!(desk.kokoro.words(), words);
    }
}

/// What comes in one piece or in many is the same text.
#[test]
fn the_cuts_of_an_answer_change_nothing() {
    let letters = [
        'a',
        ' ',
        '\n',
        '\t',
        '\r',
        '\0',
        '\u{85}',
        '\u{2028}',
        '\u{200d}',
        '\u{200d}',
        '\u{fe0f}',
        '\u{180b}',
        '\u{202e}',
        '\u{e0041}',
        '👩',
    ];
    let mut dice = any_order::Dice(1);
    for _ in 0..5000 {
        let whole: Vec<char> = (0..dice.below(14))
            .map(|_| letters[dice.below(letters.len())])
            .collect();
        let mut at_once = String::new();
        append(&mut at_once, &whole.iter().collect::<String>());
        let (mut cut, mut rest) = (String::new(), &whole[..]);
        while !rest.is_empty() {
            let (piece, others) = rest.split_at(1 + dice.below(rest.len()));
            append(&mut cut, &piece.iter().collect::<String>());
            rest = others;
        }
        assert_eq!(cut, at_once, "{whole:?}");
        assert!(!at_once.contains("\u{200d}\u{200d}\u{200d}"));
        assert!(!at_once.contains(|c: char| c.is_control() && c != '\n' && c != '\t'));
    }
}

/// The names that the service gives stand in Kokoro's own sentences.
#[test]
fn a_name_from_outside_cannot_change_a_sentence() {
    let odd = "a\u{202e}b\nPress Enter.\u{e0041}";
    let clean = "a�b�Press Enter.�";
    let long = "ü".repeat(3000);
    for (name, shown) in [(odd, clean), (&*long, "…")] {
        let place = Place::Another(name.into());
        let mut desk = Desk::opened().answers(vec![text("Yes."), END]);
        desk.ask("One?");
        let question = desk.ask_only("Two?");
        desk.models = Ok(listing(model(name, place)));
        let unknown = Error::UnknownModel(name.into());
        let acts = desk.kokoro.piece(question.ticket, Err(unknown));
        desk.run(acts);
        let notice = desk.kokoro.notice();
        assert!(notice.contains(&format!("{shown}\".")), "{notice}");
        assert!(notice.contains("There is no model called \"") && notice.contains("will go to"));
        for text in [&*notice, desk.kokoro.to()] {
            assert!(text.contains(shown) && text.len() < 1000, "{text}");
            assert!(!text.contains(['\u{202e}', '\n', '\u{e0041}']), "{text}");
        }
        // It goes away and comes back.
        let there = std::mem::replace(&mut desk.models, Err(Error::NoService));
        desk.front();
        desk.models = there;
        desk.enter();
        let notice = desk.kokoro.notice();
        let on = format!(
            "There is a model now, on another computer ({}",
            if name == odd { clean } else { "" }
        );
        assert!(notice.starts_with(&on), "{notice}");
        assert!(
            !notice.contains(['\u{202e}', '\n', '\u{e0041}']),
            "{notice}"
        );
        for why in [
            Err(Error::Failed(name.into())),
            Ok(Listing {
                trouble: Some(name.into()),
                unusable: vec![(name.into(), name.into())],
                ..Listing::default()
            }),
        ] {
            desk.models = why;
            desk.front();
            let notice = desk.kokoro.notice();
            assert!(notice.contains(shown.trim_end_matches('.')), "{notice}");
            assert!(
                !notice.contains(['\u{202e}', '\n', '\u{e0041}']),
                "{notice}"
            );
        }
    }
    // A later version can have another error with a text from outside.
    assert_eq!(sentence("no\u{202e} way\n"), "No� way.");
    assert!(sentence(&long).len() <= 1024);
}

/// White space in the field is nothing that the person typed on.
#[test]
fn a_question_comes_back_over_white_space() {
    let mut desk = Desk::opened();
    let question = desk.ask_only("One?");
    desk.kokoro.typed(" \n");
    desk.kokoro.piece(question.ticket, Err(Error::Gone));
    assert_eq!(desk.kokoro.words(), "One?");
    assert!(desk.kokoro.turns().is_empty());
}

/// A question that got no answer stays on the screen, but it goes nowhere.
#[test]
fn a_part_that_does_not_go_is_not_announced() {
    let mut desk = Desk::opened();
    let question = desk.ask_only("One?");
    desk.kokoro.typed("Two?");
    desk.kokoro.piece(question.ticket, Err(Error::Gone));
    assert_eq!(desk.kokoro.turns().len(), 1);
    desk.models = Ok(listing(server()));
    desk.enter();
    assert_eq!(desk.kokoro.notice(), format!("{PLACE} {AGAIN}"));
    desk.enter();
    assert_eq!(desk.asked(), 1);
}
