//! Exercise the real key handling, wire exchange and tree lifetime.
//! A transmission error can follow submission. A lost answer must
//! close the mount and must never turn into a second request.
use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::Duration;
use sumi_proto::header::set_txid;
use sumi_proto::{CANCELLED, UNAVAILABLE};

const TARGET: RootRef = RootRef {
    commit: 11,
    digest: [0x77; 32],
};
const REWIND: Selection = Selection::Rewind(TARGET);
const PHRASE: &str = "REWIND 1ADF-302B";
const TICKET: [u8; 16] = [13; 16];
const YES: &str = "\x1b[B\r";
const SECOND: &str = "\x1b[B\x1b[B\r";

struct Ui {
    size: (usize, usize),
    input: VecDeque<u8>,
    shown: Vec<String>,
}

impl Console for Ui {
    fn size(&self) -> Result<(usize, usize), Status> {
        Ok(self.size)
    }
    fn show(&mut self, lines: &[String]) -> Result<(), Status> {
        assert!(lines.len() < self.size.1);
        assert!(lines.iter().all(|l| l.len() < self.size.0));
        self.shown.push(lines.join("\n"));
        Ok(())
    }
    fn byte(&mut self, _: Duration) -> Result<Option<u8>, Status> {
        Ok(self.input.pop_front())
    }
}

enum Answer {
    Return(Reply),
    Lost,
    Denied,
    WrongPassword,
    Stale,
}

#[derive(Default)]
struct Log {
    opened: bool,
    closed: bool,
    proofs: Vec<Ask>,
    copied: bool,
}

struct Tree<'a> {
    log: &'a RefCell<Log>,
    replies: VecDeque<Answer>,
}

impl Drop for Tree<'_> {
    fn drop(&mut self) {
        self.log.borrow_mut().closed = true;
    }
}

impl Connection for Tree<'_> {
    fn prove(&mut self, request: &mut [u8], reply: &mut [u8]) -> Result<usize, Status> {
        let mut log = self.log.borrow_mut();
        assert!(!log.closed);
        log.proofs.push(Ask::decode(request)?);
        let txid = log.proofs.len() as u32;
        let next = self.replies.pop_front().expect("unexpected proof");
        if matches!(next, Answer::Denied) {
            // Escape while typing. The request never went to storage.
            return Err(CANCELLED);
        }
        set_txid(request, txid)?;
        let n = match next {
            Answer::Return(a) => a.encode(reply)?,
            Answer::Lost => return Err(UNAVAILABLE),
            Answer::Stale => {
                let n = Reply::Verified("Old answer.".into()).encode(reply)?;
                set_txid(reply, txid - 1)?;
                return Ok(n);
            }
            Answer::WrongPassword => return Err(sumi_proto::ACCESS_DENIED),
            Answer::Denied => unreachable!(),
        };
        set_txid(reply, txid)?;
        Ok(n)
    }
}

fn play(
    selection: Selection,
    size: (usize, usize),
    keys: &str,
    replies: impl Into<VecDeque<Answer>>,
) -> (Log, Vec<String>, Update) {
    let log = RefCell::new(Log::default());
    let mut ui = Ui {
        size,
        input: keys.bytes().collect(),
        shown: Vec::new(),
    };
    let update = run(
        &mut ui,
        selection,
        || {
            log.borrow_mut().opened = true;
            Ok(Tree {
                log: &log,
                replies: replies.into(),
            })
        },
        |_| {
            let mut log = log.borrow_mut();
            assert!(log.closed, "a proposal must never span an export");
            log.copied = true;
            vec!["Copy complete.".into()]
        },
    );
    let log = log.into_inner();
    assert_eq!(log.opened, log.closed);
    (log, ui.shown, update)
}

fn review(phrase: &str) -> Answer {
    Answer::Return(Reply::Review {
        ticket: TICKET,
        text: "Pool X. System B. Current default A.".into(),
        phrase: phrase.into(),
    })
}

fn verified() -> Answer {
    Answer::Return(Reply::Verified("Verified.".into()))
}

fn apply(phrase: &str) -> Ask {
    Ask::Apply {
        ticket: TICKET,
        typed: phrase.into(),
    }
}

#[test]
fn trial_both_choices_start_at_cancel_and_use_two_proofs() {
    for cancel in ["", "\r", "\x1b"] {
        let (log, screens, result) = play(Selection::Trial, (80, 25), cancel, []);
        assert!(!log.opened);
        assert!(screens[0].contains("> Cancel"));
        assert!(matches!(result, Update::Done(_)));
    }

    for (select, change) in [(YES, Change::Keep), (SECOND, Change::Discard)] {
        let (log, screens, _) = play(
            Selection::Trial,
            (80, 25),
            &format!("{select}\r"),
            [review("")],
        );
        assert_eq!(log.proofs, [Ask::Review(change)]);
        assert!(screens.last().unwrap().contains("> Cancel"));
        let (log, screens, result) = play(
            Selection::Trial,
            (80, 25),
            &format!("{select}{YES}"),
            [review(""), verified()],
        );
        assert_eq!(log.proofs, [Ask::Review(change), apply("")]);
        assert!(screens.last().unwrap().contains("System B"));
        assert!(matches!(result, Update::Retired(lines) if lines[0] == "Verified."));
    }
}

/// Reinstall uses a fresh review and an affirmative second proof.
/// Even a lost result must never trigger a retry or an erase option.
#[test]
fn reinstall_has_two_cancel_defaults_and_requires_a_new_proof() {
    let run =
        |keys: &str, replies: Vec<Answer>| play(Selection::Reinstall, (80, 25), keys, replies);
    for cancel in ["", "\r", "\x1b"] {
        let (log, shown, _) = run(cancel, vec![]);
        assert!(!log.opened);
        assert!(shown[0].contains("> Cancel"));
        assert!(shown[0].contains("same build"));
        assert!(shown[0].contains("accounts"));
        assert!(shown[0].contains("once"));
        let (log, shown, result) = run(&format!("{YES}{cancel}"), vec![review("")]);
        assert_eq!(log.proofs, [Ask::Review(Change::Reinstall)]);
        assert!(shown.last().unwrap().contains("> Cancel"));
        assert!(matches!(result, Update::Done(_)));
    }
    let confirm = format!("{YES}{YES}");
    for first in [review(PHRASE), Answer::WrongPassword, Answer::Lost] {
        let (log, _, result) = run(&confirm, vec![first]);
        assert_eq!(log.proofs, [Ask::Review(Change::Reinstall)]);
        assert!(matches!(result, Update::Done(_)));
    }
    for last in [verified(), Answer::Lost] {
        let lost = matches!(last, Answer::Lost);
        let (log, shown, result) = run(&confirm, vec![review(""), last]);
        assert_eq!(log.proofs, [Ask::Review(Change::Reinstall), apply("")]);
        assert!(!log.copied);
        assert!(shown.last().unwrap().contains("System B"));
        let Update::Retired(lines) = result else {
            panic!("{result:?}")
        };
        assert_eq!(lines[0].contains("unknown"), lost);
        assert_eq!(lines[0].contains("Verified"), !lost);
    }
}

#[test]
fn rewind_requires_the_exact_phrase_from_this_review() {
    for typed in [
        "",
        "yes",
        "REWIND",
        "rewind 1ADF-302B",
        "REWIND 1ADF-302C",
        "REWIND 1ADF-302B ",
        "REWIND 1ADF-302B\x1b",
        "REWIND 1ADF-302B!\x7f",
    ] {
        let (log, screens, _) = play(
            REWIND,
            (80, 25),
            &format!("{SECOND}{typed}\r"),
            [review(PHRASE)],
        );
        assert_eq!(log.proofs, [Ask::Review(Change::Rewind(TARGET))]);
        assert!(!log.copied);
        assert!(screens[0].contains("> Cancel"));
        assert!(
            screens
                .iter()
                .any(|line| line.contains("cannot be undone") && line.contains(PHRASE))
        );
    }
    let (log, _, update) = play(
        REWIND,
        (80, 25),
        &format!("{SECOND}{PHRASE}\r"),
        [review(PHRASE), verified()],
    );
    assert_eq!(
        log.proofs,
        [Ask::Review(Change::Rewind(TARGET)), apply(PHRASE)]
    );
    assert!(matches!(update, Update::Retired(lines) if lines[0] == "Verified."));
}

#[test]
fn copying_and_cancelling_abandon_the_review() {
    for (keys, copy) in [(YES, true), ("\r", false), ("\x1b", false)] {
        let (log, _, update) = play(REWIND, (80, 25), keys, [review(PHRASE)]);
        assert_eq!(log.copied, copy);
        assert_eq!(log.proofs, [Ask::Review(Change::Rewind(TARGET))]);
        assert!(matches!(update, Update::Done(_)));
    }
}

#[test]
fn no_confirmation_on_bad_scope_denied_review_or_partial_screen() {
    for (selection, size, keys, answer) in [
        (REWIND, (80, 25), SECOND, review("")),
        (REWIND, (80, 25), SECOND, Answer::Denied),
        (REWIND, (80, 25), SECOND, Answer::Stale),
        (REWIND, (80, 25), SECOND, verified()),
        (
            REWIND,
            (80, 25),
            SECOND,
            Answer::Return(Reply::Refused("Accounts differ.".into())),
        ),
        (REWIND, (24, 6), SECOND, review(PHRASE)),
        (
            Selection::Trial,
            (80, 25),
            "\x1b[B\r\x1b[B\r",
            review(PHRASE),
        ),
    ] {
        let (log, _, update) = play(selection, size, keys, [answer]);
        assert!(!log.copied);
        assert_eq!(log.proofs.len(), 1);
        assert!(matches!(update, Update::Done(_)));
    }
}

#[test]
fn review_pages_cannot_hide_a_consequence_at_the_end() {
    let review = || {
        Answer::Return(Reply::Review {
            ticket: TICKET,
            text: format!("{}Last consequence.", "Earlier states.\n".repeat(34)),
            phrase: PHRASE.into(),
        })
    };
    let (log, _, _) = play(REWIND, (80, 25), &format!("{SECOND}{PHRASE}\r"), [review()]);
    assert_eq!(log.proofs.len(), 1);
    let (log, screens, _) = play(
        REWIND,
        (80, 25),
        &format!("   {SECOND}{PHRASE}\r"),
        [review(), verified()],
    );
    assert!(screens[0].contains("More. Press Space."));
    assert!(
        screens
            .iter()
            .any(|line| line.contains("End of review.") && line.contains("Last consequence."))
    );
    assert_eq!(log.proofs.len(), 2);
}

#[test]
fn stop_on_an_uncertain_result_and_never_repeat_apply() {
    let keys = format!("{SECOND}{PHRASE}\r{SECOND}{PHRASE}\r");
    for answer in [
        Answer::Lost,
        Answer::Stale,
        review(PHRASE),
        Answer::Return(Reply::Uncertain("No flush reply.".into())),
    ] {
        let (log, _, update) = play(REWIND, (80, 25), &keys, [review(PHRASE), answer]);
        assert_eq!(
            log.proofs,
            [Ask::Review(Change::Rewind(TARGET)), apply(PHRASE)]
        );
        assert!(matches!(update, Update::Retired(lines) if lines[0].contains("unknown")));
    }
    let (_, _, cancelled) = play(REWIND, (80, 25), &keys, [review(PHRASE), Answer::Denied]);
    assert!(matches!(cancelled, Update::Done(_)));
    // A matched bare denial is definitive even after proof submission.
    let (_, _, denied) = play(
        REWIND,
        (80, 25),
        &keys,
        [review(PHRASE), Answer::WrongPassword],
    );
    assert!(matches!(denied, Update::Done(lines) if lines[0].contains("locked")));
}

/// The unmounted installer shares the foreground review and input
/// controls with mounted changes. It never uses an administrator proof.
mod blank {
    use super::{Ui, YES, set_txid};
    use crate::{
        Update,
        blank::{self, Connection},
    };
    use sumi_proto::{
        Status, UNAVAILABLE,
        kura::rescue::blank::{Ask, Reply},
    };

    struct Service {
        requests: Vec<Ask>,
        final_answer: Option<Reply>,
        stale: bool,
    }

    impl Connection for Service {
        fn exchange(&mut self, request: &mut [u8], reply: &mut [u8]) -> Result<usize, Status> {
            self.requests.push(Ask::decode(request)?);
            let tx = self.requests.len() as u32;
            set_txid(request, tx)?;
            let n = match self.requests.last().unwrap() {
                Ask::Review => Reply::Review {
                    ticket: [7; 16],
                    serial: 0xABCD123456789012,
                    text: "Check the entire disk.".into(),
                },
                Ask::Cancel => Reply::Refused("Cancelled".into()),
                Ask::Apply { .. } => self.final_answer.take().ok_or(UNAVAILABLE)?,
            }
            .encode(reply)?;
            set_txid(reply, if self.stale && tx == 2 { 1 } else { tx })?;
            Ok(n)
        }
    }

    fn play(keys: &str, final_answer: Option<Reply>, stale: bool) -> (Update, Vec<Ask>) {
        let mut service = Service {
            requests: Vec::new(),
            final_answer,
            stale,
        };
        let mut ui = Ui {
            size: (80, 30),
            input: keys.bytes().collect(),
            shown: Vec::new(),
        };
        let result = blank::run(&mut ui, Some(&mut service));
        (result, service.requests)
    }

    #[test]
    fn both_defaults_cancel_and_an_inexact_line_cannot_apply() {
        let (result, sent) = play("\r", None, false);
        assert!(matches!(result, Update::Done(_)));
        assert!(sent.is_empty());
        for line in [
            "",
            "\r",
            "INSTALL ABCD-1235\r",
            "install ABCD-1234\r",
            "INSTALL ABCD-1234x\r",
        ] {
            let keys = if line.is_empty() {
                format!("{YES}\r")
            } else {
                format!("{YES}{YES}{line}")
            };
            let (result, sent) = play(&keys, None, false);
            assert!(matches!(result, Update::Done(_)));
            assert_eq!(sent, [Ask::Review, Ask::Cancel]);
        }
    }

    #[test]
    fn apply_is_sent_once_and_only_its_own_receipt_counts() {
        let verified = Some(Reply::Verified("Installed".into()));
        for (answer, stale) in [(None, false), (verified.clone(), true), (verified, false)] {
            let success = answer.is_some() && !stale;
            let (result, sent) = play(&format!("{YES}{YES}INSTALL ABCD-1234\r"), answer, stale);
            let Update::Retired(lines) = result else {
                panic!("the old view must be retired")
            };
            assert_eq!(lines.join(" ").contains("Installed"), success);
            assert_eq!(
                sent,
                [
                    Ask::Review,
                    Ask::Apply {
                        ticket: [7; 16],
                        typed: "INSTALL ABCD-1234".into()
                    }
                ]
            );
        }
    }
}
