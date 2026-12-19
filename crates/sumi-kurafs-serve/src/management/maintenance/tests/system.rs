//! `kura system` (6L-3): every request needs a `kura.maintenance` approval,
//! whoever asks; try, keep and discard through approvals; typed refusals
//! before any box; a record that moved after the box refuses the change.
use super::super::system::refusal_status;
use super::*;
use sumi_kurafs::{InstallRecord, NAMED_SYSTEM, TrialRefusal, TrialState, staged_system_name};
use sumi_proto::{
    BUSY, DAMAGED, EXISTS, NOT_EMPTY, NOT_FOUND, UNSUPPORTED, from_error,
    kura::{SYSTEMS_MAX, SystemRow, SystemTrial},
};

const SYS: [u8; 16] = [0xA1; 16];
const TRY: [u8; 16] = [0xB2; 16];

/// `sys` (the default) and one staged system, committed.
fn systems(default: bool) -> (Fs<Device>, Device, String) {
    let disk = Device {
        disk: Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES))),
        reads: Rc::default(),
        writes: Rc::default(),
    };
    let opts = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(disk.clone(), &opts).unwrap();
    let staged = staged_system_name(&TRY);
    pool.create_volume(NAMED_SYSTEM, SYS, VolumeKind::Sealed, ROOT, NOW)
        .unwrap();
    pool.create_volume(&staged, TRY, VolumeKind::Sealed, ROOT, NOW)
        .unwrap();
    pool.create_volume("home/test", [3; 16], VolumeKind::File, ROOT, NOW)
        .unwrap();
    pool.commit(NOW).unwrap();
    if default {
        pool.set_default_system(SYS).unwrap();
    }
    (Fs::new(pool, [1; 16], || Ok([6; 16])), disk, staged)
}

fn record(fs: &Fs<Device>) -> InstallRecord {
    fs.pool().install_record().unwrap()
}

fn list() -> Request {
    Request::new(Op::Systems)
}

fn try_(fs: &Fs<Device>, name: &str) -> Request {
    change(fs, Op::SystemTry, name, 0)
}

/// The request for `op` on `name`, bound to the current revision.
fn ask(fs: &Fs<Device>, op: Op, name: &str) -> Request {
    if op.changes() {
        change(fs, op, name, 0)
    } else {
        query(op, name)
    }
}

fn rows(page: &Page) -> &[SystemRow] {
    let Row::Systems { systems, more: 0 } = &page.row else {
        panic!("{page:?}")
    };
    systems
}

fn row(name: &str, uuid: [u8; 16], default: bool, trial: SystemTrial) -> SystemRow {
    SystemRow {
        name: name.into(),
        uuid,
        default,
        trial,
        usable: true,
    }
}

/// A change answers the systems after it at the revision it bound: the
/// record is no commit.
fn applied(fs: &mut Fs<Device>, op: Op, name: &str) -> Page {
    let q = &ask(fs, op, name);
    let page = execute(fs, q).unwrap();
    assert_eq!(page.revision, q.revision, "{:?}", q.op);
    assert_eq!(fs.pool().last_commit(), q.revision);
    let mut buf = [0; MAX];
    let n = page.encode(&mut buf).unwrap();
    assert_eq!(Page::decode(&buf[..n]), Ok(page.clone()));
    page
}

#[test]
fn every_system_request_needs_an_approval_whoever_asks() {
    let (mut fs, disk, staged) = systems(true);
    let before = record(&fs);
    let requests = [
        list(),
        try_(&fs, &staged),
        change(&fs, Op::SystemKeep, "", 0),
        change(&fs, Op::SystemDiscard, "", 0),
    ];
    disk.quiet();
    // uid 0 is no one special: no grant, no answer.
    for uid in [0, 1, 55, 1000, u32::MAX] {
        for q in &requests {
            assert_eq!(q.op.action(), "kura.maintenance");
            assert_eq!(
                fs.personal(uid, q, NOW),
                Err(from_error(sumi_abi::Error::AccessDenied)),
                "uid {uid} {:?}",
                q.op
            );
        }
    }
    assert_eq!(disk.io(), (0, 0));
    assert_eq!(record(&fs), before);
    // An approval is single use and bound to its requester.
    let q = try_(&fs, &staged);
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    let stranger = Stamp { uid: 0, ..actor() };
    assert_eq!(
        fs.consume_with(a, &stranger, &q, at(1), None),
        Err(from_error(sumi_abi::Error::AccessDenied))
    );
    assert_eq!(record(&fs), before);
}

#[test]
fn try_keep_and_discard_through_approvals() {
    let (mut fs, disk, staged) = systems(true);
    // The list takes an unsaved pool as it is and writes nothing.
    let home = fs.pool_mut().volume("home/test").unwrap().unwrap();
    fs.pool_mut()
        .create(
            home,
            sumi_kurafs::ROOT_OBJ,
            b"note",
            ObjKind::File,
            ROOT,
            NOW,
        )
        .unwrap();
    assert!(fs.pool().dirty());
    disk.quiet();
    let page = execute(&mut fs, &list()).unwrap();
    assert_eq!(disk.io().1, 0);
    assert_eq!(
        rows(&page),
        [
            row(NAMED_SYSTEM, SYS, true, SystemTrial::None),
            row(&staged, TRY, false, SystemTrial::None),
        ]
    );
    fs.sync(NOW).unwrap();
    // Try: armed in both copies, the default unchanged.
    let page = applied(&mut fs, Op::SystemTry, &staged);
    assert_eq!(rows(&page)[1].trial, SystemTrial::Armed);
    assert_eq!(record(&fs).trial, TrialState::Armed(TRY));
    let reopened = Pool::open(disk.clone(), Mode::ReadOnly).unwrap();
    assert_eq!(reopened.install_record(), Some(record(&fs)));
    // A start consumes it (6L-2b's hook); keep makes it the default.
    fs.pool_mut().consume_trial().unwrap().unwrap();
    let page = applied(&mut fs, Op::SystemKeep, "");
    assert_eq!(
        rows(&page),
        [
            row(&staged, TRY, true, SystemTrial::None),
            row(NAMED_SYSTEM, SYS, false, SystemTrial::None),
        ]
    );
    // Try the old one again, then discard it: the default stays.
    let page = applied(&mut fs, Op::SystemTry, NAMED_SYSTEM);
    assert_eq!(rows(&page)[1].trial, SystemTrial::Armed);
    let page = applied(&mut fs, Op::SystemDiscard, "");
    assert_eq!(
        rows(&page),
        [
            row(&staged, TRY, true, SystemTrial::None),
            row(NAMED_SYSTEM, SYS, false, SystemTrial::None),
        ]
    );
    assert_eq!(record(&fs).trial, TrialState::None);
}

#[test]
fn refusals_are_typed_and_come_before_any_box() {
    let (mut fs, disk, staged) = systems(true);
    let refused = |fs: &mut Fs<Device>, op: Op, name: &str| {
        let before = record(fs);
        let q = ask(fs, op, name);
        let got = fs.prepare(grant(&q), NOW, 0).map(|_| ()).unwrap_err();
        assert_eq!(record(fs), before);
        got
    };
    disk.quiet();
    let missing = format!("system/{}", "c3".repeat(16));
    assert_eq!(refused(&mut fs, Op::SystemTry, &missing), NOT_FOUND);
    assert_eq!(refused(&mut fs, Op::SystemTry, NAMED_SYSTEM), EXISTS);
    assert_eq!(refused(&mut fs, Op::SystemKeep, ""), NOT_FOUND);
    assert_eq!(refused(&mut fs, Op::SystemDiscard, ""), NOT_FOUND);
    assert_eq!(disk.io().1, 0);
    applied(&mut fs, Op::SystemTry, &staged);
    // Armed: a second try waits for a discard; keep waits for a start.
    assert_eq!(refused(&mut fs, Op::SystemTry, &staged), NOT_EMPTY);
    assert_eq!(refused(&mut fs, Op::SystemKeep, ""), NOT_FOUND);
    // Unsaved changes: every change waits for the commit (`BUSY`, asked
    // again by `kura` before any box); the list does not.
    let home = fs.pool_mut().volume("home/test").unwrap().unwrap();
    fs.pool_mut()
        .create(home, sumi_kurafs::ROOT_OBJ, b"n", ObjKind::File, ROOT, NOW)
        .unwrap();
    for (op, name) in [
        (Op::SystemDiscard, ""),
        (Op::SystemKeep, ""),
        (Op::SystemTry, NAMED_SYSTEM),
    ] {
        assert_eq!(refused(&mut fs, op, name), BUSY, "{op:?}");
    }
    assert_eq!(rows(&execute(&mut fs, &list()).unwrap()).len(), 2);
    // A pool with no default must be recreated: nothing can be tried.
    let (mut bare, _, staged) = systems(false);
    assert_eq!(refused(&mut bare, Op::SystemTry, &staged), UNSUPPORTED);
    // A read-only mount refuses every change, and still lists.
    let (fs, disk, staged) = systems(true);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    let denied = from_error(sumi_abi::Error::AccessDenied);
    assert_eq!(refused(&mut ro, Op::SystemTry, &staged), denied);
    assert_eq!(rows(&execute(&mut ro, &list()).unwrap()).len(), 2);
    // Every engine refusal has its own status.
    for (r, want) in [
        (TrialRefusal::NoRecord, UNSUPPORTED),
        (TrialRefusal::NoDefault, UNSUPPORTED),
        (TrialRefusal::Uncommitted, BUSY),
        (TrialRefusal::Stale, BUSY),
        (TrialRefusal::NoSuchSystem(TRY), NOT_FOUND),
        (TrialRefusal::NoTrial, NOT_FOUND),
        (TrialRefusal::NotStarted(TRY), NOT_FOUND),
        (TrialRefusal::Unusable(TRY), DAMAGED),
        (TrialRefusal::IsDefault(SYS), EXISTS),
        (TrialRefusal::AlreadyArmed(TRY), NOT_EMPTY),
    ] {
        assert_eq!(refusal_status(r), want, "{r:?}");
    }
}

#[test]
fn a_record_that_moved_after_the_box_refuses_the_change() {
    let (mut fs, disk, staged) = systems(true);
    let q = try_(&fs, &staged);
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    // The trusted prompt names the system and the default that stays.
    assert_eq!(
        a.preview().0,
        format!("boot {staged} once; default stays {NAMED_SYSTEM}")
    );
    // Another approval arms and discards it in between: same revision,
    // another record.
    applied(&mut fs, Op::SystemTry, &staged);
    applied(&mut fs, Op::SystemDiscard, "");
    let moved = record(&fs);
    disk.quiet();
    assert_eq!(fs.consume_with(a, &actor(), &q, at(1), None), Err(BUSY));
    assert_eq!(disk.io().1, 0);
    assert_eq!(record(&fs), moved);
}

/// The programs privd names in the box: the `kura` command, and a session
/// (`session N`, any 32-bit N).
const PROGRAMS: [&str; 3] = ["kura", "session 2", "session 4294967295"];

/// The trusted prompt for `q`, checked as privd checks it before any box
/// (`privd::box_shows`: `<program> wants to <action>` must fit the admin
/// box's three rows, `sumi_style::admin_box::fits`).
fn prompt(fs: &mut Fs<Device>, q: &Request) -> String {
    let text = fs.prepare(grant(q), NOW, 0).unwrap().preview().0;
    for program in PROGRAMS {
        let line = format!("{program} wants to {text}");
        assert!(sumi_style::admin_box::fits(&line), "{line}");
    }
    text
}

/// Sealed systems `a`, `b` and `c` named `names`, and a file volume; `a` is
/// the default.
fn named(names: [&str; 3]) -> (Fs<Device>, Device, [[u8; 16]; 3]) {
    let disk = Device {
        disk: Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES))),
        reads: Rc::default(),
        writes: Rc::default(),
    };
    let opts = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut pool = Pool::format(disk.clone(), &opts).unwrap();
    let uuids = [SYS, TRY, [0xC3; 16]];
    for (name, uuid) in names.into_iter().zip(uuids) {
        pool.create_volume(name, uuid, VolumeKind::Sealed, ROOT, NOW)
            .unwrap();
    }
    pool.create_volume("home/test", [3; 16], VolumeKind::File, ROOT, NOW)
        .unwrap();
    pool.commit(NOW).unwrap();
    pool.set_default_system(SYS).unwrap();
    (Fs::new(pool, [1; 16], || Ok([6; 16])), disk, uuids)
}

/// The second update, the normal case: the default is itself a staged
/// system (`system/` and 32 hex digits, one unbreakable 39-character word)
/// and so is the subject. Every prompt fits for every program, and names
/// the right subject, the default and whether the trial started.
#[test]
fn every_prompt_fits_privds_box_with_staged_names() {
    let [a, b, c] = [SYS, TRY, [0xC3; 16]].map(|u| staged_system_name(&u));
    let (mut fs, _, _) = named([&a, &b, &c]);
    let text = prompt(&mut fs, &list());
    assert!(text.starts_with("Kura "), "{text}");
    // The list's revision at its widest.
    let widest = text.replace(&fs.pool().last_commit().to_string(), &u64::MAX.to_string());
    for program in PROGRAMS {
        assert!(sumi_style::admin_box::fits(&format!(
            "{program} wants to {widest}"
        )));
    }
    let q = try_(&fs, &c);
    assert_eq!(
        prompt(&mut fs, &q),
        format!("boot {c} once; default stays {a}")
    );
    applied(&mut fs, Op::SystemTry, &b);
    let q = change(&fs, Op::SystemDiscard, "", 0);
    assert_eq!(
        prompt(&mut fs, &q),
        format!("discard the armed trial {b}; default stays {a}")
    );
    fs.pool_mut().consume_trial().unwrap().unwrap();
    let q = change(&fs, Op::SystemDiscard, "", 0);
    assert_eq!(
        prompt(&mut fs, &q),
        format!("discard the started trial {b}; default stays {a}")
    );
    let q = change(&fs, Op::SystemKeep, "", 0);
    assert_eq!(
        prompt(&mut fs, &q),
        format!("make trial {b} the default; {a} is kept")
    );
    // After keep, the old default is the one tried again: the names swap.
    applied(&mut fs, Op::SystemKeep, "");
    applied(&mut fs, Op::SystemTry, &a);
    let q = change(&fs, Op::SystemDiscard, "", 0);
    assert_eq!(
        prompt(&mut fs, &q),
        format!("discard the armed trial {a}; default stays {b}")
    );
}

/// A name longer than a staged one (the pool allows 64 bytes) is shown as
/// the system's uuid, so the prompt still fits; a name the row cannot carry
/// (`.` and `..` are volume components to the pool, not to a request) is
/// listed empty, and neither the list nor a change after it fails.
#[test]
fn long_and_uncarried_names_never_break_a_prompt_or_a_list() {
    let long = format!("system/{}", "x".repeat(57));
    assert_eq!(long.len(), 64);
    let b = staged_system_name(&TRY);
    let (mut fs, _, _) = named([&long, &b, "system/.."]);
    let q = try_(&fs, &b);
    assert_eq!(
        prompt(&mut fs, &q),
        format!("boot {b} once; default stays {}", "a1".repeat(16))
    );
    let page = execute(&mut fs, &list()).unwrap();
    let names: Vec<&str> = rows(&page).iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, [long.as_str(), "", b.as_str()]);
    assert!(rows(&page).iter().all(|r| r.usable));
    let page = applied(&mut fs, Op::SystemTry, &b);
    assert_eq!(rows(&page)[1].trial, SystemTrial::Armed);
    assert_eq!(rows(&page)[2].name, "");
}

/// More systems than a row lists: the default and the trial first, then by
/// name, at most `SYSTEMS_MAX` (8), and the count of the rest.
#[test]
fn a_full_list_names_eight_and_counts_the_rest() {
    assert_eq!(SYSTEMS_MAX, 8);
    let (mut fs, _, staged) = systems(true);
    let extra: Vec<[u8; 16]> = (0..10u8).map(|i| [0x10 + i; 16]).collect();
    for uuid in &extra {
        fs.pool_mut()
            .create_volume(
                &staged_system_name(uuid),
                *uuid,
                VolumeKind::Sealed,
                ROOT,
                NOW,
            )
            .unwrap();
    }
    fs.sync(NOW).unwrap();
    applied(&mut fs, Op::SystemTry, &staged);
    let page = execute(&mut fs, &list()).unwrap();
    let Row::Systems { systems, more } = &page.row else {
        panic!("{page:?}")
    };
    // 12 systems: sys (default), the trial, then 6 of the 10 by name.
    assert_eq!((systems.len(), *more), (8, 4));
    assert!(systems[0].default && systems[0].name == NAMED_SYSTEM);
    assert_eq!(systems[1].trial, SystemTrial::Armed);
    let rest: Vec<String> = extra[..6].iter().map(staged_system_name).collect();
    let shown: Vec<String> = systems[2..].iter().map(|r| r.name.clone()).collect();
    assert_eq!(shown, rest);
    let mut buf = [0; MAX];
    let n = page.encode(&mut buf).unwrap();
    assert_eq!(Page::decode(&buf[..n]), Ok(page.clone()));
}

/// A change approved on a clean pool waits for the commit if the pool took
/// unsaved changes after the box: `BUSY`, nothing written.
#[test]
fn a_change_approved_before_unsaved_changes_waits_for_the_commit() {
    let (mut fs, disk, staged) = systems(true);
    applied(&mut fs, Op::SystemTry, &staged);
    fs.pool_mut().consume_trial().unwrap().unwrap();
    let home = fs.pool_mut().volume("home/test").unwrap().unwrap();
    for (i, op) in [Op::SystemKeep, Op::SystemDiscard].into_iter().enumerate() {
        let q = change(&fs, op, "", 0);
        let a = fs.prepare(grant(&q), NOW, 0).unwrap();
        let name = [b'n', b'0' + i as u8];
        fs.pool_mut()
            .create(home, sumi_kurafs::ROOT_OBJ, &name, ObjKind::File, ROOT, NOW)
            .unwrap();
        let before = record(&fs);
        disk.quiet();
        assert_eq!(
            fs.consume_with(a, &actor(), &q, at(1), None),
            Err(BUSY),
            "{op:?}"
        );
        assert_eq!(disk.io().1, 0);
        assert_eq!(record(&fs), before);
        fs.sync(NOW).unwrap();
    }
    assert_eq!(record(&fs).trial, TrialState::Consumed(TRY));
}
