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
    source(true)
}

fn source(pending_trial: bool) -> Server {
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
        if pending_trial {
            p.arm_trial(TRIAL).unwrap();
            p.consume_trial().unwrap();
        }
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
            if c == Change::Reinstall {
                assert!(text.contains("occupy space after interruption or Discard"));
                assert!(text.contains("Files saved during the trial stay saved"));
            }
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
pub(in crate::rescue) struct Media {
    pub(in crate::rescue) disk: Rc<RefCell<SimDisk>>,
    pub(in crate::rescue) active: Rc<Cell<bool>>,
    pub(in crate::rescue) writer: bool,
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

pub(in crate::rescue) mod reinstall {
    use super::*;
    use crate::export::{INSPECT_FLAGS, tests as bay};
    use sumi_install::{Arch, Entry, Identity, Manifest, Pin};

    /// A valid pool can contain an impostor. Even freshly checksummed
    /// media must match the boot pin and every pinned file digest.
    pub(in crate::rescue) fn medium(bad_file: bool) -> (bay::Bay, Pin) {
        let options = FormatOptions {
            pool_uuid: [120; 16],
            device_uuid: [121; 16],
            install_uuid: [122; 16],
            now_ns: NOW,
        };
        let mut p = Pool::format(SimDisk::new(36 << 20), &options).unwrap();
        let vol = p
            .create_volume("install", [123; 16], VolumeKind::File, owner(0, 0o755), NOW)
            .unwrap();
        let arch = SystemArch::this().unwrap();
        let sys = SystemManifest::for_arch(arch).encode();
        let app = vec![42; 135000];
        let m = Manifest::new(
            Identity {
                arch: Arch::from_name(arch.name()).unwrap(),
                label: "test".into(),
            },
            vec![
                Entry::of("etc/system", 0o644, sys.as_bytes()),
                Entry::of("tool", 0o755, &app),
            ],
        )
        .unwrap();
        let mut put = |parent, name: &[u8], data: Option<&[u8]>| {
            let item = p
                .create(
                    vol,
                    parent,
                    name,
                    if data.is_some() {
                        ObjKind::File
                    } else {
                        ObjKind::Dir
                    },
                    owner(0, 0o755),
                    NOW,
                )
                .unwrap();
            if let Some(data) = data {
                p.write(vol, item, 0, data, NOW).unwrap();
            }
            item
        };
        put(ROOT_OBJ, b"manifest", Some(&m.encode()));
        let folder = put(ROOT_OBJ, b"sys", None);
        let etc = put(folder, b"etc", None);
        put(etc, b"system", Some(sys.as_bytes()));
        let mut payload = app;
        if bad_file {
            *payload.last_mut().unwrap() ^= 1;
        }
        put(folder, b"tool", Some(&payload));
        p.commit(NOW).unwrap();
        (bay::raw_bay(p.into_disk().image()), m.pin())
    }

    fn wired(pending: bool, drive: &bay::Bay, pin: Option<Pin>) -> Server {
        let mut s = source(pending).with_export(bay::opener(drive));
        s.install_pin = pin;
        s
    }

    #[test]
    fn refuses_unpinned_altered_wrong_architecture_and_unresolved_trials_before_retirement() {
        let (drive, pin) = medium(false);
        let mut wrong = pin;
        wrong.digest[0] ^= 1;
        let mut other = pin;
        other.arch = if pin.arch == Arch::X86_64 {
            Arch::Aarch64
        } else {
            Arch::X86_64
        };
        let (bad, _) = medium(true);
        for (disk, pin, pending) in [
            (&drive, None, false),
            (&drive, Some(wrong), false),
            (&drive, Some(other), false),
            (&bad, Some(pin), false),
            (&drive, Some(pin), true),
        ] {
            let mut s = wired(pending, disk, pin);
            assert!(matches!(
                step(&mut s, 2, &ActionAsk::Review(Change::Reinstall), ADMIN),
                Some(Step::Answer(ActionReply::Refused(_)))
            ));
            assert!(s.proposal.is_none());
            assert_eq!(s.source_refusals()(), 0);
            assert_eq!(bay::counts(disk).0, 0);
        }
    }

    #[test]
    fn swapping_identical_media_invalidates_the_review() {
        let (drive, pin) = medium(false);
        let mut s = wired(false, &drive, Some(pin));
        let apply = review(&mut s, Change::Reinstall);
        bay::replace_medium(&drive);
        assert!(matches!(
            step(&mut s, 2, &apply, ADMIN),
            Some(Step::Answer(ActionReply::Refused(_)))
        ));
        assert_eq!(s.source_refusals()(), 0);
        assert_eq!(bay::counts(&drive).0, 0);
    }

    #[test]
    fn reinstall_reports_the_last_proved_step_without_retrying() {
        // The engine exercises every intervening flush. Verify that
        // the service distinguishes a failed first write from a lost
        // independent reader after both selector copies were checked.
        for (cut, evidence) in [(true, "Inputs checked"), (false, "Trial record checked")] {
            let (drive, pin) = medium(false);
            let (action, mut disk) = approved(wired(false, &drive, Some(pin)), Change::Reinstall);
            if cut {
                disk.arm_cut_after(0);
            }
            let mut writer = Some(disk);
            let mut opens = Vec::new();
            let reply = action.execute(
                |write| {
                    opens.push(write);
                    write.then(|| (writer.take().unwrap(), 7))
                },
                |_| true,
            );
            let ActionReply::Uncertain(text) = reply else {
                panic!("unexpected answer {reply:?}");
            };
            assert!(text.contains(evidence), "{cut}: {text}");
            assert!(text.contains("Stop and inspect"), "{text}");
            assert_eq!(opens, if cut { vec![true] } else { vec![true, false] });
        }
    }

    #[test]
    fn a_verified_reinstall_arms_once_and_leaves_the_default_alone() {
        let (drive, pin) = medium(false);
        let (action, disk) = approved(wired(false, &drive, Some(pin)), Change::Reinstall);
        let disk = Rc::new(RefCell::new(disk));
        let active = Rc::new(Cell::new(false));
        let reply = action.execute(
            |writer| {
                assert!(!active.replace(true));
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
        assert!(matches!(reply, ActionReply::Verified(_)), "{reply:?}");
        assert_eq!(bay::counts(&drive).0, 0);
        assert_eq!(bay::opens(&drive).len(), 2);
        assert!(
            bay::opens(&drive)
                .iter()
                .all(|(flags, _)| *flags == INSPECT_FLAGS)
        );
        let mut disk = disk.borrow_mut();
        let part = gpt::recovery_partition(&mut *disk).unwrap();
        let p = Pool::open(
            Partition::new(&mut *disk, part.start, part.len).unwrap(),
            Mode::ReadOnly,
        )
        .unwrap();
        let rec = p.install_record().unwrap();
        assert_eq!(rec.default_system, Some([10; 16]));
        assert_eq!(rec.trial, sumi_kurafs::TrialState::Armed([0x5c; 16]));
    }
}
