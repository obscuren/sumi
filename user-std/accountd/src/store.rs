//! The record in `accountd`'s own storage (phase 10 stage 3, decisions C4 and C5): the four
//! files `passwd`, `group`, `hashes` and `retired` (each `0/0/0o600`) in its Kura volume
//! (`/var/private/accountd`), and the public copies `/etc/passwd` and `/etc/group` (`0o644`).
//! Plain `std::fs`, so the host tests run it on a temporary directory.
//!
//! **A change** ([`save`], C4): each `NAME.new` is written (truncated, one write), the empty
//! marker `new.ready` is made and synced (`kurafsd` commits the whole pool once, so that one
//! commit holds all five files), each `NAME.new` is renamed over `NAME`, and the marker is
//! removed. A commit may fall between any two steps (`kurafsd`'s timer), so:
//!
//! **At start** ([`start`]): with the marker there, every `NAME.new` there is the new record's
//! (they were all written before the marker was made): each is renamed over `NAME` (the ones
//! renamed already are not there), then the marker is removed. Without it, any `NAME.new` is a
//! stray of a change cut before its marker, and is removed: the four `NAME` are the last record
//! saved. A record whose files are half old and half new is never read.
//! A marked save missing both names for any file is damaged. Keep the
//! marker in place so a restart cannot mistake it for an unused store.
//!
//! **A failed save** (ruling R76; [`SaveError`]): one that fails before its marker removes its
//! `.new` files, and the last record saved stays the one read; one that fails at or after its
//! marker leaves the disk holding the old record or the new one, and only [`start`] knows which,
//! so `accountd` exits and starts again. A save that finds a marker an earlier one left finishes
//! that record first.
//!
//! The copies get no sync: `accountd` writes them again at every start ([`write_copies`]).

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
#[cfg(target_os = "sumi")]
use std::os::sumi::fs::OpenOptionsExt;
#[cfg(not(target_os = "sumi"))]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use sumi_accounts::{Record, Zeroizing};

/// Where `init` adds `accountd`'s own volume to its view (`STORAGE_VIEW_PREFIX` + its name).
pub const STORAGE: &str = "/var/private/accountd";
/// The public copies' directory (`kurafsd`'s `etc` volume).
pub const ETC: &str = "/etc";
// Use the same names at the writer and the independent read-only provider.
pub use sumi_accounts::files::{RECORD_FILES as FILES, SAVE_MARKER as MARKER};
/// The storage files' mode.
const PRIVATE: u32 = 0o600;
/// The public copies' mode.
const PUBLIC: u32 = 0o644;

/// The four texts as the storage holds them: exactly a [`Record`]'s.
pub type Texts = Record;

/// `NAME.new` of `name`.
fn new_name(name: &str) -> String {
    format!("{name}.new")
}

/// Whether `path` is there (`Ok(false)` only for `NotFound`: any other failure is the error).
fn present(path: &Path) -> io::Result<bool> {
    match fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Removes `path`; one that is not there is no error.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Writes `text` into `path`, truncated (made with `mode`, from its first instant, if it is not
/// there), in one write.
fn write_file(path: &Path, text: &[u8], mode: u32) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)?;
    file.write_all(text)
}

/// The text of `path`, read into one buffer of its size that is zeroed when it goes (it may be
/// the hash file: no copy of it is left in freed memory).
fn read_file(path: &Path) -> io::Result<Zeroizing<String>> {
    let mut file = File::open(path)?;
    let len = usize::try_from(file.metadata()?.len()).unwrap_or(0);
    let mut bytes = Zeroizing::new(Vec::with_capacity(len));
    file.read_to_end(&mut bytes)?;
    let bytes = std::mem::take(&mut *bytes);
    String::from_utf8(bytes).map(Zeroizing::new).map_err(|e| {
        drop(Zeroizing::new(e.into_bytes()));
        io::Error::new(
            ErrorKind::InvalidData,
            format!("{} is not UTF-8", path.display()),
        )
    })
}

/// A step of a save: where the host tests inject a fault ([`save_with`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Writing `NAME.new`.
    New(&'static str),
    /// Making and syncing the marker.
    Mark,
    /// Renaming `NAME.new` over `NAME`.
    Rename(&'static str),
    /// Removing the marker.
    Unmark,
}

/// No fault: what Sumi runs.
fn no_fault(_: Step) -> io::Result<()> {
    Ok(())
}

/// Which side of the marker a save failed on (ruling R76): what `accountd` may do next.
#[derive(Debug)]
pub enum SaveError {
    /// Before the marker was made: no `NAME.new` is left (as far as they could be removed),
    /// and [`start`] reads the last record saved. `accountd` may go back to it and carry on.
    BeforeMarker(io::Error),
    /// At or after making the marker (or finishing a marker an earlier save left): [`start`]
    /// reads the last record saved or this one. Only a new start ([`start`]) knows which.
    AfterMarker(io::Error),
}

impl SaveError {
    /// The error the save failed with.
    pub fn io(&self) -> &io::Error {
        match self {
            SaveError::BeforeMarker(e) | SaveError::AfterMarker(e) => e,
        }
    }
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let side = match self {
            SaveError::BeforeMarker(_) => "before",
            SaveError::AfterMarker(_) => "after",
        };
        write!(f, "{} ({side} the marker)", self.io())
    }
}

/// C4 step 1: each `NAME.new` of `record`, `fault` asked before each.
fn write_new_with(
    dir: &Path,
    record: &Record,
    fault: &impl Fn(Step) -> io::Result<()>,
) -> io::Result<()> {
    let texts: [&str; 4] = [
        &record.passwd,
        &record.group,
        &record.hashes,
        &record.retired,
    ];
    for (name, text) in FILES.iter().zip(texts) {
        fault(Step::New(name))?;
        write_file(&dir.join(new_name(name)), text.as_bytes(), PRIVATE)?;
    }
    Ok(())
}

/// C4 step 1 ([`write_new_with`], no fault).
#[cfg(test)]
pub(crate) fn write_new(dir: &Path, record: &Record) -> io::Result<()> {
    write_new_with(dir, record, &no_fault)
}

/// C4 steps 2 and 3: the empty marker, synced (one commit of the whole pool on Kura).
fn mark_with(dir: &Path, fault: &impl Fn(Step) -> io::Result<()>) -> io::Result<()> {
    fault(Step::Mark)?;
    let marker = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(PRIVATE)
        .open(dir.join(MARKER))?;
    marker.sync_all()
}

/// C4 steps 2 and 3 ([`mark_with`], no fault).
#[cfg(test)]
pub(crate) fn mark(dir: &Path) -> io::Result<()> {
    mark_with(dir, &no_fault)
}

/// C4 steps 4 and 5, and the start's recovery: each `NAME.new` there renamed over `NAME`, then
/// the marker removed.
fn finish_with(dir: &Path, fault: &impl Fn(Step) -> io::Result<()>) -> io::Result<()> {
    // A cut after the marker can leave a mix of staged and renamed
    // files. Accountd is the sole writer. Check all four before changing
    // any names, because clearing the last evidence of a damaged first
    // save would let a fresh installation offer setup again (K-R7).
    let mut pending = Vec::with_capacity(FILES.len());
    for name in FILES {
        let new = dir.join(new_name(name));
        if present(&new)? {
            pending.push((new, name));
        } else if !present(&dir.join(name))? {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("incomplete marked account record: missing {name}"),
            ));
        }
    }
    for (new, name) in pending {
        fault(Step::Rename(name))?;
        fs::rename(new, dir.join(name))?;
    }
    fault(Step::Unmark)?;
    remove(&dir.join(MARKER))
}

/// Removes every `NAME.new` (a stray of a save cut, or failed, before its marker).
fn remove_strays(dir: &Path) -> io::Result<()> {
    for name in FILES {
        remove(&dir.join(new_name(name)))?;
    }
    Ok(())
}

/// Saves `record` in `dir` by C4's sequence (see the module docs). A marker an earlier save
/// left is finished first (ruling R76), so this save's `.new` files never lie beside another
/// record's under a marker. A failure before this save's marker removes its `.new` files. The
/// error says which side of the marker it failed on ([`SaveError`]).
pub fn save(dir: &Path, record: &Record) -> Result<(), SaveError> {
    save_with(dir, record, &no_fault)
}

/// [`save`], with `fault` asked before each step (the host tests' faults).
pub(crate) fn save_with(
    dir: &Path,
    record: &Record,
    fault: &impl Fn(Step) -> io::Result<()>,
) -> Result<(), SaveError> {
    // A marker left behind: its record is the one a start would read. Finished, or this save
    // is a failure after a marker.
    if present(&dir.join(MARKER)).map_err(SaveError::AfterMarker)? {
        finish_with(dir, fault).map_err(SaveError::AfterMarker)?;
    }
    if let Err(e) = write_new_with(dir, record, fault) {
        // No marker: what was written is a stray (a start would remove it too).
        let _ = remove_strays(dir);
        return Err(SaveError::BeforeMarker(e));
    }
    mark_with(dir, fault).map_err(SaveError::AfterMarker)?;
    finish_with(dir, fault).map_err(SaveError::AfterMarker)
}

/// The record in `dir` after the start's recovery (see the module docs), as [`start`] reads it:
/// `None` if there is none. The host tests' view of [`start`].
#[cfg(test)]
pub fn load(dir: &Path) -> io::Result<Option<Texts>> {
    match start(dir) {
        Ok(texts) => Ok(Some(texts)),
        Err(StartError::NoRecord) => Ok(None),
        Err(StartError::Io(e)) => Err(e),
    }
}

/// Why there is no record to start from ([`start`]).
#[derive(Debug)]
pub enum StartError {
    /// None of the four storage files is there, after the start's recovery: the storage holds
    /// no record. `accountd` makes, restores or imports none (KuraFS 6M-2, invariant K-R6):
    /// an existing system with no account record is never a first boot (recovery spec, "First
    /// boot").
    NoRecord,
    /// The storage could not be read, or holds part of a record (one of the four files but
    /// not all): damage, not absence.
    Io(io::Error),
}

/// The record `accountd` starts from (KuraFS 6M-2): the start's recovery (module docs), then
/// the four files.
/// [`StartError::NoRecord`] requires absence of the marker and all four
/// files. A marked save with a missing file is [`StartError::Io`]
/// (`InvalidData`). An incomplete unmarked record also fails (`NotFound`).
pub fn start(dir: &Path) -> Result<Texts, StartError> {
    if present(&dir.join(MARKER)).map_err(StartError::Io)? {
        finish_with(dir, &no_fault).map_err(StartError::Io)?;
    } else {
        remove_strays(dir).map_err(StartError::Io)?;
    }
    read_files(dir)
}

/// The record as the storage holds it now, with no recovery and nothing written (KuraFS
/// 6M-3b-2): the read-back of a first administrator's record after its save returned `Ok`,
/// when C4's sequence has finished (its marker gone, no `NAME.new` left), so it reads what
/// [`start`] would. A marker still there is [`StartError::Io`] (`InvalidData`): a save is not
/// finished, so this is not the record saved. Otherwise as [`start`]'s reading.
pub fn read_back(dir: &Path) -> Result<Texts, StartError> {
    if present(&dir.join(MARKER)).map_err(StartError::Io)? {
        return Err(StartError::Io(io::Error::new(
            ErrorKind::InvalidData,
            "a save is not finished",
        )));
    }
    read_files(dir)
}

/// The four files ([`start`] after its recovery, [`read_back`]).
fn read_files(dir: &Path) -> Result<Texts, StartError> {
    let mut any = false;
    for name in FILES {
        any |= present(&dir.join(name)).map_err(StartError::Io)?;
    }
    if !any {
        return Err(StartError::NoRecord);
    }
    let text = |name: &str| read_file(&dir.join(name)).map_err(StartError::Io);
    Ok(Record {
        passwd: text("passwd")?.to_string(),
        group: text("group")?.to_string(),
        hashes: text("hashes")?,
        retired: text("retired")?.to_string(),
    })
}

/// `accountd`'s exit code for a start without a record, and the line it logs (KuraFS 6M-2): 6
/// for no record at all (`restart = always` starts it again until its supervisor gives up,
/// and `init` then starts the recovery console for missing accounts: invariant K-R3), 5 for a
/// storage it cannot read or a part of a record.
pub fn start_failure(e: &StartError) -> (u8, String) {
    match e {
        StartError::NoRecord => (
            NO_RECORD_EXIT,
            format!("no account record in {STORAGE}: not a first boot"),
        ),
        StartError::Io(e) => (5, format!("cannot read the record in {STORAGE}: {e}")),
    }
}

/// The exit code of a start whose storage holds no record ([`start_failure`]).
pub const NO_RECORD_EXIT: u8 = 6;

/// Writes the public copies of `record` into `etc` (`passwd`, `group`; C4 step 6), truncated
/// (made `0o644` if they are not there). No sync: written again at every start.
pub fn write_copies_in(etc: &Path, record: &Record) -> io::Result<()> {
    write_file(&etc.join("passwd"), record.passwd.as_bytes(), PUBLIC)?;
    write_file(&etc.join("group"), record.group.as_bytes(), PUBLIC)
}

/// [`write_copies_in`] `/etc`.
pub fn write_copies(record: &Record) -> io::Result<()> {
    write_copies_in(Path::new(ETC), record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    /// A fresh directory of its own for the test `name`.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("accountd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn private_history_keeps_other_users_and_ignores_unpublished_writes() {
        use sumi_proto::accounts::RecordLogin;
        let dir = temp("history");
        let a = RecordLogin {
            uid: 1,
            seconds: 100,
            console: 1,
        };
        let b = RecordLogin { uid: 2, ..a };
        assert!(history(&dir).unwrap().is_empty());
        record_login(&dir, a, |_| true).unwrap();
        record_login(&dir, b, |_| true).unwrap();
        let latest = RecordLogin { console: 4, ..a };
        record_login(&dir, latest, |_| true).unwrap();
        fs::write(dir.join("last-login.new"), b"partial").unwrap();
        assert_eq!(history(&dir).unwrap(), [latest, b]);
        record_login(&dir, a, |uid| uid == 1).unwrap();
        assert_eq!(history(&dir).unwrap(), [a]);
        assert!(record_login(&dir, b, |uid| uid == 1).is_err());
        fs::write(dir.join("last-login"), b"SLH1").unwrap();
        assert!(record_login(&dir, a, |_| true).is_err());
        assert_eq!(fs::read(dir.join("last-login")).unwrap(), b"SLH1");
        fs::remove_dir_all(dir).unwrap();
    }

    fn record(n: u32) -> Record {
        Record {
            passwd: format!(
                "root:0:0:root:/home/root:/bin/fude\nbob:{n}:{n}::/home/bob:/bin/fude\n"
            ),
            group: format!("root:0:\nbob:{n}:\n"),
            hashes: Zeroizing::new(format!(
                "root:\nbob:$argon2id$v=19$m=64,t=1,p=1$c2FsdA${n}\n"
            )),
            retired: format!("{n}\n"),
        }
    }

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    const SAVED: [&str; 4] = ["group", "hashes", "passwd", "retired"];

    /// KuraFS 6M-2: an empty storage, or one with only the strays of a change cut before its
    /// marker, holds no record, and `accountd` makes none: exit 6 with its line.
    #[test]
    fn start_without_a_record_is_no_record() {
        let dir = temp("start-empty");
        assert!(matches!(start(&dir), Err(StartError::NoRecord)));
        // The record's names as a list of their own, not `FILES` (review round 1, minor 5).
        for name in SAVED {
            fs::write(dir.join(new_name(name)), b"stray").unwrap();
        }
        assert!(matches!(start(&dir), Err(StartError::NoRecord)));
        assert!(names(&dir).is_empty(), "{:?}", names(&dir));
        let (code, line) = start_failure(&StartError::NoRecord);
        assert_eq!(code, 6);
        assert_eq!(
            line,
            "no account record in /var/private/accountd: not a first boot"
        );
        let (code, line) = start_failure(&StartError::Io(io::Error::from(ErrorKind::NotFound)));
        assert_eq!(code, 5);
        assert!(line.starts_with("cannot read the record in /var/private/accountd: "));
    }

    /// K-R7. A synced marker proves the four staged names existed. If even
    /// one has neither spelling, preserve the evidence across every restart.
    /// Returning NoRecord on a fresh pool would invite another administrator.
    #[test]
    fn a_damaged_marked_first_save_never_reopens_setup() {
        for missing in [None, Some("retired")] {
            let dir = temp("damaged-first");
            if let Some(gone) = missing {
                write_new(&dir, &record(1000)).unwrap();
                fs::remove_file(dir.join(new_name(gone))).unwrap();
            }
            mark(&dir).unwrap();
            let before = names(&dir);
            for _ in 0..2 {
                assert!(matches!(start(&dir), Err(StartError::Io(_))));
                assert_eq!(names(&dir), before);
            }
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// C4 and K-R7 meet at the first save. Before the marker another
    /// console may retry. At every rename boundary restart must finish
    /// that same record and wait for provisioning before enabling login.
    #[test]
    fn first_save_cuts_reconcile_before_setup_or_login() {
        use crate::setup::{Installation, Start, start as startup};
        use sumi_accounts::{Accounts, SALT_LEN, hash};

        let phc = hash(b"x", &[3; SALT_LEN]).unwrap();
        let admin = Accounts::first_admin("carol", "", phc).unwrap().record();
        for at in [Step::Mark]
            .into_iter()
            .chain(FILES.map(Step::Rename))
            .chain([Step::Unmark])
        {
            let dir = temp("first-cut");
            assert!(matches!(
                save_with(&dir, &admin, &fault_at(at)),
                Err(SaveError::AfterMarker(_))
            ));
            // A second restart must make the same decision even after
            // the first restart removed the strays or completed renames.
            for _ in 0..2 {
                let record = load(&dir).unwrap();
                let present = record.is_some();
                let writable = startup(Installation::Fresh, true, present);
                if at == Step::Mark {
                    assert!(record.is_none());
                    assert_eq!(writable, Start::Setup);
                } else {
                    assert_eq!(record.as_ref(), Some(&admin));
                    assert_eq!(writable, Start::Serve { complete: true });
                    assert_eq!(
                        startup(Installation::Provisioned, true, present),
                        Start::Serve { complete: false }
                    );
                }
                assert!(matches!(
                    startup(Installation::Fresh, false, present),
                    Start::Exit(NO_RECORD_EXIT, _)
                ));
            }
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// A marker left behind is finished first, so a start reads the new record.
    #[test]
    fn start_with_a_marker_finishes_then_reads() {
        let dir = temp("start-marker");
        save(&dir, &record(1003)).unwrap();
        write_new(&dir, &record(1004)).unwrap();
        mark(&dir).unwrap();
        assert_eq!(start(&dir).unwrap(), record(1004));
        assert_eq!(names(&dir), SAVED);
    }

    /// KuraFS 6M-3b-2: the read-back after a save reads the saved record and writes nothing; a
    /// marker still there (a save not finished) is never taken as the record; no files is no
    /// record.
    #[test]
    fn the_read_back_reads_and_recovers_nothing() {
        let dir = temp("read-back");
        assert!(matches!(read_back(&dir), Err(StartError::NoRecord)));
        save(&dir, &record(1003)).unwrap();
        assert_eq!(read_back(&dir).unwrap(), record(1003));
        // A stray is left where it is (no recovery), and the record still reads.
        fs::write(dir.join(new_name("passwd")), b"stray").unwrap();
        assert_eq!(read_back(&dir).unwrap(), record(1003));
        assert!(names(&dir).contains(&new_name("passwd")));
        // A marker: refused, and the new record is not finished.
        write_new(&dir, &record(1004)).unwrap();
        mark(&dir).unwrap();
        match read_back(&dir) {
            Err(StartError::Io(e)) => assert_eq!(e.kind(), ErrorKind::InvalidData),
            other => panic!("{other:?}"),
        }
        assert!(names(&dir).contains(&MARKER.to_string()));
        assert_eq!(start(&dir).unwrap(), record(1004));
    }

    /// Any one of the four files missing beside the others is damage, never "no record":
    /// `accountd` exits 5 and makes nothing.
    #[test]
    fn a_partial_record_is_an_io_error() {
        for gone in SAVED {
            let dir = temp(&format!("start-partial-{gone}"));
            save(&dir, &record(1003)).unwrap();
            fs::remove_file(dir.join(gone)).unwrap();
            match start(&dir) {
                Err(StartError::Io(e)) => assert_eq!(e.kind(), ErrorKind::NotFound, "{gone}"),
                other => panic!("{gone}: {other:?}"),
            }
            let mut left = names(&dir);
            left.sort();
            let mut want: Vec<&str> = SAVED.iter().copied().filter(|n| *n != gone).collect();
            want.sort();
            assert_eq!(left, want, "{gone}: nothing made");
        }
    }

    #[test]
    fn save_then_load_gives_the_record() {
        let dir = temp("save");
        assert_eq!(load(&dir).unwrap(), None);
        save(&dir, &record(1003)).unwrap();
        assert_eq!(names(&dir), SAVED);
        for name in FILES {
            let mode = fs::metadata(dir.join(name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
        assert_eq!(load(&dir).unwrap(), Some(record(1003)));
        save(&dir, &record(1004)).unwrap();
        assert_eq!(load(&dir).unwrap(), Some(record(1004)));
        assert_eq!(names(&dir), SAVED);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cut_before_the_marker_keeps_the_old() {
        let dir = temp("before");
        save(&dir, &record(1003)).unwrap();
        // The `.new` files written, and the cut before the marker.
        write_new(&dir, &record(1004)).unwrap();
        assert_eq!(load(&dir).unwrap(), Some(record(1003)));
        assert_eq!(names(&dir), SAVED, "the strays are removed");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cut_after_the_marker_keeps_the_new() {
        let dir = temp("after");
        save(&dir, &record(1003)).unwrap();
        // The marker synced and two renames done, and the cut before the rest.
        write_new(&dir, &record(1004)).unwrap();
        mark(&dir).unwrap();
        for name in ["passwd", "group"] {
            fs::rename(dir.join(new_name(name)), dir.join(name)).unwrap();
        }
        assert_eq!(load(&dir).unwrap(), Some(record(1004)));
        assert_eq!(
            names(&dir),
            SAVED,
            "the renames are finished, the marker gone"
        );
        assert_eq!(load(&dir).unwrap(), Some(record(1004)));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A fault at `at`: the error a full disk gives.
    fn fault_at(at: Step) -> impl Fn(Step) -> io::Result<()> {
        move |step| {
            if step == at {
                Err(io::Error::from(ErrorKind::StorageFull))
            } else {
                Ok(())
            }
        }
    }

    /// The `.new` files in `dir`.
    fn strays(dir: &Path) -> Vec<String> {
        names(dir)
            .into_iter()
            .filter(|n| n.ends_with(".new"))
            .collect()
    }

    /// Ruling R76 (review of Task 12, Important 1): a save that failed after its marker (A's
    /// `.new` files and the marker left), then a save of B cut part-way: the record read is A
    /// or B, never a mix of the two.
    #[test]
    fn a_marker_left_behind_never_mixes_two_records() {
        let dir = temp("left");
        save(&dir, &record(1003)).unwrap();
        // A's save: `.new` files and the marker, then its renames failed.
        let a = save_with(&dir, &record(1004), &fault_at(Step::Rename("passwd")));
        assert!(matches!(a, Err(SaveError::AfterMarker(_))), "{a:?}");
        // B's save, failed (or cut) after two of its files.
        let b = save_with(&dir, &record(1005), &fault_at(Step::New("hashes")));
        assert!(matches!(b, Err(SaveError::BeforeMarker(_))), "{b:?}");
        let got = load(&dir).unwrap().unwrap();
        assert!(got == record(1004) || got == record(1005), "a mix: {got:?}");
        assert_eq!(got, record(1004), "A was finished before B began");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Ruling R76: a save that fails before its marker says so and leaves no `.new` file; the
    /// last record is the one read.
    #[test]
    fn a_failure_before_the_marker_leaves_nothing() {
        for at in [
            Step::New("passwd"),
            Step::New("hashes"),
            Step::New("retired"),
        ] {
            let dir = temp("before-fail");
            save(&dir, &record(1003)).unwrap();
            let e = save_with(&dir, &record(1004), &fault_at(at));
            assert!(
                matches!(e, Err(SaveError::BeforeMarker(_))),
                "{at:?}: {e:?}"
            );
            assert_eq!(strays(&dir), Vec::<String>::new(), "{at:?}");
            assert_eq!(names(&dir), SAVED, "{at:?}");
            assert_eq!(load(&dir).unwrap(), Some(record(1003)), "{at:?}");
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Ruling R76: a save that fails at or after its marker says so; the record read then is
    /// the old or the new one, whole.
    #[test]
    fn a_failure_after_the_marker_says_so() {
        for at in [
            Step::Mark,
            Step::Rename("passwd"),
            Step::Rename("retired"),
            Step::Unmark,
        ] {
            let dir = temp("after-fail");
            save(&dir, &record(1003)).unwrap();
            let e = save_with(&dir, &record(1004), &fault_at(at));
            assert!(matches!(e, Err(SaveError::AfterMarker(_))), "{at:?}: {e:?}");
            let got = load(&dir).unwrap().unwrap();
            assert!(
                got == record(1003) || got == record(1004),
                "{at:?}: a mix: {got:?}"
            );
            assert_eq!(names(&dir), SAVED, "{at:?}");
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// The copies are the record's `passwd` and `group`, readable by anyone (an extra test).
    #[test]
    fn the_copies_are_public() {
        let dir = temp("copies");
        write_copies_in(&dir, &record(1003)).unwrap();
        write_copies_in(&dir, &record(1004)).unwrap();
        assert_eq!(names(&dir), ["group", "passwd"]);
        assert_eq!(
            fs::read_to_string(dir.join("passwd")).unwrap(),
            record(1004).passwd
        );
        assert_eq!(
            fs::read_to_string(dir.join("group")).unwrap(),
            record(1004).group
        );
        for name in ["passwd", "group"] {
            let mode = fs::metadata(dir.join(name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o644, "{name}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}

/// Optional private history, independent of the credential transaction. Newest
/// first. Refuse partial or unfamiliar records without replacing them.
pub fn history(dir: &Path) -> io::Result<Vec<sumi_proto::accounts::RecordLogin>> {
    use sumi_accounts::files::{HISTORY_BYTES_MAX, parse_login_history};
    let file = match File::open(dir.join("last-login")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut bytes = Vec::new();
    file.take((HISTORY_BYTES_MAX + 1) as u64)
        .read_to_end(&mut bytes)?;
    parse_login_history(&bytes).ok_or_else(|| ErrorKind::InvalidData.into())
}

pub fn record_login(
    dir: &Path,
    entry: sumi_proto::accounts::RecordLogin,
    active: impl Fn(u32) -> bool,
) -> io::Result<()> {
    if !entry.valid() || !active(entry.uid) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut rows = history(dir)?;
    rows.retain(|row| row.uid != entry.uid && active(row.uid));
    rows.insert(0, entry);
    rows.truncate(sumi_proto::accounts::HISTORY_LIMIT);
    let path = dir.join("last-login.new");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)?;
    let mut data = b"SLH1".to_vec();
    data.push(rows.len() as u8);
    for row in rows {
        data.extend(row.uid.to_le_bytes());
        data.extend(row.seconds.to_le_bytes());
        data.push(row.console);
    }
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    let published = dir.join("last-login");
    fs::rename(path, &published)?;
    File::open(published)?.sync_all()
}
