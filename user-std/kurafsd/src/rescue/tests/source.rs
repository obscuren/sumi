//! Exercise the two real authority challenges and one-shot transition.
//! Only the verifier verdict is injected. The proposal mount panics on
//! writes. A separate fake driver owns the media at publication time.
use super::*;
use actions::{Confirmed, Step};
use authority::{Authority, Principal};
use rescue::{ActionAsk, ActionReply, Change, RootRef};
use std::cell::RefCell;
use sumi_kurafs::{SystemArch, SystemManifest, staged_system_name};
use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};

type Server = Served<RescueDisk<NoWrites>>;
const CONSOLE: Stamp = Stamp {
    uid: RESCUE_UID,
    gid: RESCUE_GID,
    ..ASKER
};
const ADMIN: Principal = Principal::Administrator { uid: 1000 };
const TRIAL: [u8; 16] = [11; 16];

fn setup() -> Server {
    let mut s = etc_with(0o755, |p, etc| {
        let rec =
            sumi_accounts::Accounts::first_admin("alice", "Alice", sumi_accounts::dummy_hash())
                .unwrap()
                .record();
        let private = p
            .create_volume(
                "service/accountd",
                [7; 16],
                VolumeKind::Service,
                owner(0, 0o700),
                NOW,
            )
            .unwrap();
        for (i, (name, data)) in sumi_accounts::files::RECORD_FILES
            .into_iter()
            .zip([&rec.passwd, &rec.group, &rec.hashes, &rec.retired])
            .enumerate()
        {
            let item = p
                .create(
                    private,
                    ROOT_OBJ,
                    name.as_bytes(),
                    ObjKind::File,
                    owner(0, 0o600),
                    NOW,
                )
                .unwrap();
            p.write(private, item, 0, data.as_bytes(), NOW).unwrap();
            if i < 2 {
                let item = p
                    .create(
                        etc,
                        ROOT_OBJ,
                        name.as_bytes(),
                        ObjKind::File,
                        owner(0, 0o644),
                        NOW,
                    )
                    .unwrap();
                p.write(etc, item, 0, data.as_bytes(), NOW).unwrap();
            }
        }
        p.create_volume("home/root", [8; 16], VolumeKind::File, owner(0, 0o700), NOW)
            .unwrap();
        p.create_volume(
            "home/alice",
            [9; 16],
            VolumeKind::File,
            owner(1000, 0o700),
            NOW,
        )
        .unwrap();
        p.create_volume("sys", [10; 16], VolumeKind::Sealed, owner(0, 0o755), NOW)
            .unwrap();
        let stage = p
            .create_volume(
                &staged_system_name(&TRIAL),
                TRIAL,
                VolumeKind::Sealed,
                owner(0, 0o755),
                NOW,
            )
            .unwrap();
        let dir = p
            .create(stage, ROOT_OBJ, b"etc", ObjKind::Dir, owner(0, 0o755), NOW)
            .unwrap();
        let file = p
            .create(stage, dir, b"system", ObjKind::File, owner(0, 0o644), NOW)
            .unwrap();
        p.write(
            stage,
            file,
            0,
            SystemManifest::for_arch(SystemArch::this().unwrap())
                .encode()
                .as_bytes(),
            NOW,
        )
        .unwrap();
        p.commit(NOW).unwrap();
        p.set_default_system([10; 16]).unwrap();
        p.mark_provisioned().unwrap();
        // Login history can change without altering a single credential.
        let history = p
            .create(
                private,
                ROOT_OBJ,
                b"last-login",
                ObjKind::File,
                owner(0, 0o600),
                NOW,
            )
            .unwrap();
        p.write(private, history, 0, b"SLH1\0", NOW).unwrap();
        p.create(etc, ROOT_OBJ, b"later", ObjKind::File, owner(0, 0o644), NOW)
            .unwrap();
        p.commit(NOW).unwrap();
        p.arm_trial(TRIAL).unwrap();
        p.consume_trial().unwrap();
    });
    for id in [2, 3] {
        s.open(&args(Some(1), id, "", dir::DIRECTORY, Some(&CONSOLE)))
            .unwrap();
    }
    s.authority = Authority::connected();
    s
}

fn step(s: &mut Server, conn: u64, ask: &ActionAsk, principal: Principal) -> Option<Step> {
    let mut m = msg(|b| ask.encode(b));
    let caller = asker(&CONSOLE);
    set_txid(&mut m, 0).unwrap();
    let (a, _) = s.question(conn, &m)?;
    s.prompt(conn, caller, a, 1, 7)?;
    set_txid(&mut m, 99).unwrap();
    let (b, _) = s.question(conn, &m)?;
    let (req, challenge) = s.resume(conn, caller, b)?;
    assert!(
        s.authority
            .verified(caller.clock, challenge, Some((req, principal)))
    );
    let result = s.protected_change(caller, req, principal, &m)?;
    assert!(s.protected_change(caller, req, principal, &m).is_none());
    Some(result)
}

fn review(s: &mut Server, c: Change) -> ActionAsk {
    match step(s, 2, &ActionAsk::Review(c), ADMIN).unwrap() {
        Step::Answer(ActionReply::Review {
            ticket,
            phrase,
            text,
        }) => {
            assert!(text.contains("Kura partition"));
            if matches!(c, Change::Rewind(_)) {
                assert!(text.contains("Account service data changes."));
                assert!(!text.contains("Passwords and other account records change."));
            }
            assert_eq!(
                phrase.starts_with("REWIND "),
                matches!(c, Change::Rewind(_))
            );
            ActionAsk::Apply {
                ticket,
                typed: phrase,
            }
        }
        Step::Answer(other) => panic!("{other:?}"),
        Step::Transition(_) => panic!("review authorized a write"),
    }
}

fn target(s: &mut Server) -> Change {
    let root =
        s.fs.pool()
            .rewind_targets_for_mount(&mut s.view)
            .unwrap()
            .eligible()
            .last()
            .unwrap()
            .root;
    Change::Rewind(RootRef {
        commit: root.commit,
        digest: root.digest,
    })
}

#[test]
fn the_ticket_is_not_permission_and_does_not_follow_the_user_or_handle() {
    let mut s = setup();
    let rewind = target(&mut s);
    for mode in 0..5 {
        let mut a = review(&mut s, rewind);
        let mut conn = 2;
        let mut principal = ADMIN;
        match mode {
            0 => conn = 3,
            1 => principal = Principal::Administrator { uid: 1001 },
            2 => {
                if let ActionAsk::Apply { typed, .. } = &mut a {
                    typed.clear();
                }
            }
            3 => {
                if let ActionAsk::Apply { typed, .. } = &mut a {
                    *typed = if typed == "REWIND 0000-0000" {
                        "REWIND 0000-0001"
                    } else {
                        "REWIND 0000-0000"
                    }
                    .into();
                }
            }
            _ => {
                if let ActionAsk::Apply { ticket, .. } = &mut a {
                    ticket[0] ^= 1;
                }
            }
        }
        assert!(matches!(
            step(&mut s, conn, &a, principal),
            Some(Step::Answer(ActionReply::Refused(_)))
        ));
        assert!(s.proposal.is_none());
    }
    review(&mut s, Change::Keep);
    s.closed(2);
    assert!(s.proposal.is_none());
    let mut s = setup();
    review(&mut s, Change::Keep);
    s.expire(121_000_000_000);
    assert!(s.proposal.is_none());
}

// No reader can survive into the write phase. An outstanding borrow
// stops the next open, even if the request has already authenticated.
struct Media {
    disk: Rc<RefCell<SimDisk>>,
    active: Rc<Cell<bool>>,
    writer: bool,
}
impl Drop for Media {
    fn drop(&mut self) {
        self.active.set(false);
    }
}
impl Disk for Media {
    fn size(&self) -> u64 {
        self.disk.borrow().size()
    }
    fn read(&mut self, at: u64, b: &mut [u8]) -> Result<(), DiskError> {
        self.disk.borrow_mut().read(at, b)
    }
    fn write(&mut self, at: u64, b: &[u8]) -> Result<(), DiskError> {
        assert!(self.writer);
        self.disk.borrow_mut().write(at, b)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        assert!(self.writer);
        self.disk.borrow_mut().flush()
    }
}

fn approved(mut s: Server, c: Change) -> (Confirmed, SimDisk) {
    let a = review(&mut s, c);
    let Step::Transition(t) = step(&mut s, 2, &a, ADMIN).unwrap() else {
        panic!("no transition")
    };
    assert!(step(&mut s, 2, &a, ADMIN).is_none());
    let reader = s.view.clone().into_inner();
    drop(s);
    assert_eq!(reader.denied(), 0);
    // Joining the last worker and dropping the last mount releases the
    // block connection. No successful test can smuggle a live reader.
    let disk = Arc::try_unwrap(reader.inner)
        .ok()
        .unwrap()
        .into_inner()
        .unwrap()
        .0;
    (*t, disk)
}

#[test]
fn trial_and_rewind_retire_the_mount_and_verify_on_an_independent_reader() {
    for index in 0..3 {
        let mut s = setup();
        let change = match index {
            0 => Change::Keep,
            1 => Change::Discard,
            _ => target(&mut s),
        };
        let (t, disk) = approved(s, change);
        let disk = Rc::new(RefCell::new(disk));
        let active = Rc::new(Cell::new(false));
        let mut order = vec![];
        let answer = t.execute(
            |writer| {
                assert!(!active.replace(true));
                order.push(writer);
                Some((
                    Media {
                        disk: disk.clone(),
                        active: active.clone(),
                        writer,
                    },
                    7,
                ))
            },
            |_| true,
        );
        assert!(matches!(answer, ActionReply::Verified(_)), "{answer:?}");
        assert_eq!(order, [true, false]);
        assert!(!active.get());
    }
}

/// Simulate the driver's BUSY response for a reader that is still
/// draining. Each decision gets one open attempt, even if the request
/// is valid. The driver-side test `a_writer_is_exclusive` exercises the
/// corresponding in-flight read and close against the real dispatcher.
#[test]
fn a_reader_still_draining_blocks_every_confirmed_action() {
    for index in 0..3 {
        let mut s = setup();
        let decision = match index {
            0 => Change::Keep,
            1 => Change::Discard,
            _ => target(&mut s),
        };
        let (request, disk) = approved(s, decision);
        let reader = Media {
            disk: Rc::new(RefCell::new(disk)),
            active: Rc::new(Cell::new(true)),
            writer: false,
        };
        let mut opens = 0;
        let reply = request.execute::<Media>(
            |write| {
                assert!(write && reader.active.get());
                opens += 1;
                None
            },
            |_| true,
        );
        assert_eq!(opens, 1);
        assert!(matches!(reply, ActionReply::Refused(_)));
    }
}

#[test]
fn loss_before_the_first_write_refuses_and_loss_after_publication_stays_uncertain() {
    for mode in 0..4 {
        let s = setup();
        let (t, disk) = approved(s, Change::Discard);
        let active = Rc::new(Cell::new(false));
        let disk = Rc::new(RefCell::new(disk));
        let mut count = 0;
        let answer = t.execute(
            |writer| {
                count += 1;
                if mode == 0 || !writer {
                    return None;
                }
                Some((
                    Media {
                        disk: disk.clone(),
                        active: active.clone(),
                        writer,
                    },
                    if mode == 1 { 8 } else { 7 },
                ))
            },
            |_| mode != 2 || !active.replace(true),
        );
        if mode == 3 {
            assert!(matches!(answer, ActionReply::Uncertain(_)));
            assert_eq!(count, 2);
            assert!(disk.borrow().writes() > 0);
        } else {
            assert!(matches!(answer, ActionReply::Refused(_)));
            assert_eq!(count, 1);
            assert_eq!(disk.borrow().writes(), 0);
        }
    }
}
