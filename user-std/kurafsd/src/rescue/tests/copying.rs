//! Exercise the real read-only tree handler and both destinations.
use super::*;
use crate::export::tests::{Bay, bay, counts, kura_bay, opener};
use rescue::{ExportAccess, ExportAnswer as Answer, ExportAsk as Ask};
use std::time::{Duration, Instant};

type Server = Served<RescueDisk<NoWrites>>;

fn ready(disk: &Bay) -> Server {
    let mut s = served().with_export(opener(disk));
    for id in [6, 7] {
        s.open(&args(Some(1), id, "", dir::DIRECTORY, Some(&ASKER)))
            .unwrap();
    }
    s
}

fn admit(s: &mut Server, access: ExportAccess) {
    let Ok(Answer::Candidate(v)) = export_ask(s, 6, &Ask::Inspect) else {
        panic!("no disk")
    };
    assert_eq!(v.access, access);
    assert_eq!(
        export_ask(
            s,
            6,
            &Ask::Admit {
                digest: v.digest,
                access
            }
        ),
        Ok(Answer::Admitted)
    );
}

fn select(fresh: bool) -> Ask {
    Ask::Select {
        owner: String::new(),
        path: String::new(),
        target: "saved".into(),
        fresh,
        best_effort: false,
        skip_collisions: false,
    }
}

fn review(s: &mut Server, fresh: bool) -> ([u8; 16], rescue::PlanView) {
    match export_ask(s, 6, &select(fresh)) {
        Ok(Answer::Review { token, plan }) => (token, plan),
        other => panic!("missing plan: {other:?}"),
    }
}

fn copy(s: &mut Server, token: [u8; 16]) -> String {
    let started = export_ask(
        s,
        6,
        &Ask::Run {
            token,
            privacy: false,
        },
    );
    assert!(
        matches!(started, Ok(Answer::Progress { .. })),
        "{started:?}"
    );
    assert!(!matches!(
        export_ask(
            s,
            6,
            &Ask::Run {
                token,
                privacy: false
            }
        ),
        Ok(Answer::Progress { .. })
    ));
    let until = Instant::now() + Duration::from_secs(12);
    loop {
        match export_ask(s, 6, &Ask::Poll { token }) {
            Ok(Answer::Progress { done: true, text }) => return text,
            Ok(Answer::Progress { done: false, .. }) => assert!(Instant::now() < until),
            bad => panic!("bad progress: {bad:?}"),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_exact_review_runs_once_and_a_fresh_copy_preserves_the_original() {
    for disk in [bay(89), kura_bay()] {
        let mut s = ready(&disk);
        let mut last = None;
        for fresh in [false, false, true] {
            admit(&mut s, ExportAccess::Write);
            let before = counts(&disk).0;
            let (token, p) = review(&mut s, fresh);
            if let Some(old) = last {
                assert_ne!(token, old);
                assert!(!matches!(
                    export_ask(
                        &mut s,
                        6,
                        &Ask::Run {
                            token: old,
                            privacy: false
                        }
                    ),
                    Ok(Answer::Progress { .. })
                ));
            }
            assert_eq!(p.kept, u64::from(last.is_some() && !fresh), "{p:?}");
            assert_eq!(p.renamed, u64::from(fresh));
            assert!(!matches!(
                export_ask(
                    &mut s,
                    7,
                    &Ask::Run {
                        token,
                        privacy: false
                    }
                ),
                Ok(Answer::Progress { .. })
            ));
            assert!(!matches!(
                export_ask(
                    &mut s,
                    6,
                    &Ask::Run {
                        token,
                        privacy: true
                    }
                ),
                Ok(Answer::Progress { .. })
            ));
            assert_eq!(counts(&disk).0, before);
            let text = copy(&mut s, token);
            assert!(
                text.contains("motd") && text.contains("Verified: 1"),
                "{text}"
            );
            assert_eq!(export_ask(&mut s, 6, &Ask::End), Ok(Answer::Ended));
            assert!(!s.export().unwrap().busy());
            last = Some(token);
        }
        assert_eq!(s.source_refusals()(), 0);
    }
}

/// Check-only admission must never upgrade to a writer, even if a
/// caller asks to start fresh or returns the token in a Run message.
#[test]
fn dirty_fat_can_only_check_a_matching_copy() {
    use crate::export::tests::{dirty, opens};
    let disk = bay(12);
    let mut s = ready(&disk);
    admit(&mut s, ExportAccess::Write);
    let (token, _) = review(&mut s, false);
    assert!(copy(&mut s, token).contains("Verified: 1"));
    export_ask(&mut s, 6, &Ask::End).unwrap();
    let before = counts(&disk).0;
    let first = opens(&disk).len();
    dirty(&disk, false);
    admit(&mut s, ExportAccess::Check);
    let (token, p) = review(&mut s, true);
    assert_eq!((p.kept, p.lost), (1, 0), "{p:?}");
    assert!(p.text.contains("Read-only"), "{p:?}");
    assert!(!s.export().unwrap().busy());
    assert!(matches!(
        export_ask(
            &mut s,
            6,
            &Ask::Run {
                token,
                privacy: false
            }
        ),
        Ok(Answer::Refused { .. })
    ));
    assert!(opens(&disk)[first..].iter().all(|(flags, _)| *flags == 0));
    assert_eq!(counts(&disk).0, before);
    assert_eq!(s.source_refusals()(), 0);

    let disk = bay(14);
    dirty(&disk, true);
    let mut s = ready(&disk);
    assert!(matches!(
        export_ask(&mut s, 6, &Ask::Inspect),
        Ok(Answer::Refused { .. })
    ));
    assert_eq!(counts(&disk).0, 0);
}

#[test]
fn admission_and_review_expire_and_a_transferred_handle_cannot_copy() {
    let disk = bay(15);
    let mut s = ready(&disk);
    admit(&mut s, ExportAccess::Write);
    s.expire(s.deadline().unwrap());
    assert_eq!(s.private_target(6), None);
    assert!(matches!(
        export_ask(&mut s, 6, &select(false)),
        Ok(Answer::Refused { .. })
    ));
    admit(&mut s, ExportAccess::Write);
    let (token, _) = review(&mut s, false);
    let run = Ask::Run {
        token,
        privacy: false,
    };
    let m = msg(|b| run.encode(b));
    let stranger = Stamp {
        pid: ASKER.pid + 1,
        ..ASKER
    };
    let reply = s
        .request(6, &Header::decode(&m).unwrap(), &m, 0, asker(&stranger))
        .unwrap();
    assert_eq!(status_of(&reply), denied());
    s.expire(s.deadline().unwrap());
    assert!(matches!(
        export_ask(&mut s, 6, &run),
        Ok(Answer::Refused { .. })
    ));
    assert_eq!(counts(&disk).0, 0);
    assert!(!s.export().unwrap().busy());
}

#[test]
fn a_running_copy_stays_with_its_connection_until_cancel_close_or_expiry() {
    for close in [false, true] {
        let disk = bay(16);
        let mut s = ready(&disk);
        admit(&mut s, ExportAccess::Write);
        let (token, _) = review(&mut s, false);
        assert!(matches!(
            export_ask(
                &mut s,
                6,
                &Ask::Run {
                    token,
                    privacy: false
                }
            ),
            Ok(Answer::Progress { .. })
        ));
        assert!(matches!(
            export_ask(&mut s, 7, &Ask::Cancel { token }),
            Ok(Answer::Refused { .. })
        ));
        if close {
            s.closed(6);
        } else {
            assert!(matches!(
                export_ask(&mut s, 6, &Ask::Cancel { token }),
                Ok(Answer::Progress { .. })
            ));
            s.expire(s.deadline().unwrap());
            assert!(matches!(
                export_ask(&mut s, 6, &Ask::Poll { token }),
                Ok(Answer::Refused { .. })
            ));
        }
        // Both exit paths join the worker. Reopening must be safe even
        // when Cancel raced with a completed batch.
        assert!(!s.export().unwrap().busy());
        assert_eq!(s.source_refusals()(), 0);
        let mut next = ready(&disk);
        admit(&mut next, ExportAccess::Write);
        let (token, _) = review(&mut next, false);
        assert!(copy(&mut next, token).contains("Verified: 1"));
        assert_eq!(next.source_refusals()(), 0);
    }
}

#[test]
fn a_closed_resume_does_not_claim_a_disk_removed_after_review() {
    for disk in [bay(17), kura_bay()] {
        let mut s = ready(&disk);
        admit(&mut s, ExportAccess::Write);
        let (token, _) = review(&mut s, false);
        assert!(copy(&mut s, token).contains("Verified: 1"));
        export_ask(&mut s, 6, &Ask::End).unwrap();
        admit(&mut s, ExportAccess::Write);
        let (token, p) = review(&mut s, false);
        assert_eq!((p.kept, p.files), (1, 0));
        let before = counts(&disk).0;
        crate::export::tests::remove_disk(&disk);
        let outcome = copy(&mut s, token);
        assert!(
            outcome.contains("Verified: 0") && !outcome.contains("Copy finished."),
            "{outcome}"
        );
        assert_eq!(counts(&disk).0, before);
        assert_eq!(s.source_refusals()(), 0);
    }
}
