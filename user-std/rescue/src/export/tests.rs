//! Drive the same key loop, wire encoders and connection lifetime as
//! the console. Record only the identity requested for each proof.
use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use sumi_proto::UNAVAILABLE;
use sumi_proto::header::set_txid;

const PUBLIC: &str = "\r/pool/etc\r\r\r";
const PRIVATE: &str = "\x1b[B\rowner_test\rdocs/report\rsaved\r\r";
const YES: &str = "\x1b[B\r";
const TOKEN: [u8; 16] = [3; 16];

struct Ui {
    keys: VecDeque<u8>,
    screens: Vec<String>,
    size: (usize, usize),
}

impl Console for Ui {
    fn size(&self) -> Result<(usize, usize), Status> {
        Ok(self.size)
    }

    fn show(&mut self, lines: &[String]) -> Result<(), Status> {
        assert!(lines.len() < self.size.1);
        assert!(lines.iter().all(|l| l.len() < self.size.0));
        self.screens.push(lines.join("\n"));
        Ok(())
    }

    fn byte(&mut self, _: Duration) -> Result<Option<u8>, Status> {
        // A missing key represents a timeout.
        Ok(self.keys.pop_front())
    }
}

#[derive(Default)]
struct Log {
    opened: Vec<Option<String>>,
    requests: Vec<(Ask, Option<String>)>,
    closed: bool,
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
    fn send(
        &mut self,
        msg: &mut [u8],
        reply: &mut [u8],
        owner: Option<&str>,
    ) -> Result<usize, Status> {
        let mut log = self.log.borrow_mut();
        let tx = log.requests.len() as u32 + 1;
        log.requests
            .push((Ask::decode(msg)?, owner.map(String::from)));
        set_txid(msg, tx)?;
        let n = self.replies.pop_front().ok_or(UNAVAILABLE)?.encode(reply)?;
        set_txid(reply, tx)?;
        Ok(n)
    }
}

fn play(keys: &str, replies: VecDeque<Answer>) -> (Log, String, String) {
    let log = RefCell::new(Log::default());
    let mut ui = Ui {
        keys: keys.bytes().collect(),
        screens: Vec::new(),
        size: (80, 25),
    };
    let result = run(&mut ui, |path| {
        log.borrow_mut().opened.push(path.map(String::from));
        Ok(Tree { log: &log, replies })
    });
    let log = log.into_inner();
    assert_eq!(log.closed, !log.opened.is_empty());
    (
        log,
        ui.screens
            .join("\n")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        result.join("\n"),
    )
}

fn report(done: bool, text: &str) -> Answer {
    Answer::Progress {
        done,
        text: text.into(),
    }
}

fn script(format: ExportFormat, access: ExportAccess) -> VecDeque<Answer> {
    let disk = CandidateView {
        digest: [9; 32],
        format,
        access,
        alias: "AABB-CCDD".into(),
        line: "AABB-CCDD, 128 MiB at /dev/blk1".into(),
        note: if access == ExportAccess::Check {
            "Dirty."
        } else {
            ""
        }
        .into(),
    };
    let plan = PlanView {
        files: 1,
        kept: 2,
        lost: 1,
        text: if access == ExportAccess::Check {
            "Read-only check. Verified earlier copies: 2. Earlier copies that failed verification: 1. No files written."
        } else {
            "One file to copy."
        }.into(),
        unprotected: format == ExportFormat::Fat32,
        ..PlanView::default()
    };
    VecDeque::from([
        Answer::Candidate(disk),
        Answer::Admitted,
        Answer::Review { token: TOKEN, plan },
        report(false, "Copying..."),
        report(true, "One file verified."),
    ])
}

#[test]
fn public_export_needs_two_fresh_decisions_on_one_tree() {
    let replies = script(ExportFormat::Kura, ExportAccess::Write);
    for (keys, total) in [
        (format!("{PUBLIC}\r"), 1),
        (format!("{PUBLIC}\x1b"), 1),
        (format!("{PUBLIC}{YES}\r"), 3),
        (format!("{PUBLIC}{YES}\x1b"), 3),
        (format!("{PUBLIC}{YES}"), 3),
    ] {
        let (log, screens, result) = play(&keys, replies.clone());
        assert_eq!(log.requests.len(), total);
        assert!(screens.contains("cannot undo") && screens.contains("128 MiB"));
        assert!(result.contains("Cancelled"));
    }
    let (log, frames, result) = play(&format!("{PUBLIC}{YES}{YES}"), replies);
    assert_eq!(log.opened, [Some("/pool/etc".into())]);
    assert!(frames.contains("Copying..."));
    assert!(result.contains("One file verified."));
    assert_eq!(
        log.requests,
        [
            (Ask::Inspect, None),
            (
                Ask::Admit {
                    digest: [9; 32],
                    access: ExportAccess::Write
                },
                None
            ),
            (
                Ask::Select {
                    owner: String::new(),
                    path: String::new(),
                    target: String::new(),
                    best_effort: false,
                    skip_collisions: false,
                    fresh: false,
                },
                None
            ),
            (
                Ask::Run {
                    token: TOKEN,
                    privacy: false
                },
                None
            ),
            (Ask::Poll { token: TOKEN }, None),
        ]
    );
}

#[test]
fn private_fat_needs_space_then_a_separate_affirmative_selection() {
    for ack in [YES, " \r", "  \x1b[B\r", "\x1b[B \r"] {
        let (log, screens, _) = play(
            &format!("{PRIVATE}{YES}{ack}"),
            script(ExportFormat::Fat32, ExportAccess::Write),
        );
        assert_eq!(log.requests.len(), 3);
        assert!(screens.contains("I accept this risk"));
        assert!(!screens.contains("owner_test"));
    }
    for (format, ack, privacy) in [
        (ExportFormat::Kura, "", false),
        (ExportFormat::Fat32, " ", true),
    ] {
        let (log, screens, result) = play(
            &format!("{PRIVATE}{YES}{ack}{YES}"),
            script(format, ExportAccess::Write),
        );
        assert_eq!(log.opened, [None]);
        assert!(!screens.contains("owner_test"));
        assert!(screens.contains("docs/report"));
        assert_eq!(screens.matches("Your account name").count(), 1);
        assert_eq!(screens.contains("I accept this risk"), privacy);
        assert_eq!(
            log.requests[2],
            (
                Ask::Select {
                    owner: "owner_test".into(),
                    path: "docs/report".into(),
                    target: "saved".into(),
                    best_effort: false,
                    skip_collisions: false,
                    fresh: false,
                },
                Some("owner_test".into())
            )
        );
        assert_eq!(
            log.requests[3],
            (
                Ask::Run {
                    token: TOKEN,
                    privacy
                },
                Some("owner_test".into())
            )
        );
        assert_eq!(log.requests[4], (Ask::Poll { token: TOKEN }, None));
        assert!(result.contains("verified"));
    }
}

#[test]
fn dirty_fat_can_check_a_prior_copy_but_never_run() {
    let (log, screens, result) = play(
        &format!("\r/pool/etc\r\rF\r{YES}{YES}"),
        script(ExportFormat::Fat32, ExportAccess::Check),
    );
    assert!(screens.contains("Dirty.") && screens.contains("No files will be copied."));
    assert_eq!(log.requests.len(), 3);
    assert!(matches!(
        log.requests[1].0,
        Ask::Admit {
            access: ExportAccess::Check,
            ..
        }
    ));
    assert!(matches!(
        log.requests[2].0,
        Ask::Select { fresh: false, .. }
    ));
    assert!(result.contains("Verified earlier copies: 2"));
    assert!(result.replace('\n', "").contains("failed verification: 1"));
    assert!(result.contains("No files written."));
}

#[test]
fn escape_sends_cancel_only_once_then_waits_for_a_report() {
    let mut replies = script(ExportFormat::Fat32, ExportAccess::Write);
    replies.pop_back();
    replies.push_back(report(false, "Closing..."));
    replies.push_back(report(true, "Cancelled. One file unfinished."));
    let (log, _, result) = play(&format!("\r/pool/etc\r\rFbS\r{YES}{YES}\x1b\x1b"), replies);
    assert!(matches!(
        log.requests[2].0,
        Ask::Select {
            fresh: true,
            best_effort: true,
            skip_collisions: true,
            ..
        }
    ));
    assert_eq!(log.requests[4].0, Ask::Cancel { token: TOKEN });
    assert_eq!(log.requests[5].0, Ask::Poll { token: TOKEN });
    assert!(result.contains("unfinished"));
}

#[test]
fn an_old_plan_or_damaged_destination_never_starts_a_copy() {
    let mut script = script(ExportFormat::Kura, ExportAccess::Write);
    let Answer::Review { token, mut plan } = script[2].clone() else {
        panic!()
    };
    plan.damaged = true;
    for answer in [
        Answer::Planned(plan.clone()),
        Answer::Review { token, plan },
        Answer::Review {
            token,
            plan: PlanView {
                text: "FAT32".into(),
                unprotected: true,
                ..PlanView::default()
            },
        },
    ] {
        script[2] = answer;
        let (log, _, _) = play(&format!("{PUBLIC}{YES}{YES}"), script.clone());
        assert_eq!(log.requests.len(), 3);
    }
}

#[test]
fn no_retry_or_success_after_a_lost_reply() {
    for n in 0..5 {
        let mut script = script(ExportFormat::Kura, ExportAccess::Write);
        script.truncate(n);
        let (log, _, result) = play(&format!("{PRIVATE}{YES}{YES}"), script);
        assert_eq!(log.requests.len(), n + 1);
        assert!(!result.contains("verified"));
        assert!(!result.contains("owner_test"));
        if n >= 3 {
            assert!(result.contains("unknown"));
        }
    }
}

#[test]
fn a_path_cannot_escape_the_source_or_change_the_target() {
    for input in [
        "\r/etc\r\r\r",
        "\r/pool/\r\r\r",
        "\r/pool/etc/../sys\r\r\r",
        "\r/pool/etc\r../docs\r\r",
        "\r/pool/etc\r/a\r\r",
        "\x1b[B\ruser\r/a\r\r\r",
        "\x1b[B\ruser\r../a\r\r\r",
        "\x1b[B\r\r\r\r\r",
    ] {
        let (log, _, _) = play(input, VecDeque::new());
        assert!(log.opened.is_empty(), "{input:?}");
    }
}

#[test]
fn the_plan_displays_space_and_format_warnings_even_after_scrolling() {
    let mut replies = script(ExportFormat::Fat32, ExportAccess::Write);
    let Answer::Review { plan, .. } = &mut replies[2] else {
        panic!()
    };
    plan.text = "example file\n".repeat(60);
    plan.bytes = 200;
    plan.free = 50;
    let (log, frames, _) = play(&format!("{PUBLIC}{YES}jjjj\r"), replies);
    assert_eq!(log.requests.len(), 3);
    assert!(frames.matches("Insufficient space").count() >= 5);
    assert!(frames.contains("4 GiB minus one byte"));
    assert!(frames.contains("two-second"));
}

#[test]
fn long_report_entries_can_be_scrolled_and_do_not_change_text_direction() {
    let mut replies = script(ExportFormat::Kura, ExportAccess::Write);
    replies.pop_back();
    replies.push_back(report(true, &format!("{}\u{202e}end", "x".repeat(2048))));
    let (_, _, result) = play(&format!("{PUBLIC}{YES}{YES}"), replies);
    assert!(result.lines().all(|l| l.len() < 80));
    assert!(result.replace('\n', "").ends_with("\\u{202e}end"));
}

#[test]
fn disk_confirmation_must_fit_before_an_affirmative_key_can_be_used() {
    let replies = script(ExportFormat::Kura, ExportAccess::Write);
    let Answer::Candidate(disk) = &replies[0] else {
        panic!()
    };
    let mut ui = Ui {
        keys: YES.bytes().collect(),
        screens: Vec::new(),
        size: (40, 9),
    };
    assert!(disk_consent(&mut ui, disk).is_err());
    assert_eq!(ui.keys.len(), YES.len());
    assert!(ui.screens.is_empty());
    ui.size = (40, 25);
    disk_consent(&mut ui, disk).unwrap();
    assert!(ui.screens[0].contains("> Cancel"));
    assert!(ui.screens[0].contains("cleanup"));
}
