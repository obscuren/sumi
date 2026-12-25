//! What every disk must do, tried on the one in memory and on the Mac's. So what the tests of
//! `work` find with the first is not only so there.
use super::{
    memory::{APPS, Memory, place},
    *,
};
use crate::list::Identity;
use std::{cell::Cell, fs, path::PathBuf};

/// A folder of the Mac that goes at the end.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let name = format!("sumi-files-disk-{}", std::process::id());
        let path = fs::canonicalize(std::env::temp_dir()).unwrap().join(name);
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn id(disk: &dyn Disk, at: &Place) -> Identity {
    disk.look(at).unwrap().1.id
}

fn never() -> AtomicBool {
    AtomicBool::new(false)
}

fn copy(disk: &dyn Disk, from: &Place, to: &Place) -> Result<(), Trouble> {
    disk.copy_file(from, to, &never(), &mut |_| {})
}

/// Tries every call in the empty folder `at`.
fn keeps_its_word(disk: &dyn Disk, at: &Place) {
    let numbers = [(); 8].map(|()| disk.random().unwrap());
    let different: std::collections::BTreeSet<_> = numbers.iter().collect();
    assert_eq!(different.len(), numbers.len());
    let to = |name: &str| at.join(name).unwrap();
    let [file, folder, other] = ["file", "folder.app", "other"].map(to);
    let inside = folder.join("inside").unwrap();

    disk.write_new(&file, b"0123456789").unwrap();
    disk.make_folder(&folder, 0o700).unwrap();
    let (kind, meta) = disk.look(&file).unwrap();
    assert_eq!((kind, meta.size), (Kind::File, 10));
    assert!(meta.mtime_ns != 0 && meta.id.service != 0);
    let (kind, meta) = disk.look(&folder).unwrap();
    assert_eq!((kind, meta.mode), (Kind::App, 0o700));
    let names = |end: usize| {
        let mut names = Vec::new();
        let mut each = |name: &str| {
            names.push(name.to_owned());
            names.len() < end
        };
        disk.names(at, &mut each).unwrap();
        names.sort_unstable();
        names
    };
    assert_eq!(names(9), ["file", "folder.app"]);
    assert_eq!(names(1).len(), 1);
    let gone = disk.names(&to("nothing"), &mut |_| true);
    assert_eq!(gone, Err(Trouble::Gone));

    // A copy has the same bytes, is another file, and nobody else can read it yet.
    let moved = Cell::new(0);
    let count = &mut |bytes| moved.set(moved.get() + bytes);
    disk.copy_file(&file, &inside, &never(), count).unwrap();
    let (_, meta) = disk.look(&inside).unwrap();
    assert_eq!((meta.size, meta.mode, moved.get()), (10, 0o600, 10));
    assert_ne!(meta.id, id(disk, &file));

    // A name that is taken is not given again, whatever has it.
    let empty = to("empty");
    disk.make_folder(&empty, 0o755).unwrap();
    for taken in [&file, &folder, &empty] {
        let before = disk.look(taken).unwrap();
        let no = Err(Trouble::Exists);
        assert_eq!(disk.make_folder(taken, 0o755), no);
        assert_eq!(copy(disk, &inside, taken), no);
        assert_eq!(disk.write_new(taken, b"new"), no);
        assert_eq!(disk.rename_new(&inside, taken), no);
        assert_eq!(disk.look(taken).unwrap(), before);
    }
    assert_eq!(disk.rename_new(&folder, &empty), Err(Trouble::Exists));
    assert_eq!(disk.look(&inside).unwrap().1.size, 10);

    // One that is too long is not read in part.
    assert_eq!(disk.read(&file, 10).unwrap(), b"0123456789");
    assert_eq!(disk.read(&file, 9), Err(Trouble::NotPossible));
    assert_eq!(disk.read(&empty, 9), Err(Trouble::NotPossible));
    assert_eq!(disk.read(&to("nothing"), 9), Err(Trouble::Gone));

    // A rename keeps the file, also into another folder.
    let before = id(disk, &file);
    disk.rename_new(&file, &empty.join("moved").unwrap())
        .unwrap();
    disk.rename_new(&empty.join("moved").unwrap(), &other)
        .unwrap();
    assert_eq!(id(disk, &other), before);
    assert_eq!(disk.look(&file), Err(Trouble::Gone));
    assert_eq!(disk.rename_new(&file, &to("x")), Err(Trouble::Gone));

    // It changes nothing about what gets the name, also not the time of a folder.
    let state = |at: &Place| {
        let (_, meta) = disk.look(at).unwrap();
        (meta.id, meta.size, meta.mtime_ns, meta.mode)
    };
    let moved = empty.join("moved").unwrap();
    for thing in [&other, &folder] {
        let before = state(thing);
        disk.rename_new(thing, &moved).unwrap();
        assert_eq!(state(&moved), before);
        disk.rename_new(&moved, thing).unwrap();
    }

    // Mode and time together, also if the mode then forbids to open the file.
    disk.set(&other, Some(0o440), Some(1_000_000_000)).unwrap();
    let (_, meta) = disk.look(&other).unwrap();
    assert_eq!((meta.mode, meta.mtime_ns), (0o440, 1_000_000_000));
    disk.set(&inside, Some(0), Some(1_000_000_000)).unwrap();
    disk.set(&inside, Some(0o600), None).unwrap();
    assert_eq!(disk.look(&inside).unwrap().1.mtime_ns, 1_000_000_000);
    disk.set(&empty, Some(0o711), None).unwrap();
    assert_eq!(disk.look(&empty).unwrap().1.mode, 0o711);
    assert_eq!(disk.set(&empty, None, Some(1)), Err(Trouble::NotPossible));

    disk.sync(&other).unwrap();
    assert_eq!(disk.sync(&empty), Err(Trouble::NotPossible));

    // Each removes only its own kind, and a folder only when it is empty.
    assert_eq!(disk.remove_folder(&folder), Err(Trouble::Exists));
    assert_eq!(disk.remove_folder(&other), Err(Trouble::NotPossible));
    assert_eq!(disk.remove_file(&empty), Err(Trouble::NotPossible));
    assert_eq!(disk.look(&inside).unwrap().1.size, 10);
    disk.remove_file(&inside).unwrap();
    disk.remove_folder(&folder).unwrap();
    disk.remove_folder(&empty).unwrap();
    assert_eq!(disk.remove_file(&inside), Err(Trouble::Gone));

    // A copy that is stopped leaves nothing, and one of a folder does not begin.
    let stopped = disk.copy_file(&other, &file, &AtomicBool::new(true), &mut |_| {});
    assert_eq!(stopped, Err(Trouble::Cancelled));
    assert_eq!(copy(disk, at, &file), Err(Trouble::NotPossible));
    assert_eq!(copy(disk, &to("nothing"), &file), Err(Trouble::Gone));
    assert_eq!(names(9), ["other"]);

    // A folder without the right to write takes nothing and gives nothing away.
    let closed = to("closed");
    disk.make_folder(&closed, 0o755).unwrap();
    copy(disk, &other, &closed.join("in").unwrap()).unwrap();
    disk.set(&closed, Some(0o555), None).unwrap();
    let no = Err(Trouble::NotAllowed);
    assert_eq!(copy(disk, &other, &closed.join("new").unwrap()), no);
    assert_eq!(disk.remove_file(&closed.join("in").unwrap()), no);
    assert_eq!(disk.rename_new(&closed.join("in").unwrap(), &file), no);
    disk.set(&closed, Some(0o755), None).unwrap();
}

#[test]
fn the_disk_in_memory_keeps_its_word() {
    let disk = Memory::new();
    keeps_its_word(&disk, &place(APPS));
}

#[test]
fn the_disk_of_the_mac_keeps_its_word() {
    let temp = Temp::new();
    let at = place(temp.0.to_str().unwrap());
    let disk = Volumes::new(at.clone());
    assert_eq!(disk.home(), &at);
    keeps_its_word(&disk, &at);
    // A link is itself, and not what it shows.
    let to = |name: &str| at.join(name).unwrap();
    std::os::unix::fs::symlink("other", temp.0.join("link")).unwrap();
    disk.copy_link(&to("link"), &to("second")).unwrap();
    assert_eq!(disk.look(&to("second")).unwrap().0, Kind::Link);
    assert_eq!(
        disk.copy_link(&to("link"), &to("second")),
        Err(Trouble::Exists)
    );
    let not = Err(Trouble::NotPossible);
    std::os::unix::fs::symlink(".", temp.0.join("around")).unwrap();
    let names = disk.names(&to("around"), &mut |_| true);
    assert_eq!(names, Err(Trouble::Gone));
    disk.remove_file(&to("around")).unwrap();
    assert_eq!(copy(&disk, &to("link"), &to("file")), not);
    assert_eq!(disk.set(&to("link"), Some(0o600), None), not);
    disk.remove_file(&to("link")).unwrap();
    assert_eq!(disk.look(&to("other")).unwrap().1.size, 10);
}
