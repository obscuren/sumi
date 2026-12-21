//! The first administrator of a fresh installation (KuraFS 6M-3b; recovery spec, "First
//! boot"), host-tested: what `accountd` does at start by the installation state `kurafsd`
//! answers and whether its storage holds a record ([`start`]), the setup mode's states
//! ([`Setup`]), and the order of a creation's steps ([`Setup::create`], over [`Creation`]).
//! The program (`program.rs`) does the asking, the hashing, the saving and the answering.
//!
//! An administrator is created only on a writable pool whose installation record is fresh
//! and whose storage holds no record (invariant K-R7). A record is never created twice: one
//! that is there is served, and a start that finds it on a pool not yet marked provisioned
//! only completes the mark ([`Start::Serve`] with `complete`). Login is never enabled on a
//! fresh installation without the mark: a fresh pool with a record, opened read-only, exits.

use sumi_accounts::{Accounts, Record, Refused, new_password_ok};

use crate::store::{self, NO_RECORD_EXIT, StartError};

/// The installation state, as `kurafsd` answers `INSTALL_STATE` (`sumi_proto::homes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installation {
    /// An explicitly initialized fresh installation, waiting for its first administrator.
    Fresh,
    /// Not fresh, and provisioning is not marked complete.
    Unprovisioned,
    /// Provisioning is complete.
    Provisioned,
}

/// What `accountd` does at start ([`start`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// Serve the saved record. `complete`: ask `PROVISION` first, and exit if it fails (the
    /// record is there and the mark is not: a start after a cut between the save and the mark,
    /// or a pool made before 6M-3; never a new administrator).
    Serve { complete: bool },
    /// The setup mode: nobody can log in until the first administrator is made.
    Setup,
    /// Exit with this code, logging the line.
    Exit(u8, String),
}

/// What `accountd` does at start on an installation in `installation`, `writable` or not,
/// whose storage holds a record (`record`) or none:
///
/// | record | installation | start |
/// |---|---|---|
/// | yes | provisioned | serve |
/// | yes | fresh, `writable` | serve, completing the mark first |
/// | yes | fresh, read-only | exit 6 (no completion evidence, and none can be written) |
/// | yes | unprovisioned | serve, completing the mark first if `writable` |
/// | no | fresh, `writable` | setup mode |
/// | no | fresh, read-only | exit 6 (cannot create the administrator) |
/// | no | unprovisioned or provisioned | exit 6 (a lost record is never a first boot) |
///
/// A fresh pool with a record but no mark is a cut between the first administrator's save and
/// its mark: login waits for the mark (recovery spec: "Verify durable completion before
/// enabling login"). An unprovisioned pool is one made before 6M-3a, whose accounts xtask
/// wrote: read-only, it boots normally (owner ruling Q5), and is marked at its next writable
/// start.
pub fn start(installation: Installation, writable: bool, record: bool) -> Start {
    match (record, installation) {
        (true, Installation::Provisioned) => Start::Serve { complete: false },
        (true, Installation::Fresh) if writable => Start::Serve { complete: true },
        (true, Installation::Fresh) => Start::Exit(
            NO_RECORD_EXIT,
            "fresh installation on a read-only pool: its first administrator's provisioning is \
             not complete"
                .to_string(),
        ),
        (true, Installation::Unprovisioned) => Start::Serve { complete: writable },
        (false, Installation::Fresh) if writable => Start::Setup,
        (false, Installation::Fresh) => Start::Exit(
            NO_RECORD_EXIT,
            "fresh installation on a read-only pool: cannot create the first administrator"
                .to_string(),
        ),
        (false, _) => {
            let (code, why) = store::start_failure(&StartError::NoRecord);
            Start::Exit(code, why)
        }
    }
}

/// Where the setup mode is (`sumi_proto::accounts::Setup` on the wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// No record, no administrator: one is wanted.
    Needed,
    /// A `CREATE_FIRST_ADMIN` is being carried out (its hash, its save, the mark).
    Creating,
    /// The installation has its accounts: login is enabled.
    Established,
}

/// Why a `CREATE_FIRST_ADMIN` is refused ([`Setup::begin`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Another is being carried out (`BUSY`).
    Busy,
    /// The installation has its accounts (`EXISTS`).
    Exists,
    /// A name, full name or password the first administrator cannot have (`Invalid`).
    Invalid,
}

/// Why a save did not keep the record ([`Creation::save`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFailed {
    /// It failed before its marker: the storage holds no record.
    NotSaved,
    /// It failed at or after its marker, or the storage's server is gone: `accountd` exits,
    /// and its restart serves whichever record the storage holds.
    Exiting,
}

/// The steps of a creation, which the program carries out ([`Setup::create`]).
pub trait Creation {
    /// Saves the record of `accounts` by C4's sequence with its public copies (a copy that
    /// cannot be written is logged, and written again at the next start): the record saved.
    fn save(&mut self, accounts: Accounts) -> Result<Record, SaveFailed>;
    /// The record the storage holds now, read back; `None` if it cannot be read.
    fn read_back(&mut self) -> Option<Record>;
    /// `PROVISION`: whether it answered `OK` (anything else is no answer: the mark may or may
    /// not be durable).
    fn provision(&mut self) -> bool;
}

/// How a creation ended ([`Setup::create`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Created {
    /// The record is saved, read back and provisioning marked: login is enabled.
    Done,
    /// No hash could be made: nothing saved, an administrator is wanted again.
    NoHash,
    /// The record refused the fields: nothing saved, wanted again.
    Refused(Refused),
    /// The save failed before its marker: nothing saved, wanted again.
    NotSaved,
    /// `accountd` exits once the request is answered (`IO`), logging the line; it stays
    /// `Creating` until then, and its restart finds the record or none.
    Exit(String),
}

/// The setup mode's state: [`Mode::Needed`] → [`Mode::Creating`] → [`Mode::Established`],
/// and back to `Needed` only from `Creating` ([`Setup::abandon`]: nothing was saved).
#[derive(Clone, Copy, Debug)]
pub struct Setup {
    mode: Mode,
}

impl Setup {
    /// The setup mode at start: [`Mode::Needed`] for [`Start::Setup`], else `Established`.
    pub fn new(needed: bool) -> Setup {
        Setup {
            mode: if needed {
                Mode::Needed
            } else {
                Mode::Established
            },
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether passwords are checked and accounts changed: only once the first administrator's
    /// record is saved, read back and provisioning is marked complete.
    pub fn login(&self) -> bool {
        self.mode == Mode::Established
    }

    /// A `CREATE_FIRST_ADMIN` of `name`, `full_name` and `password`: checked
    /// ([`Accounts::check_first_admin`], `new_password_ok`) only in [`Mode::Needed`], which
    /// it leaves for `Creating`.
    pub fn begin(&mut self, name: &str, full_name: &str, password: &[u8]) -> Result<(), Refusal> {
        match self.mode {
            Mode::Creating => Err(Refusal::Busy),
            Mode::Established => Err(Refusal::Exists),
            Mode::Needed => {
                if !new_password_ok(password)
                    || Accounts::check_first_admin(name, full_name).is_err()
                {
                    return Err(Refusal::Invalid);
                }
                self.mode = Mode::Creating;
                Ok(())
            }
        }
    }

    /// The creation stopped before its record was saved (no hash, a save that failed before
    /// its marker, its request dropped): an administrator is wanted again.
    pub fn abandon(&mut self) {
        if self.mode == Mode::Creating {
            self.mode = Mode::Needed;
        }
    }

    /// The record is saved, read back, and provisioning is marked complete.
    pub fn complete(&mut self) {
        if self.mode == Mode::Creating {
            self.mode = Mode::Established;
        }
    }

    /// Makes the first administrator `name` (`full_name`) with the hash `phc` the worker made,
    /// by `steps`, in this order: the record (`Accounts::first_admin`); its save; the record
    /// read back, which must be the one saved; `PROVISION`, which must answer `OK`; only then
    /// [`Mode::Established`]. A failure with nothing saved (no hash, a refused field, a save
    /// that failed before its marker) wants an administrator again; any later one exits, and
    /// the restart completes the mark from the saved record, never creating it again. Only in
    /// [`Mode::Creating`].
    pub fn create(
        &mut self,
        name: &str,
        full_name: &str,
        phc: Option<String>,
        steps: &mut impl Creation,
    ) -> Created {
        if self.mode != Mode::Creating {
            return Created::Exit("a first administrator was made outside its turn".to_string());
        }
        let Some(phc) = phc else {
            self.abandon();
            return Created::NoHash;
        };
        let accounts = match Accounts::first_admin(name, full_name, phc) {
            Ok(accounts) => accounts,
            Err(r) => {
                self.abandon();
                return Created::Refused(r);
            }
        };
        let saved = match steps.save(accounts) {
            Ok(record) => record,
            Err(SaveFailed::NotSaved) => {
                self.abandon();
                return Created::NotSaved;
            }
            Err(SaveFailed::Exiting) => {
                return Created::Exit(
                    "the first administrator's record may be saved: exiting to start from what \
                     the storage holds"
                        .to_string(),
                );
            }
        };
        if steps.read_back().as_ref() != Some(&saved) {
            return Created::Exit(
                "the first administrator's record does not read back as saved: exiting".to_string(),
            );
        }
        if !steps.provision() {
            return Created::Exit(
                "cannot mark provisioning complete: exiting to complete it from the saved record"
                    .to_string(),
            );
        }
        self.complete();
        Created::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_follows_the_table() {
        use Installation::*;
        let serve = |complete| Start::Serve { complete };
        assert_eq!(start(Provisioned, true, true), serve(false));
        assert_eq!(start(Provisioned, false, true), serve(false));
        assert_eq!(start(Fresh, true, true), serve(true));
        assert_eq!(start(Unprovisioned, true, true), serve(true));
        // A fresh pool with a record and no mark, read-only: no login without the mark.
        let Start::Exit(6, why) = start(Fresh, false, true) else {
            panic!("a read-only fresh pool with a record exits 6");
        };
        assert!(why.contains("provisioning is not complete"));
        // A pool from before 6M-3a, read-only: boots normally, unmarked (Q5).
        assert_eq!(start(Unprovisioned, false, true), serve(false));
        assert_eq!(start(Fresh, true, false), Start::Setup);
        let Start::Exit(6, why) = start(Fresh, false, false) else {
            panic!("a read-only fresh pool exits 6");
        };
        assert!(why.contains("read-only"));
        for installation in [Unprovisioned, Provisioned] {
            for writable in [false, true] {
                let Start::Exit(6, why) = start(installation, writable, false) else {
                    panic!("a lost record exits 6");
                };
                assert!(why.contains("not a first boot"));
            }
        }
    }

    /// The setup mode serves no accounts, from the empty record: a creation not saved goes
    /// back to it (`Accountd::undo` loads the last record), so it must load, to nothing.
    #[test]
    fn the_setup_mode_s_empty_record_loads_to_no_accounts() {
        let r = sumi_accounts::Record::default();
        let a = Accounts::load(&r.passwd, &r.group, &r.hashes).unwrap();
        assert!(a.users().is_empty() && a.groups().is_empty());
        assert!(
            sumi_accounts::files::parse_retired(&r.retired)
                .unwrap()
                .is_empty()
        );
        assert_eq!(Accounts::default().record(), r);
    }

    #[test]
    fn an_administrator_is_begun_once_and_only_when_needed() {
        let mut s = Setup::new(true);
        assert!(!s.login());
        // Each refused field leaves it wanted.
        for (name, full, password) in [
            ("root", "", &b"pw"[..]),
            ("admin", "", b"pw"),
            ("Carol", "", b"pw"),
            ("carol", "a:b", b"pw"),
            ("carol", "", b""),
        ] {
            assert_eq!(s.begin(name, full, password), Err(Refusal::Invalid));
            assert_eq!(s.mode(), Mode::Needed);
        }
        assert_eq!(s.begin("carol", "Carol", b"pw"), Ok(()));
        assert_eq!(s.mode(), Mode::Creating);
        assert!(!s.login());
        assert_eq!(s.begin("dave", "", b"pw"), Err(Refusal::Busy));
        s.abandon();
        assert_eq!(s.mode(), Mode::Needed);
        assert_eq!(s.begin("dave", "", b"pw"), Ok(()));
        s.complete();
        assert!(s.login());
        assert_eq!(s.begin("erin", "", b"pw"), Err(Refusal::Exists));
        // Never back to wanted once established.
        s.abandon();
        assert_eq!(s.mode(), Mode::Established);
        // An established start never offers it.
        let mut e = Setup::new(false);
        assert!(e.login());
        assert_eq!(e.begin("carol", "", b"pw"), Err(Refusal::Exists));
        e.complete();
        assert_eq!(e.mode(), Mode::Established);
        // Complete only from creating.
        let mut n = Setup::new(true);
        n.complete();
        assert_eq!(n.mode(), Mode::Needed);
    }

    /// D14 applies even if the caller bypasses the console. The winner
    /// keeps the only creation slot until publication. Reject a second
    /// request before comparing fields or allowing login on any console.
    #[test]
    fn only_a_valid_password_can_reserve_the_first_administrator() {
        let mut s = Setup::new(true);
        for size in [0, 257] {
            assert_eq!(
                s.begin("carol", "", &vec![b'x'; size]),
                Err(Refusal::Invalid)
            );
            assert_eq!(s.mode(), Mode::Needed);
        }
        for size in [1, 256] {
            let mut s = Setup::new(true);
            let input = vec![b'x'; size];
            s.begin("carol", "", &input).unwrap();
            assert_eq!(s.begin("dave", "", b"x"), Err(Refusal::Busy));
            assert!(!s.login());
            let hash = sumi_accounts::hash(&input, &[3; sumi_accounts::SALT_LEN]).unwrap();
            let mut steps = Steps::ok();
            assert_eq!(s.create("carol", "", Some(hash), &mut steps), Created::Done);
            assert!(s.login());
            assert_eq!(s.begin("dave", "", b"x"), Err(Refusal::Exists));
            let record = steps.saved.unwrap();
            let users = Accounts::load(&record.passwd, &record.group, &record.hashes).unwrap();
            assert_eq!(users.group_by_name("admin").unwrap().members, ["carol"]);
            assert!(users.user_by_name("dave").is_none());
            assert!(sumi_accounts::verify(
                users.hash_of("carol").unwrap(),
                &input
            ));
        }
    }

    /// A [`Creation`] whose steps answer as told, recording which ran.
    struct Steps {
        save: Result<(), SaveFailed>,
        read_back_same: bool,
        provision: bool,
        ran: Vec<&'static str>,
        saved: Option<Record>,
    }

    impl Steps {
        fn ok() -> Steps {
            Steps {
                save: Ok(()),
                read_back_same: true,
                provision: true,
                ran: Vec::new(),
                saved: None,
            }
        }
    }

    impl Creation for Steps {
        fn save(&mut self, accounts: Accounts) -> Result<Record, SaveFailed> {
            self.ran.push("save");
            self.save?;
            let record = accounts.record();
            self.saved = Some(record.clone());
            Ok(record)
        }
        fn read_back(&mut self) -> Option<Record> {
            self.ran.push("read_back");
            let mut r = self.saved.clone()?;
            if !self.read_back_same {
                r.retired.push_str("1\n");
            }
            Some(r)
        }
        fn provision(&mut self) -> bool {
            self.ran.push("provision");
            self.provision
        }
    }

    fn phc() -> Option<String> {
        Some(sumi_accounts::hash(b"pw", &[3; sumi_accounts::SALT_LEN]).unwrap())
    }

    /// Runs a creation of `carol` with `steps` and `phc`: its end, the mode after, the steps run.
    fn run(mut steps: Steps, phc: Option<String>) -> (Created, Mode, Vec<&'static str>) {
        let mut s = Setup::new(true);
        s.begin("carol", "Carol", b"pw").unwrap();
        let created = s.create("carol", "Carol", phc, &mut steps);
        (created, s.mode(), steps.ran)
    }

    /// The creation's order and every failure point: login only after the save, the read-back
    /// and `PROVISION`; wanted again only when nothing was saved; any later failure exits and
    /// stays `Creating` until then.
    #[test]
    fn a_creation_enables_login_only_after_every_step() {
        let all = vec!["save", "read_back", "provision"];
        let (c, mode, ran) = run(Steps::ok(), phc());
        assert_eq!(
            (c, mode, ran),
            (Created::Done, Mode::Established, all.clone())
        );
        // The record saved is root, the groups and carol in admin.
        let mut steps = Steps::ok();
        let mut s = Setup::new(true);
        s.begin("carol", "", b"pw").unwrap();
        assert_eq!(s.create("carol", "", phc(), &mut steps), Created::Done);
        let saved = steps.saved.unwrap();
        assert!(saved.passwd.contains("carol:1000:1000"));
        assert!(saved.group.contains("admin:10:carol"));
        // No hash: nothing run, wanted again.
        assert_eq!(
            run(Steps::ok(), None),
            (Created::NoHash, Mode::Needed, vec![])
        );
        // A hash that is no PHC string: refused by the record, wanted again.
        let (c, mode, ran) = run(Steps::ok(), Some("not a hash".to_string()));
        assert!(matches!(c, Created::Refused(_)) && mode == Mode::Needed && ran.is_empty());
        // The save failed before its marker: wanted again.
        let steps = Steps {
            save: Err(SaveFailed::NotSaved),
            ..Steps::ok()
        };
        assert_eq!(
            run(steps, phc()),
            (Created::NotSaved, Mode::Needed, vec!["save"])
        );
        // At or after it: exit, still creating, nothing more run.
        let steps = Steps {
            save: Err(SaveFailed::Exiting),
            ..Steps::ok()
        };
        let (c, mode, ran) = run(steps, phc());
        assert!(matches!(c, Created::Exit(_)) && mode == Mode::Creating && ran == ["save"]);
        // A read-back that differs: exit before PROVISION.
        let steps = Steps {
            read_back_same: false,
            ..Steps::ok()
        };
        let (c, mode, ran) = run(steps, phc());
        assert!(matches!(c, Created::Exit(_)) && mode == Mode::Creating);
        assert_eq!(ran, ["save", "read_back"]);
        // PROVISION not OK (an error, or `IO`: no answer): exit, login never enabled.
        let steps = Steps {
            provision: false,
            ..Steps::ok()
        };
        let (c, mode, ran) = run(steps, phc());
        assert!(matches!(c, Created::Exit(_)) && mode == Mode::Creating && ran == all);
        // Only while creating: an established setup runs nothing.
        let mut e = Setup::new(false);
        let mut steps = Steps::ok();
        assert!(matches!(
            e.create("carol", "", phc(), &mut steps),
            Created::Exit(_)
        ));
        assert!(steps.ran.is_empty() && e.mode() == Mode::Established);
    }
}
