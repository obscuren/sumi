//! `kura system` (6L-3): the command lines, how a run ends, and the lines it prints.
use super::super::maintenance::{Failure, Route, run};
use super::super::{Command, KURA, parse as parse_line};
use super::*;
use sumi_proto::{
    BAD_MESSAGE, Status,
    kura::{Page, Row},
};

const HEX: &str = "b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2";

fn line(s: &str) -> Option<Request> {
    let a = KURA.parse(s.split_whitespace().map(str::to_string)).ok()?;
    match parse_line(&a)? {
        Command::Manage(q) => Some(q),
        _ => None,
    }
}

#[test]
fn system_commands_have_exact_scope() {
    let staged = format!("system/{HEX}");
    for (s, op, volume) in [
        ("system list", Op::Systems, String::new()),
        ("system try sys", Op::SystemTry, "sys".into()),
        (
            &format!("system try {staged}"),
            Op::SystemTry,
            staged.clone(),
        ),
        // The uuid alone, in either case, names the staged system.
        (&format!("system try {HEX}"), Op::SystemTry, staged.clone()),
        (
            &format!("system try {}", HEX.to_uppercase()),
            Op::SystemTry,
            staged.clone(),
        ),
        ("system keep", Op::SystemKeep, String::new()),
        ("system discard", Op::SystemDiscard, String::new()),
    ] {
        let q = line(s).unwrap_or_else(|| panic!("{s}"));
        assert_eq!((q.op, q.volume.as_str()), (op, volume.as_str()), "{s}");
        assert!(q.op.maintenance() && q.op.system());
        assert_eq!(q.op.action(), "kura.maintenance");
        // Bound only when it runs.
        assert_eq!((q.revision, q.nonce, q.value), (0, 0, 0), "{s}");
    }
    for bad in [
        "system",
        "system list all",
        "system lists",
        "system try",
        "system try usr",
        "system try home/me",
        "system try data/x",
        "system try system/",
        &format!("system try system/{}", HEX.to_uppercase()),
        &format!("system try {}", &HEX[1..]),
        &format!("system try {HEX}0"),
        &format!("system try sys {HEX}"),
        "system keep now",
        "system keep sys",
        "system discard sys",
        "system promote",
        "system list --details",
        "system list --list",
        "system keep -f",
        "system try sys --force",
        "systems list",
    ] {
        assert!(line(bad).is_none(), "{bad}");
    }
    let help = KURA.help();
    for row in [
        "system list",
        "system try SYSTEM",
        "system keep",
        "system discard",
    ] {
        assert!(help.contains(row), "{row}");
    }
}

fn page(revision: u64, row: Row) -> Page {
    Page {
        revision,
        next: 0,
        row,
    }
}

fn systems(trial: SystemTrial) -> Row {
    Row::Systems {
        systems: vec![
            SystemRow {
                name: "sys".into(),
                uuid: [0xa1; 16],
                default: true,
                trial: SystemTrial::None,
                usable: true,
                check: SystemCheck::NotChecked,
            },
            SystemRow {
                name: format!("system/{HEX}"),
                uuid: [0xb2; 16],
                default: false,
                trial,
                usable: true,
                check: SystemCheck::Compatible,
            },
        ],
        more: 0,
    }
}

/// Run `q` against a server that binds revision 17 and answers `reply`.
fn ends(q: &Request, reply: Result<Page, Failure>) -> Result<Row, Failure> {
    run(
        q.clone(),
        || Ok(5),
        || panic!("nothing to wait for"),
        |route, sent| match route {
            Route::Revision => Ok(page(17, Row::End)),
            Route::Approval => {
                assert_eq!(sent.revision, if q.op.changes() { 17 } else { 0 });
                reply.clone()
            }
            Route::Poll => panic!("no polls"),
        },
    )
}

#[test]
fn a_system_change_ends_at_the_revision_it_bound_with_the_systems() {
    let armed = systems(SystemTrial::Armed);
    let tried = line("system try sys").unwrap();
    assert_eq!(ends(&tried, Ok(page(17, armed.clone()))), Ok(armed.clone()));
    // The record is no commit: a later or earlier revision is not its answer.
    for revision in [16, 18] {
        assert_eq!(
            ends(&tried, Ok(page(revision, armed.clone()))),
            Err(Failure::Failed(BAD_MESSAGE))
        );
    }
    // Only the systems row ends a `kura system` request.
    for row in [
        Row::Applied {
            id: [1; 16],
            commit: 18,
        },
        Row::Report {
            poll: 0,
            text: "done".into(),
        },
        Row::End,
    ] {
        let revision = if matches!(row, Row::Applied { .. }) {
            18
        } else {
            17
        };
        for q in [
            line("system list").unwrap(),
            tried.clone(),
            line("system keep").unwrap(),
        ] {
            assert_eq!(
                ends(&q, Ok(page(revision, row.clone()))),
                Err(Failure::Failed(BAD_MESSAGE)),
                "{:?} {row:?}",
                q.op
            );
        }
    }
    // The list binds nothing and takes the systems at any revision.
    let list = line("system list").unwrap();
    assert_eq!(ends(&list, Ok(page(23, armed.clone()))), Ok(armed));
}

fn explained(q: &Request, f: Failure) -> String {
    f.explain(q).unwrap_or_else(|| panic!("{:?} {f:?}", q.op))
}

#[test]
fn each_refusal_says_what_to_do() {
    let denied: Status = from_error(sumi_abi::Error::AccessDenied);
    for (s, status, words) in [
        ("system try sys", NOT_FOUND, "There is no system sys"),
        ("system try sys", EXISTS, "sys is already the default"),
        ("system try sys", NOT_EMPTY, "Run kura system discard first"),
        ("system try sys", DAMAGED, "sys cannot be tried"),
        (
            "system try sys",
            DAMAGED,
            "or its system manifest cannot be read (kura system list says which)",
        ),
        (
            "system keep",
            DAMAGED,
            "or its system manifest cannot be read (kura system list says which)",
        ),
        (
            "system try sys",
            INCOMPATIBLE,
            "sys was not made for this system, so it cannot be tried. kura system list says why",
        ),
        (
            "system keep",
            INCOMPATIBLE,
            "cannot become the default. kura system list says why; kura system discard drops it",
        ),
        (
            "system try sys",
            UNSUPPORTED,
            "no installation record or names no default",
        ),
        ("system keep", NOT_FOUND, "no started trial to keep"),
        ("system keep", DAMAGED, "kura system discard drops it"),
        (
            "system keep",
            UNSUPPORTED,
            "no installation record or names no default",
        ),
        ("system discard", NOT_FOUND, "no trial to discard"),
        ("system list", denied, "kura.maintenance"),
        ("system keep", denied, "read-only"),
    ] {
        let q = line(s).unwrap();
        for f in [Failure::Unprepared(status), Failure::Failed(status)] {
            let text = explained(&q, f);
            assert!(text.contains(words), "{s}: {text}");
        }
    }
    // A record that moved after the box changed nothing; before the box the
    // generic line says nothing was asked.
    let keep = line("system keep").unwrap();
    assert!(explained(&keep, Failure::Failed(BUSY)).contains("changed after the approval"));
    assert!(explained(&keep, Failure::Unprepared(BUSY)).contains("nothing was asked"));
    assert!(explained(&line("system list").unwrap(), Failure::Failed(BUSY)).contains("busy"));
}

#[test]
fn the_list_and_the_done_lines_are_plain() {
    let Row::Systems { systems: rows, .. } = systems(SystemTrial::Consumed) else {
        unreachable!()
    };
    let out = lines(&rows, 0);
    assert_eq!(out.len(), 2);
    assert!(
        out[0].starts_with("sys ") && out[0].ends_with("  default"),
        "{}",
        out[0]
    );
    assert!(out[0].contains(&"a1".repeat(16)));
    assert!(
        out[1].contains("trial, started: keep or discard it"),
        "{}",
        out[1]
    );
    let mut more = rows.clone();
    more[1].trial = SystemTrial::Armed;
    more[1].usable = false;
    more.push(SystemRow {
        name: String::new(),
        uuid: [0xc3; 16],
        default: false,
        trial: SystemTrial::None,
        usable: false,
        check: SystemCheck::NotChecked,
    });
    let out = lines(&more, 4);
    assert!(
        out[1].contains("armed for the next start that consumes trials; not usable"),
        "{}",
        out[1]
    );
    // An empty name on a row that is neither the default nor the trial is a volume whose name
    // the row could not carry (6L-3 ruling 12), usable or not.
    assert!(out[2].starts_with("(name not shown)"), "{}", out[2]);
    assert_eq!(out[3], "and 4 more not shown");
    more[2].usable = true;
    assert!(lines(&more, 4)[2].starts_with("(name not shown)"));
    // An unusable pointer (here the armed trial) with no name: no live volume, or a name
    // not carried; the row cannot tell which.
    more[1].name = String::new();
    assert!(
        lines(&more, 4)[1].starts_with("(no volume, or name not shown)"),
        "{}",
        lines(&more, 4)[1]
    );
    more[1].usable = true;
    assert!(lines(&more, 4)[1].starts_with("(name not shown)"));
    let mut retained = rows.clone();
    retained[1].trial = SystemTrial::None;
    assert!(lines(&retained, 0)[1].ends_with("  retained"));
    assert_eq!(lines(&[], 0), ["No sealed systems."]);
    // 6L-3b: a system the check refuses says why; a started one is only
    // discarded; a compatible or unchecked one says nothing of it.
    assert!(
        !lines(&rows, 0)
            .concat()
            .contains("not made for this system")
    );
    // A system the check refuses: "not made for this system", or "damaged" when its manifest
    // cannot be read; a started trial "cannot be kept", any other "cannot be tried".
    for (check, why) in [
        (
            SystemCheck::NoManifest,
            "no system manifest (sealed before KuraFS 6L-3b)",
        ),
        (SystemCheck::Unreadable, "manifest cannot be read"),
        (SystemCheck::Malformed, "not one this system understands"),
        (SystemCheck::Arch, "built for another architecture"),
        (SystemCheck::Format, "built for another pool format"),
        (
            SystemCheck::UnknownFeatures,
            "uses pool features this system cannot read",
        ),
        (
            SystemCheck::Data,
            "the stored accounts or service data may be incompatible",
        ),
        (
            SystemCheck::MissingFeatures,
            "cannot read features this pool carries",
        ),
    ] {
        let what = if check == SystemCheck::Unreadable {
            "damaged"
        } else {
            "not made for this system"
        };
        let mut refused = retained.clone();
        refused[1].check = check;
        let out = lines(&refused, 0);
        assert!(
            out[1].ends_with(&format!(
                "retained; {what}, cannot be tried: {}",
                refused_because(check).unwrap()
            )),
            "{}",
            out[1]
        );
        assert!(out[1].contains(why), "{}", out[1]);
        let mut started = rows.clone();
        started[1].check = check;
        let out = lines(&started, 0);
        assert!(
            out[1].contains(&format!(
                "trial, started: discard it; {what}, cannot be kept: "
            )),
            "{}",
            out[1]
        );
        assert!(!out[1].contains("keep"), "{}", out[1]);
        assert!(!out[1].contains("cannot be tried"), "{}", out[1]);
        let mut armed = rows.clone();
        armed[1].trial = SystemTrial::Armed;
        armed[1].check = check;
        assert!(lines(&armed, 0)[1].contains(&format!("{what}, cannot be tried: ")));
    }
    assert!(
        refused_because(SystemCheck::Unreadable)
            .unwrap()
            .contains("a repair may clear")
    );
    assert_eq!(refused_because(SystemCheck::Compatible), None);
    assert_eq!(refused_because(SystemCheck::NotChecked), None);
    let tried = done(&line("system try sys").unwrap());
    assert!(tried.contains("kura system keep"));
    assert!(tried.contains("start once, at the next boot"), "{tried}");
    assert!(!tried.contains("not built"), "{tried}");
    assert!(done(&line("system keep").unwrap()).contains("now the default"));
    assert!(done(&line("system discard").unwrap()).contains("default system stays"));
}
