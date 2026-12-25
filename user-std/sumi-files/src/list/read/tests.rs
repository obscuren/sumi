use super::*;
use crate::list::{Identity, Listing};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
};

/// What was done, in order, by the reader and by the ones it talks to.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Did {
    Names,
    Look(String),
    First,
    Tell(Change),
}

#[derive(Default)]
struct Log {
    did: RefCell<Vec<Did>>,
    /// After how many of these the person leaves the folder.
    stops: Cell<Option<usize>>,
}

impl Log {
    fn add(&self, did: Did) {
        self.did.borrow_mut().push(did);
    }

    fn stopped(&self) -> bool {
        self.stops
            .get()
            .is_some_and(|n| self.did.borrow().len() >= n)
    }
}

/// A folder that a test makes up.
struct Fake {
    names: Result<Vec<(String, Kind)>, Trouble>,
    look: fn(&str) -> Result<(Kind, Meta), Trouble>,
    silent_at: Option<&'static str>,
    silent: bool,
    log: Rc<Log>,
}

impl Folder for Fake {
    fn names(&mut self) -> Result<Vec<(String, Kind)>, Trouble> {
        self.log.add(Did::Names);
        self.names.clone()
    }

    fn look(&mut self, name: &str) -> Result<(Kind, Meta), Trouble> {
        self.log.add(Did::Look(name.to_owned()));
        if self.silent_at == Some(name) {
            self.silent = true;
            return Err(Trouble::NotAnswered);
        }
        (self.look)(name)
    }

    fn silent(&self) -> bool {
        self.silent
    }
}

const META: Meta = Meta {
    size: 1,
    mtime_ns: 2,
    mode: 0o644,
    id: Identity {
        service: 1,
        file: 1,
    },
};

/// Files with the names `000`, `001` and so on, given in the wrong order.
fn numbered(count: usize) -> Fake {
    Fake {
        names: Ok((0..count)
            .rev()
            .map(|n| (format!("{n:03}"), Kind::File))
            .collect()),
        look: |_| Ok((Kind::File, META)),
        silent_at: None,
        silent: false,
        log: Rc::default(),
    }
}

fn run(fake: &mut Fake, first: &[&str], stops: Option<usize>) -> (Vec<Did>, Result<(), Trouble>) {
    let log = fake.log.clone();
    log.stops.set(stops);
    let result = from(
        fake,
        &|| {
            log.add(Did::First);
            first.iter().map(|&n| n.to_owned()).collect()
        },
        &|| log.stopped(),
        &mut |change| log.add(Did::Tell(change)),
    );
    (log.did.take(), result)
}

fn told(did: &[Did]) -> Vec<&Change> {
    did.iter()
        .filter_map(|d| match d {
            Did::Tell(change) => Some(change),
            _ => None,
        })
        .collect()
}

/// The names in each [`Change::Meta`].
fn pieces(did: &[Did]) -> Vec<Vec<&str>> {
    told(did)
        .into_iter()
        .filter_map(|c| match c {
            Change::Meta(all) => Some(all.iter().map(|(n, _)| n.as_str()).collect()),
            _ => None,
        })
        .collect()
}

#[test]
fn all_names_come_first_then_sizes_in_pieces() {
    let (did, result) = run(&mut numbered(150), &[], None);
    assert_eq!(result, Ok(()));
    assert_eq!(did[0], Did::Names);
    assert!(matches!(&did[1], Did::Tell(Change::Names(n)) if n.len() == 150));
    let pieces = pieces(&did);
    assert_eq!(
        pieces.iter().map(Vec::len).collect::<Vec<_>>(),
        [64, 64, 22]
    );
    // As the rows are, by name, and each once.
    let all: Vec<_> = (0..150).map(|n| format!("{n:03}")).collect();
    assert_eq!(pieces.concat(), all);
    // The rows on screen are looked at before each piece.
    let firsts = did.iter().enumerate().filter(|(_, d)| **d == Did::First);
    let at: Vec<_> = firsts.map(|(i, _)| i).collect();
    assert_eq!(at, [2, 2 + 66, 2 + 2 * 66]);
}

#[test]
fn the_rows_on_screen_come_before_the_others() {
    // One of them twice, and one that is no longer in the folder.
    let (did, _) = run(&mut numbered(100), &["090", "gone", "080", "090"], None);
    let pieces = pieces(&did);
    assert_eq!(pieces[0][..4], ["090", "080", "000", "001"]);
    let mut all = pieces.concat();
    all.sort();
    all.dedup();
    assert_eq!((all.len(), pieces.concat().len()), (100, 100));
}

#[test]
fn more_rows_on_screen_than_a_piece_are_no_harm() {
    let names: Vec<_> = (100..200).map(|n| format!("{n:03}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let (did, _) = run(&mut numbered(300), &names, None);
    let pieces = pieces(&did);
    assert_eq!(pieces.concat()[..100], names);
    assert_eq!(pieces.iter().map(Vec::len).max(), Some(64));
    assert_eq!(pieces.concat().len(), 300);
}

#[test]
fn a_stopped_read_tells_nothing_more() {
    let mut fake = numbered(70);
    fake.look = |name| match name {
        "003" => Err(Trouble::Gone),
        "004" | "065" => Ok((Kind::Folder, META)),
        _ => Ok((Kind::File, META)),
    };
    let (all, _) = run(&mut fake, &["066"], None);
    assert_eq!(told(&all).len(), 5, "names, two other kinds, two pieces");
    for stops in 0..=all.len() {
        let (did, result) = run(&mut fake, &["066"], Some(stops));
        assert_eq!(result, Ok(()));
        // Nothing at all is done after it, so a slow disk is not asked for nothing.
        assert_eq!(did, all[..stops], "after {stops}");
    }
}

#[test]
fn an_entry_can_go_between_its_name_and_its_size() {
    let mut fake = numbered(4);
    fake.look = |name| match name {
        "001" => Err(Trouble::Gone),
        "002" => Err(Trouble::NotAllowed),
        _ => Ok((Kind::File, META)),
    };
    let (did, result) = run(&mut fake, &[], None);
    assert_eq!(result, Ok(()));
    let mut list = Listing::new();
    for change in told(&did) {
        list.apply(change.clone());
    }
    let rows: Vec<_> = (0..list.len())
        .map(|i| (&*list.at(i).name, list.at(i).meta.is_some()))
        .collect();
    assert_eq!(rows, [("000", true), ("002", false), ("003", true)]);
    assert_eq!(list.waiting(), 0);
}

#[test]
fn a_folder_in_the_place_of_a_file_is_told_before_its_size() {
    let mut fake = numbered(2);
    fake.look = |name| match name {
        "001" => Ok((Kind::Folder, META)),
        _ => Ok((Kind::File, META)),
    };
    let (did, _) = run(&mut fake, &[], None);
    let told = told(&did);
    assert_eq!(*told[1], Change::Added("001".into(), Kind::Folder));
    assert!(matches!(told[2], Change::Meta(all) if all.len() == 2));
}

#[test]
fn a_service_that_is_silent_is_not_asked_again() {
    let mut fake = numbered(200);
    fake.silent_at = Some("070");
    let (did, result) = run(&mut fake, &[], None);
    assert_eq!(result, Ok(()));
    let looks = did.iter().filter(|d| matches!(d, Did::Look(_))).count();
    assert_eq!(looks, 71);
    // But each name gets its answer, so nothing waits for good.
    let mut list = Listing::new();
    for change in told(&did) {
        list.apply(change.clone());
    }
    assert_eq!((list.len(), list.waiting()), (200, 0));
    assert!(list.at(69).meta.is_some() && list.at(70).meta.is_none());
}

#[test]
fn a_folder_that_is_not_read_tells_nothing() {
    for why in [Trouble::NotAllowed, Trouble::Gone, Trouble::NotAnswered] {
        let mut fake = numbered(0);
        fake.names = Err(why);
        let (did, result) = run(&mut fake, &[], None);
        assert_eq!((did, result), (vec![Did::Names], Err(why)));
    }
    // An empty one is told, and is no error.
    let (did, result) = run(&mut numbered(0), &[], None);
    assert_eq!(did, [Did::Names, Did::Tell(Change::Names(vec![]))]);
    assert_eq!(result, Ok(()));
}

/// A folder on the disk of this Mac, gone after the test.
struct Temp(std::path::PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("sumi-files-{}-{name}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn place(&self) -> Place {
        let root = Place::root();
        Place::parse(self.0.to_str().unwrap(), &root, &root).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn listed(place: &Place) -> Result<Listing, Trouble> {
    let mut list = Listing::new();
    read(place, &Vec::new, &|| false, &mut |c| list.apply(c))?;
    Ok(list)
}

#[test]
fn a_real_folder_is_read() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let temp = Temp::new("real");
    let odd = "line\nturned\u{202e}";
    fs::write(temp.0.join(odd), b"12345").unwrap();
    fs::set_permissions(temp.0.join(odd), fs::Permissions::from_mode(0o640)).unwrap();
    fs::create_dir(temp.0.join("Notes.app")).unwrap();
    fs::create_dir(temp.0.join("sub")).unwrap();
    // It goes nowhere, and is there all the same.
    std::os::unix::fs::symlink("nowhere", temp.0.join("link")).unwrap();
    let list = listed(&temp.place()).unwrap();
    let rows: Vec<_> = (0..list.len()).map(|i| list.at(i)).collect();
    let kinds: Vec<_> = rows.iter().map(|e| (&*e.name, e.kind)).collect();
    assert_eq!(
        kinds,
        [
            ("sub", Kind::Folder),
            (odd, Kind::File),
            ("link", Kind::Link),
            ("Notes.app", Kind::App),
        ]
    );
    let metas: Vec<_> = rows.iter().map(|e| e.meta.unwrap()).collect();
    assert_eq!((metas[1].size, metas[1].mode), (5, 0o640));
    let modified = fs::metadata(temp.0.join(odd)).unwrap().modified().unwrap();
    let since = modified.duration_since(std::time::UNIX_EPOCH).unwrap();
    assert_eq!(u128::from(metas[1].mtime_ns), since.as_nanos());
    assert!(metas.iter().all(|m| m.id.service == metas[0].id.service));
    assert!(metas[0].id.file != metas[1].id.file && metas[0].id.service != 0);
}

#[test]
fn a_real_folder_says_why_it_is_not_read() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let temp = Temp::new("closed");
    let sub = temp.0.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(temp.0.join("file"), b"").unwrap();
    let at = |name| listed(&temp.place().join(name).unwrap()).unwrap_err();
    assert_eq!(at("nothing"), Trouble::Gone);
    assert_eq!(at("file"), Trouble::Gone);
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
    let closed = at("sub");
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(closed, Trouble::NotAllowed);
}

#[test]
fn an_error_of_the_macs_disk_is_told_as_one() {
    let error = |number| trouble(io::Error::from_raw_os_error(number));
    // EIO, and ETIMEDOUT.
    assert_eq!(error(5), Trouble::Damaged);
    assert_eq!(error(60), Trouble::NotAnswered);
}
