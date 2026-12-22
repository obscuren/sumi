//! Host integration of private selection, reauthorization and copying.
//! Inject only the password verifier's verdict. Account parsing and the
//! password check have separate account-check and accountd tests.

use super::*;
use crate::export::tests::{Bay, bay, counts, kura_bay, opener};
use authority::{Authority, Principal};
use rescue::{ExportAccess, ExportAnswer as Answer, ExportAsk as Ask};
use std::time::{Duration, Instant};
use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};

type Server = Served<RescueDisk<NoWrites>>;
const CONSOLE: Stamp = Stamp {
    uid: RESCUE_UID,
    gid: RESCUE_GID,
    ..ASKER
};
const CONN: u64 = 6;

fn selection(login: &str, path: &str) -> Ask {
    Ask::Select {
        owner: login.into(),
        path: path.into(),
        target: "saved".into(),
        best_effort: false,
        skip_collisions: false,
        fresh: false,
    }
}

fn call(s: &mut Server, ask: &Ask) -> Result<Answer, Status> {
    let m = msg(|b| ask.encode(b));
    let reply = s
        .request(CONN, &Header::decode(&m).unwrap(), &m, 0, asker(&CONSOLE))
        .unwrap();
    match status_of(&reply) {
        OK => Ok(Answer::decode(&reply).unwrap()),
        status => Err(status),
    }
}

fn admitted(disk: &Bay) -> Server {
    let mut s = etc_with(0o755, |p, _| {
        let home = p
            .create_volume(
                "home/amy",
                [8; 16],
                VolumeKind::File,
                sumi_kurafs::Owner {
                    gid: 3000,
                    ..owner(1000, 0o700)
                },
                NOW,
            )
            .unwrap();
        let f = p
            .create(
                home,
                ROOT_OBJ,
                b"notes",
                ObjKind::File,
                owner(1000, 0o600),
                NOW,
            )
            .unwrap();
        p.write(home, f, 0, b"private", NOW).unwrap();
        p.create(
            home,
            ROOT_OBJ,
            b"foreign",
            ObjKind::File,
            owner(1001, 0o600),
            NOW,
        )
        .unwrap();
        p.commit(NOW).unwrap();
        p.mark_provisioned().unwrap();
    })
    .with_export(opener(disk));
    s.open(&args(Some(1), CONN, "", dir::DIRECTORY, Some(&CONSOLE)))
        .unwrap();
    s.authority = Authority::connected();
    let Ok(Answer::Candidate(d)) = call(&mut s, &Ask::Inspect) else {
        panic!("no export disk")
    };
    assert_eq!(
        call(
            &mut s,
            &Ask::Admit {
                digest: d.digest,
                access: ExportAccess::Write
            }
        ),
        Ok(Answer::Admitted)
    );
    s
}

/// Simulate BeginRead followed by the same request on the original
/// connection. Every operation must spend a fresh owner decision.
fn approved(s: &mut Server, ask: &Ask) -> Option<Answer> {
    let caller = asker(&CONSOLE);
    let mut m = msg(|b| ask.encode(b));
    set_txid(&mut m, 0).unwrap();
    let (action, _) = s.question(CONN, &m)?;
    s.prompt(CONN, caller, action, 31, 0)?;
    set_txid(&mut m, 77).unwrap();
    let (action, personal) = s.question(CONN, &m)?;
    let (request, challenge) = s.resume(CONN, caller, action)?;
    let login = personal?.name;
    assert_eq!(login, "amy");
    let proof = s.verified_home(&login, 1000)?;
    assert!(
        s.authority
            .verified(caller.clock, challenge, Some((request, proof)))
    );
    let answer = s.personal_answer(CONN, caller, request, proof, &m);
    assert!(
        s.personal_answer(CONN, caller, request, proof, &m)
            .is_none()
    );
    answer
}

#[test]
fn owner_begin_never_looks_up_a_name_and_a_maintenance_verdict_cannot_select() {
    let disk = bay(12);
    let mut s = admitted(&disk);
    for login in ["missing", "amy"] {
        let ask = selection(login, "");
        assert_eq!(call(&mut s, &ask), Err(denied()));
        let m = msg(|b| ask.encode(b));
        let (action, _) = s.question(CONN, &m).unwrap();
        let caller = asker(&CONSOLE);
        s.prompt(CONN, caller, action, 31, 0).unwrap();
        let (req, c) = s.resume(CONN, caller, action).unwrap();
        let admin = Principal::Administrator { uid: 1000 };
        assert!(!s.authority.verified(caller.clock, c, Some((req, admin))));
        assert!(s.personal_answer(CONN, caller, req, admin, &m).is_none());
    }
    assert!(s.verified_home("amy", 1001).is_none());
    assert!(approved(&mut s, &selection("amy", "foreign")).is_none());
    assert_eq!(counts(&disk).0, 0);
    assert_eq!(s.source_refusals()(), 0);
}

#[test]
fn a_private_review_needs_the_owner_again_and_exact_fat_consent() {
    for (disk, privacy) in [(bay(13), true), (kura_bay(), false)] {
        let mut s = admitted(&disk);
        let before = counts(&disk).0;
        let review = approved(&mut s, &selection("amy", ""));
        let Some(Answer::Review { token, plan }) = review else {
            panic!("missing review {review:?}");
        };
        assert_eq!(
            (plan.files, plan.private, plan.unprotected),
            (1, 1, privacy)
        );
        assert!(!plan.text.contains("foreign"));
        let run = Ask::Run { token, privacy };
        assert!(!matches!(call(&mut s, &run), Ok(Answer::Progress { .. })));
        assert!(
            approved(
                &mut s,
                &Ask::Run {
                    token,
                    privacy: !privacy
                }
            )
            .is_none()
        );
        assert_eq!(counts(&disk).0, before);
        let start = approved(&mut s, &run);
        assert!(matches!(start, Some(Answer::Progress { .. })), "{start:?}");
        assert!(approved(&mut s, &run).is_none());
        let until = Instant::now() + Duration::from_secs(12);
        loop {
            match call(&mut s, &Ask::Poll { token }) {
                Ok(Answer::Progress { done: true, text }) => {
                    assert!(
                        text.contains("notes") && text.contains("Verified: 1"),
                        "{text}"
                    );
                    assert!(!text.contains("foreign"));
                    break;
                }
                Ok(Answer::Progress { done: false, .. }) => assert!(Instant::now() < until),
                bad => panic!("bad progress: {bad:?}"),
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(call(&mut s, &Ask::End), Ok(Answer::Ended));
        if !privacy {
            let mut p = crate::export::tests::read_kura(&disk);
            let v = p.volume("export").unwrap().unwrap();
            let saved = p.lookup(v, ROOT_OBJ, b"saved").unwrap().unwrap();
            let listing = p.read_dir(v, saved, 0, 10).unwrap();
            let job = listing
                .entries
                .iter()
                .find(|e| e.kind == ObjKind::Dir)
                .unwrap()
                .obj;
            let records = p.read_dir(v, job, 0, 10).unwrap();
            let record = records
                .entries
                .iter()
                .find(|e| e.name.ends_with(b".REC"))
                .unwrap()
                .obj;
            for (obj, mode) in [(saved, 0o700), (job, 0o700), (record, 0o600)] {
                let stat = p.stat(v, obj).unwrap();
                assert_eq!((stat.uid, stat.gid, stat.mode), (1000, 3000, mode));
            }
        }
        assert_eq!(s.source_refusals()(), 0);
    }
}
