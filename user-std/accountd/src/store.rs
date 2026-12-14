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
//! **At start** ([`load`]): with the marker there, every `NAME.new` there is the new record's
//! (they were all written before the marker was made): each is renamed over `NAME` (the ones
//! renamed already are not there), then the marker is removed. Without it, any `NAME.new` is a
//! stray of a change cut before its marker, and is removed: the four `NAME` are the last record
//! saved. A record whose files are half old and half new is never read.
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
/// The storage files, in the order they are written.
pub const FILES: [&str; 4] = ["passwd", "group", "hashes", "retired"];
/// The marker: present, every `NAME.new` there is the new record's.
pub const MARKER: &str = "new.ready";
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
/// the hash file: no copy of it is left in freed memory, as `accountd`'s read of `/boot`'s).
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

/// C4 step 1: each `NAME.new` of `record`.
pub(crate) fn write_new(dir: &Path, record: &Record) -> io::Result<()> {
    let texts: [&str; 4] = [
        &record.passwd,
        &record.group,
        &record.hashes,
        &record.retired,
    ];
    for (name, text) in FILES.iter().zip(texts) {
        write_file(&dir.join(new_name(name)), text.as_bytes(), PRIVATE)?;
    }
    Ok(())
}

/// C4 steps 2 and 3: the empty marker, synced (one commit of the whole pool on Kura).
pub(crate) fn mark(dir: &Path) -> io::Result<()> {
    let marker = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(PRIVATE)
        .open(dir.join(MARKER))?;
    marker.sync_all()
}

/// C4 steps 4 and 5, and the start's recovery: each `NAME.new` there renamed over `NAME`, then
/// the marker removed.
pub(crate) fn finish(dir: &Path) -> io::Result<()> {
    for name in FILES {
        let new = dir.join(new_name(name));
        if present(&new)? {
            fs::rename(&new, dir.join(name))?;
        }
    }
    remove(&dir.join(MARKER))
}

/// Saves `record` in `dir` by C4's sequence (see the module docs). An error leaves the last
/// record saved as the one [`load`] reads, or `record` once the marker was synced.
pub fn save(dir: &Path, record: &Record) -> io::Result<()> {
    write_new(dir, record)?;
    mark(dir)?;
    finish(dir)
}

/// The record in `dir` after the start's recovery (see the module docs): `None` if there is
/// none (no `passwd`: a pool made before phase 10 stage 3's seed, or one in RAM).
pub fn load(dir: &Path) -> io::Result<Option<Texts>> {
    if present(&dir.join(MARKER))? {
        finish(dir)?;
    } else {
        for name in FILES {
            remove(&dir.join(new_name(name)))?;
        }
    }
    if !present(&dir.join(FILES[0]))? {
        return Ok(None);
    }
    let text = |name: &str| read_file(&dir.join(name));
    Ok(Some(Record {
        passwd: text("passwd")?.to_string(),
        group: text("group")?.to_string(),
        hashes: text("hashes")?,
        retired: text("retired")?.to_string(),
    }))
}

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
