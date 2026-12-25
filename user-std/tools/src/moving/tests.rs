use super::*;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::rc::Rc;
use sumi_files::disk::memory::{APPS, Call, HOME, Memory, TMP, place};

/// A move from one volume to another.
struct Move {
    from: &'static str,
    to: &'static str,
    /// What is there before, but for the empty folders in `empty`.
    files: &'static [(&'static str, &'static str)],
    empty: &'static [&'static str],
}

const MOVES: [Move; 5] = [
    Move {
        from: "/apps/a",
        to: "/home/me/b",
        files: &[("/apps/a", "a text")],
        empty: &[],
    },
    // There is one already.
    Move {
        from: "/apps/a",
        to: "/home/me/a",
        files: &[("/apps/a", "a text"), ("/home/me/a", "older")],
        empty: &[],
    },
    // What has the name of the source there is another file.
    Move {
        from: "/home/me/a",
        to: "/tmp/b",
        files: &[
            ("/home/me/a", "a text"),
            ("/tmp/b", "the one that was there"),
            ("/tmp/a", "not asked about"),
        ],
        empty: &[],
    },
    Move {
        from: "/home/me/trip",
        to: "/apps/trip",
        files: &[
            ("/home/me/trip/a.txt", "one"),
            ("/home/me/trip/b/c.txt", "two two"),
            ("/home/me/trip/z.txt", "three"),
        ],
        empty: &["/home/me/trip/e"],
    },
    // Into an empty folder that has the name.
    Move {
        from: "/tmp/trip",
        to: "/home/me/new",
        files: &[("/tmp/trip/a.txt", "one"), ("/tmp/trip/b/c.txt", "two two")],
        empty: &["/home/me/new"],
    },
];

type Lines = Vec<(PathBuf, String)>;

fn volume(path: &str) -> &'static str {
    let volumes = [HOME, APPS, TMP];
    volumes.into_iter().find(|at| path.starts_with(at)).unwrap()
}

fn error(trouble: Trouble) -> io::Error {
    match trouble {
        Trouble::NotAllowed => ErrorKind::PermissionDenied,
        Trouble::Gone => ErrorKind::NotFound,
        Trouble::NotAnswered => ErrorKind::TimedOut,
        Trouble::Exists => ErrorKind::AlreadyExists,
        Trouble::Full => ErrorKind::StorageFull,
        Trouble::OtherVolume => ErrorKind::CrossesDevices,
        Trouble::NotPossible => ErrorKind::Unsupported,
        Trouble::Damaged | Trouble::Cancelled => ErrorKind::Other,
    }
    .into()
}

/// A rename that replaces, as the services of Sumi do it: a file by a file and an empty folder by a
/// folder, in one step, which is taken back as one too. With `unheard` its answer is lost.
fn replace(disk: &Memory, unheard: &Cell<bool>, from: &Place, to: &Place) -> io::Result<()> {
    let old = disk.meta(to.as_str());
    let named = disk.rename_new(from, to);
    let unheard = unheard.take();
    let Some((old, _)) = old else {
        return named.map_err(error);
    };
    match named {
        Err(Trouble::Exists) => {}
        Err(Trouble::NotAnswered) if unheard => {}
        named => return named.map_err(error),
    }
    let folder = |kind| matches!(kind, Kind::Folder | Kind::App);
    let (new, _) = disk.meta(from.as_str()).unwrap();
    let below = to.as_str().to_owned() + "/";
    let empty = disk
        .all()
        .keys()
        .filter(|at| at.starts_with(&below))
        .count()
        == 1;
    match (folder(new), folder(old)) {
        (true, false) => return Err(ErrorKind::NotADirectory.into()),
        (false, true) => return Err(ErrorKind::InvalidInput.into()),
        (true, true) if !empty => return Err(ErrorKind::DirectoryNotEmpty.into()),
        _ => {}
    }
    disk.take(to.as_str());
    let restarts = disk.restarts.replace(false);
    disk.rename(from.as_str(), to.as_str());
    disk.restarts.set(restarts);
    if unheard {
        return Err(error(Trouble::NotAnswered));
    }
    Ok(())
}

impl Move {
    fn disk(&self) -> Memory {
        let disk = with(self.files);
        for at in self.empty {
            disk.folder(at);
        }
        disk.keep();
        disk.restarts.set(true);
        disk
    }

    fn run(&self, disk: &Memory) -> Lines {
        go(disk, self.from, self.to)
    }

    /// The files that are to move: where each is below the source, and its text.
    fn moves(&self) -> impl Iterator<Item = (&str, &str)> {
        let files = self.files.iter();
        files.filter_map(|(at, text)| Some((at.strip_prefix(self.from)?, *text)))
    }

    /// Whether the whole of it is at `at`.
    fn is_at(&self, at: &str, all: &BTreeMap<String, String>) -> bool {
        self.moves()
            .all(|(below, text)| all.get(&format!("{at}{below}")).is_some_and(|t| t == text))
    }

    /// Looks whether each file is whole under a name that a person finds, and whether each other one
    /// is as it was or replaced by a whole one.
    fn check(&self, all: &BTreeMap<String, String>, when: &str) {
        for (below, text) in self.moves() {
            let whole = [self.from, self.to]
                .iter()
                .any(|at| all.get(&format!("{at}{below}")).is_some_and(|t| t == text));
            assert!(whole, "{when}: {below:?} is nowhere: {all:#?}");
        }
        let new = |at: &str| {
            let below = at.strip_prefix(self.to)?;
            self.moves()
                .find(|(b, _)| *b == below)
                .map(|(_, text)| text)
        };
        for (at, text) in self
            .files
            .iter()
            .filter(|(at, _)| !at.starts_with(self.from))
        {
            let now = all.get(*at).map(String::as_str);
            let good = now == Some(*text) || now.is_some() && now == new(at);
            assert!(good, "{when}: {at} is {now:?}");
        }
        for (at, now) in all {
            let old = self
                .files
                .iter()
                .any(|(old, text)| old == at && text == now);
            let good = at.ends_with('/') || at.contains(".part-") || old;
            assert!(good || new(at) == Some(now), "{when}: {at} is only {now:?}");
        }
    }

    /// The same now, and after a loss of power in one of the two volumes or in both.
    fn check_all(&self, disk: &Memory, when: &str) {
        let [a, b] = [self.from, self.to].map(volume);
        for lost in [&[][..], &[a], &[b], &[a, b]] {
            let all = disk.all_after(lost);
            self.check(&all, &format!("{when}, power lost in {lost:?}"));
        }
    }

    /// Runs it, and somebody does `what` before one step: before the first one, then before the
    /// second, and so on to the end.
    fn at_each_step(
        &self,
        what: &str,
        does: impl Fn(&Memory, &Call, &Cell<bool>) -> Option<Trouble> + Clone + 'static,
    ) {
        for step in 0.. {
            let disk = self.disk();
            let (mut count, does) = (0, does.clone());
            let unheard = Rc::new(Cell::new(false));
            let done = Rc::new(Cell::new(None));
            let (hears, did) = (unheard.clone(), done.clone());
            disk.before(move |disk, call| {
                count += 1;
                if count != step + 1 {
                    return None;
                }
                did.set(Some(format!("{call:?}")));
                does(disk, call, &hears)
            });
            let lines = go_unheard(&disk, &unheard, self.from, self.to);
            let Some(call) = done.take() else {
                assert!(step > 10, "only {step} steps");
                return;
            };
            disk.quiet();
            let when = format!(
                "{} to {}: {what} before step {step}, {call}",
                self.from, self.to
            );
            self.check_all(&disk, &when);
            // If nothing was said, all of it is at its new place, and stays there.
            let kept = disk.all_after(&[volume(self.to)]);
            let good = !lines.is_empty() || self.is_at(self.to, &kept);
            assert!(good, "{when}: said to be moved: {kept:#?}");
        }
    }
}

fn go(disk: &Memory, from: &str, to: &str) -> Lines {
    go_unheard(disk, &Cell::default(), from, to)
}

fn go_unheard(disk: &Memory, unheard: &Cell<bool>, from: &str, to: &str) -> Lines {
    let replace = |from: &Place, to: &Place| replace(disk, unheard, from, to);
    no_advice(across(
        disk,
        &replace,
        &same(disk),
        &named(from),
        &named(to),
    ))
}

/// No line may tell a person to remove something: `mv` does not know what others did meanwhile, and
/// what it means can be the only good copy.
fn no_advice(told: Lines) -> Lines {
    for (_, what) in &told {
        let rest = what
            .replace("compare before you remove anything", "")
            .replace("look there before you remove anything", "")
            .replace("an unfinished copy that could not be removed", "");
        assert!(
            !rest.contains("remove") && !rest.contains("delete"),
            "{what}"
        );
    }
    told
}

fn go_same(disk: &Memory, same: Same<'_>, from: &str, to: &str) -> Lines {
    let unheard = Cell::default();
    let replace = |from: &Place, to: &Place| replace(disk, &unheard, from, to);
    no_advice(across(disk, &replace, same, &named(from), &named(to)))
}

fn named(at: &str) -> Named<'_> {
    Named {
        typed: Path::new(at),
        place: place(at),
    }
}

fn same(disk: &Memory) -> impl Fn(&Place, &Place) -> io::Result<bool> {
    move |a, b| {
        let text = |at: &Place| disk.text(at.as_str()).ok_or(ErrorKind::NotFound);
        Ok(text(a)? == text(b)?)
    }
}

fn lines(lines: &[(&str, &str)]) -> Lines {
    let lines = lines.iter();
    lines
        .map(|(at, what)| (at.into(), (*what).into()))
        .collect()
}

fn with(files: &[(&str, &str)]) -> Memory {
    let disk = Memory::new();
    for (at, text) in files {
        disk.put(at, text);
    }
    disk
}

#[test]
fn a_move_to_another_volume_moves_all_of_it() {
    for one in &MOVES {
        let disk = one.disk();
        assert_eq!(one.run(&disk), lines(&[]), "{}", one.from);
        let all = disk.all();
        assert!(one.is_at(one.to, &all), "{all:#?}");
        assert!(!all.keys().any(|at| at.starts_with(one.from)), "{all:#?}");
        assert!(!all.keys().any(|at| at.contains(".part-")), "{all:#?}");
        one.check_all(&disk, "at the end");
    }
}

#[test]
fn a_stop_at_any_step_costs_no_file() {
    for one in &MOVES {
        for step in 0.. {
            let disk = one.disk();
            disk.stop.set(Some(step));
            let lines = one.run(&disk);
            let steps = disk.calls.borrow().len();
            disk.quiet();
            one.check_all(&disk, &format!("{}: stop at step {step}", one.from));
            if lines.is_empty() {
                break;
            }
            assert_eq!(steps, step, "{lines:?}");
        }
    }
}

/// A service that ends has lost what it did since it last wrote to its disk.
#[test]
fn a_service_that_falls_back_at_any_step_costs_no_file() {
    for one in &MOVES {
        for at in [one.from, one.to].map(volume) {
            for changes in [1, 2, 3, 5, 64] {
                one.at_each_step(&format!("{at} loses {changes}"), move |disk, _, _| {
                    disk.restart(at, changes);
                    None
                });
            }
        }
    }
}

#[test]
fn a_failure_at_any_step_costs_no_file() {
    use Trouble::{Damaged, Exists, Full, Gone, NotAllowed, NotAnswered, NotPossible, OtherVolume};
    for one in &MOVES {
        for trouble in [
            NotAllowed,
            Gone,
            NotAnswered,
            Damaged,
            Exists,
            Full,
            OtherVolume,
            NotPossible,
        ] {
            // A rename that replaces never says that.
            let does = move |_: &_, call: &_, _: &_| {
                let never = trouble == Exists && matches!(call, Call::RenameNew(..));
                (!never).then_some(trouble)
            };
            one.at_each_step(&format!("{trouble:?}"), does);
        }
    }
}

#[test]
fn an_answer_that_is_lost_at_any_step_costs_no_file() {
    for one in &MOVES {
        one.at_each_step("no answer", |disk, call, unheard| {
            disk.deaf.set(true);
            unheard.set(matches!(call, Call::RenameNew(..)));
            None
        });
    }
}

/// A file that is written or added in the source while it moves is never lost. Only between the last
/// look at a file and its removal it can be, as nothing can be done in one step there.
#[test]
fn what_changes_in_the_source_at_any_step_survives() {
    for one in &MOVES {
        let mut files = one.files.iter().filter(|(at, _)| at.starts_with(one.from));
        let written = files.next().unwrap().0;
        let added = (written != one.from).then(|| format!("{}/added", one.from));
        for path in [written.to_owned()].into_iter().chain(added) {
            for step in 0.. {
                let disk = one.disk();
                let (mut count, at) = (0, path.clone());
                let did = Rc::new(Cell::new(false));
                let does = did.clone();
                disk.before(move |disk, call| {
                    count += 1;
                    let above = place(&at).parent().unwrap();
                    if count == step + 1
                        && *call != Call::RemoveFile(place(&at))
                        && disk.meta(above.as_str()).is_some()
                    {
                        disk.put(&at, "written meanwhile");
                        does.set(true);
                    }
                    None
                });
                let lines = one.run(&disk);
                let all = disk.all();
                let there = all.values().any(|text| text == "written meanwhile");
                let when = format!("{path} before step {step}");
                assert_eq!(there, did.get(), "{when}: {lines:?} {all:#?}");
                if disk.calls.borrow().len() <= step {
                    break;
                }
            }
        }
    }
}

/// Said when a copy is left behind. It is one line for all, as nobody knows what others did.
fn stays(copy: &str) -> String {
    format!(
        "not moved completely, what was copied is at {copy} and some of it can be only there: \
         compare before you remove anything"
    )
}

/// Said when the copy got its name, and nobody could look for it at the end.
fn went(copy: &str) -> String {
    format!(
        "what was copied went to {copy} and can be only there now: look there before you remove \
         anything"
    )
}

/// `run` cannot say which of the two it was.
const NEITHER: &str = "changed while it was moved, or its copy is not whole";

#[test]
fn a_source_that_changed_stays_and_is_named() {
    let one = &MOVES[3];
    let disk = one.disk();
    disk.before(|disk, call| {
        if matches!(call, Call::RenameNew(..)) {
            disk.put("/home/me/trip/b/c.txt", "newer");
        }
        None
    });
    let said = [
        ("/home/me/trip/b/c.txt", NEITHER),
        ("/home/me/trip", &stays("/apps/trip")),
    ];
    assert_eq!(one.run(&disk), lines(&said));
    assert_eq!(disk.text("/home/me/trip/a.txt").unwrap(), "one");
    assert_eq!(disk.text("/home/me/trip/b/c.txt").unwrap(), "newer");
    assert_eq!(disk.text("/apps/trip/b/c.txt").unwrap(), "two two");
}

/// The disk says that it did not keep the copy: nothing is there but what was.
#[test]
fn a_disk_that_does_not_keep_the_copy_leaves_the_source() {
    let one = &MOVES[1];
    let disk = one.disk();
    let before = disk.all();
    disk.before(|_, call| matches!(call, Call::Sync(_)).then_some(Trouble::Damaged));
    let said = lines(&[("/home/me/a", "the disk has an error")]);
    assert_eq!(one.run(&disk), said);
    assert_eq!(disk.all(), before);
}

#[test]
fn what_cannot_be_read_keeps_the_whole_source() {
    let one = &MOVES[3];
    let disk = one.disk();
    disk.set_mode("/home/me/trip/b/c.txt", 0);
    let said = [
        ("/home/me/trip/b/c.txt", "permission denied"),
        ("/home/me/trip", &stays("/apps/trip")),
    ];
    assert_eq!(one.run(&disk), lines(&said));
    assert!(one.is_at("/home/me/trip", &disk.all()));
    assert_eq!(disk.text("/apps/trip/b/c.txt"), None);
}

/// As within one volume, where the service refuses these. Nothing is copied for it.
#[test]
fn what_cannot_be_replaced_is_refused_before_anything_is_copied() {
    for (from, to, why) in [
        ("/apps/t", "/home/me/full", "not empty"),
        ("/apps/t", "/home/me/file", "not a directory"),
        ("/apps/t/x", "/home/me/full", "is a directory"),
        ("/apps/t/x", "/home/me/none", "is a directory"),
    ] {
        let disk = with(&[
            ("/apps/t/x", "X"),
            ("/home/me/full/x", "older"),
            ("/home/me/file", "file"),
        ]);
        disk.folder("/home/me/none");
        let before = disk.all();
        assert_eq!(go(&disk, from, to), lines(&[(from, why)]));
        assert_eq!(disk.all(), before);
        let copies = |call: &Call| matches!(call, Call::CopyFile(..) | Call::MakeFolder(_));
        assert!(!disk.calls.borrow().iter().any(copies));
    }
}

/// Somebody puts something into the folder after the first look at it.
#[test]
fn a_folder_that_filled_up_meanwhile_is_not_replaced() {
    let one = &MOVES[4];
    let disk = one.disk();
    disk.before(|disk, call| {
        if matches!(call, Call::RenameNew(..)) {
            disk.put("/home/me/new/theirs", "theirs");
        }
        None
    });
    assert_eq!(one.run(&disk), lines(&[("/tmp/trip", "not empty")]));
    let all = disk.all();
    assert!(one.is_at("/tmp/trip", &all));
    assert_eq!(disk.text("/home/me/new/theirs").unwrap(), "theirs");
    assert!(!all.keys().any(|at| at.contains(".part-")), "{all:#?}");
    let renames = |call: &&Call| matches!(call, Call::RenameNew(..));
    assert_eq!(disk.calls.borrow().iter().filter(renames).count(), 1);
}

#[test]
fn a_failure_is_told_with_the_place_that_it_is_about() {
    let disk = with(&[("/apps/a", "a text")]);
    let go = |from, to| go(&disk, from, to);
    let nope = lines(&[("/apps/nope", "not found")]);
    assert_eq!(go("/apps/nope", "/home/me/a"), nope);
    let no = lines(&[("/home/me/no/a", "not found")]);
    assert_eq!(go("/apps/a", "/home/me/no/a"), no);
    disk.set_mode(HOME, 0o500);
    let denied = lines(&[("/home/me/a", "permission denied")]);
    assert_eq!(go("/apps/a", "/home/me/a"), denied);
    disk.set_mode(HOME, 0o755);
    disk.room.set(3);
    let full = lines(&[("/home/me/a", "no space")]);
    assert_eq!(go("/apps/a", "/home/me/a"), full);
    assert_eq!(disk.text("/apps/a").unwrap(), "a text");
    assert_eq!(disk.text("/home/me/a"), None);
}

/// What somebody does before a step, or what the step says instead of being done.
type Fault = fn(&Memory, &Call) -> Option<Trouble>;

/// Whether the copy of a file was tried already, and now something is looked at.
fn looks_after_copy(disk: &Memory, call: &Call, at: &str) -> bool {
    let calls = disk.calls.borrow();
    let copied = calls.iter().any(|call| matches!(call, Call::CopyFile(..)));
    copied && *call == Call::Look(place(at))
}

/// Of the copy with its first name.
fn is_copy_of(at: &Place, name: &str) -> bool {
    at.as_str().contains(".part-") && at.name() == Some(name)
}

/// The path in each line is on the disk that did not do its part. `/apps/a` goes to `/home/me/b`.
#[test]
fn a_failure_with_a_file_names_the_side_that_it_is_on() {
    use Trouble::{Damaged, Full, Gone, NotAllowed, NotAnswered, NotPossible, OtherVolume};
    const SOURCE: &str = "/apps/a";
    const TARGET: &str = "/home/me/b";
    const ERROR: &str = "the disk has an error";
    const SILENT: &str = "its file service does not answer";
    let faults: &[(Fault, &str, &str)] = &[
        // Only the target is asked to keep something.
        (
            |_, call| matches!(call, Call::Sync(_)).then_some(Damaged),
            TARGET,
            ERROR,
        ),
        (
            |_, call| matches!(call, Call::Sync(_)).then_some(NotAnswered),
            TARGET,
            SILENT,
        ),
        (
            |_, call| matches!(call, Call::Sync(_)).then_some(NotAllowed),
            TARGET,
            "permission denied",
        ),
        (
            |_, call| matches!(call, Call::Sync(_)).then_some(NotPossible),
            TARGET,
            "its volume cannot take this",
        ),
        (
            |_, call| matches!(call, Call::Set(_)).then_some(NotAnswered),
            TARGET,
            SILENT,
        ),
        // A copy can fail on both sides.
        (
            |_, call| matches!(call, Call::CopyFile(..)).then_some(Full),
            TARGET,
            "no space",
        ),
        (
            |_, call| matches!(call, Call::CopyFile(..)).then_some(NotAllowed),
            TARGET,
            "permission denied",
        ),
        (
            |_, call| matches!(call, Call::CopyFile(..)).then_some(OtherVolume),
            SOURCE,
            "cannot be moved to another volume",
        ),
        (
            |_, call| matches!(call, Call::CopyFile(..)).then_some(Damaged),
            SOURCE,
            "a disk has an error, here or at /home/me/b",
        ),
        (
            |_, call| matches!(call, Call::CopyFile(..)).then_some(NotAnswered),
            SOURCE,
            "a file service does not answer, here or at /home/me/b",
        ),
        (
            |disk, call| {
                let failed = matches!(call, Call::CopyFile(..));
                (failed || looks_after_copy(disk, call, "/apps/a")).then_some(Damaged)
            },
            SOURCE,
            ERROR,
        ),
        (
            |disk, call| {
                let failed = matches!(call, Call::CopyFile(..));
                (failed || looks_after_copy(disk, call, "/home/me")).then_some(NotAnswered)
            },
            TARGET,
            SILENT,
        ),
        (
            |disk, call| {
                if matches!(call, Call::CopyFile(..)) {
                    disk.set_mode("/apps/a", 0);
                }
                None
            },
            SOURCE,
            "permission denied",
        ),
        (
            |disk, call| {
                if matches!(call, Call::CopyFile(..)) {
                    disk.take("/apps/a");
                }
                None
            },
            SOURCE,
            "not found",
        ),
        // The name is given at the target.
        (
            |_, call| matches!(call, Call::RenameNew(..)).then_some(NotAllowed),
            TARGET,
            "permission denied",
        ),
        (
            |_, call| matches!(call, Call::RenameNew(..)).then_some(NotAnswered),
            TARGET,
            "timed out",
        ),
        // Somebody takes the copy away.
        (
            |disk, call| {
                if let Call::Sync(at) = call {
                    disk.take(at.as_str());
                }
                None
            },
            TARGET,
            "the copy is not all there any more",
        ),
        (
            |disk, call| {
                if let Call::RenameNew(from, _) = call {
                    disk.take(from.as_str());
                    return Some(Gone);
                }
                None
            },
            TARGET,
            "not found",
        ),
    ];
    for (count, (fault, at, what)) in faults.iter().enumerate() {
        let disk = MOVES[0].disk();
        disk.before(*fault);
        let said = lines(&[(*at, *what)]);
        assert_eq!(MOVES[0].run(&disk), said, "fault {count}");
        assert_eq!(disk.text("/home/me/b"), None, "fault {count}");
    }
}

/// `/home/me/trip` goes to `/apps/trip`.
#[test]
fn a_failure_in_a_folder_names_the_side_that_it_is_on() {
    use Trouble::{Damaged, NotAllowed};
    let one = &MOVES[3];
    const ERROR: &str = "the disk has an error";
    let last = stays("/apps/trip");
    // What is only about one entry leaves the others at both places.
    let faults: &[(Fault, &str, &str, bool)] = &[
        (
            |_, call| matches!(call, Call::MakeFolder(_)).then_some(Damaged),
            "/apps/trip",
            ERROR,
            false,
        ),
        (
            |_, call| {
                matches!(call, Call::MakeFolder(at) if at.name() == Some("b")).then_some(Damaged)
            },
            "/apps/trip/b",
            ERROR,
            true,
        ),
        (
            |_, call| {
                matches!(call, Call::Set(at) if at.name() == Some("c.txt")).then_some(Damaged)
            },
            "/apps/trip/b/c.txt",
            ERROR,
            true,
        ),
        (
            |_, call| {
                matches!(call, Call::CopyFile(from, _) if from.name() == Some("c.txt"))
                    .then_some(Damaged)
            },
            "/home/me/trip/b/c.txt",
            "a disk has an error, here or at /apps/trip/b/c.txt",
            true,
        ),
        (
            |_, call| (*call == Call::Names(place("/home/me/trip"))).then_some(Damaged),
            "/home/me/trip",
            ERROR,
            false,
        ),
        (
            |_, call| (*call == Call::Names(place("/home/me/trip/b"))).then_some(NotAllowed),
            "/home/me/trip/b",
            "permission denied",
            true,
        ),
        // Now `run` cannot know what is in the copy, and gives up.
        (
            |_, call| matches!(call, Call::Look(at) if is_copy_of(at, "b")).then_some(Damaged),
            "/apps/trip",
            "the copy could not be finished",
            false,
        ),
        (
            |disk, call| {
                if *call == Call::Names(place("/home/me/trip")) {
                    disk.take("/home/me/trip");
                }
                None
            },
            "/home/me/trip",
            "not found",
            false,
        ),
    ];
    for (count, (fault, at, what, both)) in faults.iter().enumerate() {
        let disk = one.disk();
        disk.before(*fault);
        let mut said = lines(&[(*at, *what)]);
        if *both {
            said.extend(lines(&[("/home/me/trip", &last)]));
        }
        // What is left of the copy is told too, and is of no interest here.
        let mut told = one.run(&disk);
        told.retain(|(at, _)| !at.to_str().unwrap().contains(".part-"));
        assert_eq!(told, said, "fault {count}");
    }
}

/// When the copy is at its new place, only the removal of the source is left.
#[test]
fn a_source_that_cannot_be_removed_is_named() {
    for (trouble, what) in [
        (Trouble::NotAllowed, "permission denied"),
        (Trouble::Full, "no space"),
        (Trouble::Damaged, "the disk has an error"),
        (Trouble::NotAnswered, "its file service does not answer"),
    ] {
        let disk = MOVES[0].disk();
        disk.before(move |_, call| matches!(call, Call::RemoveFile(_)).then_some(trouble));
        let said = [("/apps/a", what), ("/apps/a", &stays("/home/me/b"))];
        assert_eq!(MOVES[0].run(&disk), lines(&said));
        assert_eq!(disk.text("/apps/a").unwrap(), "a text");
        assert_eq!(disk.text("/home/me/b").unwrap(), "a text");
    }
}

#[test]
fn a_target_folder_that_goes_or_is_exchanged_is_named() {
    for (exchanged, what) in [
        (true, "its folder is another one now"),
        (false, "not found"),
    ] {
        let disk = with(&[("/apps/a", "a text")]);
        disk.folder("/home/me/d");
        disk.before(move |disk, call| {
            if matches!(call, Call::CopyFile(..)) {
                disk.rename("/home/me/d", "/home/me/old");
                if exchanged {
                    disk.folder("/home/me/d");
                }
            }
            None
        });
        let said = lines(&[("/home/me/d/b", what)]);
        assert_eq!(go(&disk, "/apps/a", "/home/me/d/b"), said);
        assert_eq!(disk.text("/apps/a").unwrap(), "a text");
    }
}

#[test]
fn a_system_without_random_numbers_is_no_fault_of_a_disk() {
    let disk = MOVES[0].disk();
    disk.random.set(None);
    let said = lines(&[("/apps/a", "the system has no random number")]);
    assert_eq!(MOVES[0].run(&disk), said);
}

/// Two mounts can show one file. A copy of it over itself would leave nothing.
#[test]
fn a_file_is_not_moved_onto_itself() {
    let disk = with(&[("/apps/a", "a text")]);
    *disk.alias.borrow_mut() = Some((place("/home/me/mnt"), place(APPS)));
    let said = lines(&[("/apps/a", "same file as /home/me/mnt/a")]);
    assert_eq!(go(&disk, "/apps/a", "/home/me/mnt/a"), said);
    assert_eq!(disk.text("/apps/a").unwrap(), "a text");
}

/// What only shows in the folder is on a volume of its own, and does not go with it.
#[test]
fn what_is_mounted_in_the_source_is_not_taken_away() {
    let disk = with(&[("/apps/t/x", "X"), ("/tmp/theirs", "theirs")]);
    disk.folder("/apps/t/mnt");
    *disk.alias.borrow_mut() = Some((place("/apps/t/mnt"), place(TMP)));
    let said = [
        ("/apps/t/mnt", "cannot be moved to another volume"),
        ("/apps/t", &stays("/home/me/t")),
    ];
    assert_eq!(go(&disk, "/apps/t", "/home/me/t"), lines(&said));
    assert_eq!(disk.text("/tmp/theirs").unwrap(), "theirs");
    assert_eq!(disk.text("/apps/t/x").unwrap(), "X");
}

#[test]
fn a_move_keeps_the_mode_and_the_time() {
    let disk = with(&[("/apps/a", "a text")]);
    disk.set_mode("/apps/a", 0o640);
    let (_, old) = disk.meta("/apps/a").unwrap();
    assert_eq!(go(&disk, "/apps/a", "/home/me/a"), lines(&[]));
    let (_, new) = disk.meta("/home/me/a").unwrap();
    assert_eq!((new.mode, new.mtime_ns), (old.mode, old.mtime_ns));
}

/// The names that a person typed come back as they were typed.
#[test]
fn what_is_said_has_the_paths_as_they_were_typed() {
    let one = &MOVES[3];
    let disk = one.disk();
    disk.set_mode("/home/me/trip/b/c.txt", 0);
    let from = Named {
        typed: Path::new("trip/"),
        place: place(one.from),
    };
    let to = Named {
        typed: Path::new("../../apps/trip"),
        place: place(one.to),
    };
    let unheard = Cell::default();
    let replace = |from: &Place, to: &Place| replace(&disk, &unheard, from, to);
    let said = [
        ("trip/b/c.txt", "permission denied"),
        ("trip/", &stays("../../apps/trip")),
    ];
    assert_eq!(
        across(&disk, &replace, &same(&disk), &from, &to),
        lines(&said)
    );
}

#[test]
fn a_typed_path_counts_from_the_folder_of_the_tool() {
    let here = std::env::current_dir().unwrap();
    let here = here.to_str().unwrap();
    let place = |path: &str| super::place(Path::new(path)).unwrap();
    assert_eq!(place("a//b/../c/").as_str(), format!("{here}/a/c"));
    assert_eq!(place("/x/./y").as_str(), "/x/y");
    // Fude knows what `~` is. Here it is a name like any other.
    assert_eq!(place("~").as_str(), format!("{here}/~"));
    assert_eq!(place("~/a").as_str(), format!("{here}/~/a"));
}

/// The answer to the rename was lost, but the name was given. What is told is what went wrong later.
#[test]
fn a_name_that_was_given_after_all_is_no_reason() {
    let one = &MOVES[1];
    let disk = one.disk();
    let unheard = Rc::new(Cell::new(false));
    let hears = unheard.clone();
    disk.before(move |disk, call| {
        if matches!(call, Call::RenameNew(..)) {
            disk.deaf.set(true);
            hears.set(true);
            disk.put("/apps/a", "newer");
        }
        None
    });
    let said = [("/apps/a", NEITHER), ("/apps/a", &stays("/home/me/a"))];
    assert_eq!(go_unheard(&disk, &unheard, one.from, one.to), lines(&said));
    assert_eq!(disk.text("/apps/a").unwrap(), "newer");
    assert_eq!(disk.text("/home/me/a").unwrap(), "a text");
}

#[test]
fn a_volume_itself_gets_no_other_name() {
    let disk = MOVES[0].disk();
    let before = disk.all();
    let said = [("/apps", A_VOLUME)];
    assert_eq!(go(&disk, "/apps", "/other"), lines(&said));
    assert_eq!(disk.all(), before);
}

/// Else a volume could be emptied that nobody wanted to move.
#[test]
fn a_folder_above_that_says_nothing_moves_nothing() {
    for (trouble, what) in [
        (Trouble::Damaged, "the disk has an error"),
        (Trouble::NotAllowed, "permission denied"),
        (Trouble::NotAnswered, "its file service does not answer"),
    ] {
        let disk = MOVES[0].disk();
        let before = disk.all();
        disk.before(move |_, call| (*call == Call::Look(Place::root())).then_some(trouble));
        assert_eq!(go(&disk, "/apps", "/home/me/x"), lines(&[("/apps", what)]));
        assert_eq!(disk.all(), before);
    }
}

/// The service of the target lost a part of a file, and nobody touched the source.
#[test]
fn a_copy_that_got_shorter_is_not_only_the_source_s_fault() {
    for (one, at) in [(&MOVES[0], ""), (&MOVES[3], "/a.txt")] {
        let disk = one.disk();
        disk.before(move |disk, call| {
            if let Call::Look(place) = call
                && place.as_str().contains(".part-")
                && place.as_str().ends_with(at)
                && disk
                    .text(place.as_str())
                    .is_some_and(|text| !text.is_empty())
            {
                disk.put(place.as_str(), "");
            }
            None
        });
        let told = one.run(&disk);
        let first = (format!("{}{at}", one.from).into(), NEITHER.to_owned());
        assert_eq!(told[0], first, "{told:?}");
        assert!(one.is_at(one.from, &disk.all()));
    }
}

const FAILURES: [(Trouble, &str); 3] = [
    (Trouble::NotAnswered, "its file service does not answer"),
    (Trouble::Damaged, "the disk has an error"),
    (Trouble::NotAllowed, "permission denied"),
];

/// The source is gone, and then the last look at the copy fails. The person hears where it went, and
/// not of the name that it had before.
#[test]
fn a_copy_that_nobody_can_look_at_in_the_end_is_told() {
    for one in &MOVES {
        let disk = one.disk();
        assert_eq!(one.run(&disk), lines(&[]));
        let last = Call::Look(place(one.to));
        let last = disk.calls.borrow().iter().rposition(|call| *call == last);
        let last = last.unwrap();
        for (trouble, what) in FAILURES {
            for (for_good, lost_answer) in [(false, false), (true, false), (false, true)] {
                let disk = one.disk();
                let unheard = Rc::new(Cell::new(false));
                let hears = unheard.clone();
                // A lost answer costs one more look.
                let (mut count, last) = (0, last + usize::from(lost_answer));
                disk.before(move |disk, call| {
                    count += 1;
                    if lost_answer && matches!(call, Call::RenameNew(..)) {
                        disk.deaf.set(true);
                        hears.set(true);
                    }
                    let now = match for_good {
                        true => count > last,
                        false => count == last + 1,
                    };
                    let look =
                        matches!(call, Call::Look(at) if at.as_str().starts_with(volume(one.to)));
                    (now && look).then_some(trouble)
                });
                let told = go_unheard(&disk, &unheard, one.from, one.to);
                let when = format!("{} {trouble:?} {for_good} {lost_answer}", one.from);
                let said = lines(&[(one.to, what), (one.from, &went(one.to))]);
                assert_eq!(told, said, "{when}");
                let all = disk.all();
                assert!(one.is_at(one.to, &all), "{when}: {all:#?}");
                assert!(!all.keys().any(|at| at.starts_with(one.from)), "{when}");
            }
        }
    }
}

/// The rename is refused, and from then on nobody can look at the target, or one can and sees what
/// was there before. Nothing went there.
#[test]
fn a_copy_that_got_no_name_went_nowhere() {
    for one in &MOVES {
        for ((trouble, _), blind) in FAILURES.into_iter().flat_map(|f| [(f, true), (f, false)]) {
            let disk = one.disk();
            let refused = Rc::new(Cell::new(false));
            let was = refused.clone();
            disk.before(move |_, call| {
                let look =
                    matches!(call, Call::Look(at) if at.as_str().starts_with(volume(one.to)));
                (blind && was.get() && look).then_some(trouble)
            });
            let replace = |_: &Place, _: &Place| {
                refused.set(true);
                Err(error(trouble))
            };
            let told = no_advice(across(
                &disk,
                &replace,
                &same(&disk),
                &named(one.from),
                &named(one.to),
            ));
            assert!(!told.is_empty());
            assert!(
                told.iter().all(|(_, what)| *what != went(one.to)),
                "{told:?}"
            );
            assert!(one.is_at(one.from, &disk.all()));
        }
    }
}

/// The rename went well, and after it nobody can look at the target any more. Then the source stays,
/// and the name that the copy had before is not told.
#[test]
fn the_name_before_the_rename_is_not_told_after_it() {
    for one in &MOVES {
        for (trouble, what) in FAILURES {
            let disk = one.disk();
            let renamed = Rc::new(Cell::new(false));
            let was = renamed.clone();
            disk.before(move |_, call| {
                let look =
                    matches!(call, Call::Look(at) if at.as_str().starts_with(volume(one.to)));
                (was.get() && look).then_some(trouble)
            });
            let replace = |from: &Place, to: &Place| {
                let done = replace(&disk, &Cell::default(), from, to);
                renamed.set(true);
                done
            };
            let told = across(
                &disk,
                &replace,
                &same(&disk),
                &named(one.from),
                &named(one.to),
            );
            let last = (one.from.into(), stays(one.to));
            assert_eq!(told.last(), Some(&last), "{told:?}");
            let others = &told[..told.len() - 1];
            assert!(
                others
                    .iter()
                    .all(|line| *line == (one.to.into(), what.into())),
                "{told:?}"
            );
            assert!(one.is_at(one.from, &disk.all()));
        }
    }
}

/// The source is gone, and then somebody takes the copy away. It was looked for, so nobody says that
/// it can be there.
#[test]
fn a_copy_that_is_gone_in_the_end_is_not_told_to_be_there() {
    for one in &MOVES {
        let disk = one.disk();
        disk.before(|disk, call| {
            if *call == Call::Look(place(one.to)) && disk.meta(one.from).is_none() {
                disk.take(one.to);
            }
            None
        });
        assert_eq!(one.run(&disk), lines(&[(one.to, NOT_KEPT)]), "{}", one.from);
    }
}

/// One to three things go wrong anywhere. If the copy has its name then, and something is said, a
/// line says where the copy is. Only one case is left out: the answer to the rename is lost, and the
/// look for the copy fails too, so that nobody knows.
#[test]
fn whatever_goes_wrong_one_hears_where_the_copy_is() {
    use Trouble::{Damaged, Full, Gone, NotAllowed, NotAnswered};
    const TROUBLES: [Trouble; 5] = [Damaged, Full, Gone, NotAllowed, NotAnswered];
    let (mut told_of_it, mut unknown) = (0, 0);
    for seed in 0..4_000_u64 {
        let mut state = seed;
        // splitmix64
        let mut next = move |below: usize| {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) % below as u64) as usize
        };
        let one = &MOVES[next(MOVES.len())];
        // The step, what is done there, and whether it goes on.
        let faults: Vec<_> = (0..=next(3))
            .map(|_| (next(60), next(7), next(4) == 0))
            .collect();
        let disk = one.disk();
        let unheard = Rc::new(Cell::new(false));
        let hears = unheard.clone();
        // After a rename without an answer, whether the look for the copy failed.
        let nobody_knows = Rc::new(Cell::new(false));
        let does_not = nobody_knows.clone();
        let (mut count, mut looks_for_it) = (0, false);
        disk.before(move |disk, call| {
            count += 1;
            let mut answer = None;
            for (step, kind, goes_on) in &faults {
                if count != step + 1 && !(*goes_on && count > *step) {
                    continue;
                }
                match TROUBLES.get(*kind) {
                    Some(trouble) => answer = Some(*trouble),
                    None if *kind == 5 => {
                        disk.deaf.set(true);
                        hears.set(matches!(call, Call::RenameNew(..)));
                    }
                    None if disk.meta(one.from).is_some() => disk.take(one.from),
                    None => {}
                }
            }
            let failed = answer.is_some() || disk.deaf.get();
            if looks_for_it && *call == Call::Look(place(one.to)) {
                does_not.set(failed);
                looks_for_it = false;
            }
            looks_for_it |= matches!(call, Call::RenameNew(..)) && disk.deaf.get();
            answer
        });
        let told = go_unheard(&disk, &unheard, one.from, one.to);
        disk.quiet();
        disk.deaf.set(false);
        let there = one.is_at(one.to, &disk.all());
        let named = told.iter().any(|(at, what)| {
            *what == stays(one.to)
                || *what == went(one.to)
                || at == Path::new(one.to) && what == NOT_KEPT
        });
        if !there || told.is_empty() {
            continue;
        }
        if nobody_knows.get() {
            unknown += 1;
        } else {
            assert!(named, "seed {seed}, {} to {}: {told:?}", one.from, one.to);
            told_of_it += 1;
        }
    }
    assert!(told_of_it > 200 && unknown > 0, "{told_of_it} {unknown}");
}

/// The copy has its name, and then the source goes, or its disk fails. `mv` does not know what is
/// left of the source, so the line has to be true whatever it is.
#[test]
fn a_copy_can_be_the_only_one_because_of_others() {
    type Does = fn(&Memory, &Call, &str) -> Option<Trouble>;
    fn fails(call: &Call, from: &str, trouble: Trouble) -> Option<Trouble> {
        matches!(call, Call::Look(at) if at.as_str().starts_with(from)).then_some(trouble)
    }
    fn take(disk: &Memory, at: &str) -> Option<Trouble> {
        if disk.meta(at).is_some() {
            disk.take(at);
        }
        None
    }
    let gone: Does = |disk, _, from| take(disk, from);
    let one_gone: Does = |disk, _, from| take(disk, &format!("{from}/z.txt"));
    let damaged: Does = |_, call, from| fails(call, from, Trouble::Damaged);
    let silent: Does = |_, call, from| fails(call, from, Trouble::NotAnswered);
    let (file, folder) = (&MOVES[0], &MOVES[3]);
    let cases = [
        (folder, gone, folder.from, "not found"),
        (folder, one_gone, folder.from, NEITHER),
        (folder, damaged, folder.from, "the disk has an error"),
        (
            folder,
            silent,
            folder.from,
            "its file service does not answer",
        ),
        (file, gone, file.from, "not found"),
        (file, damaged, file.from, "the disk has an error"),
    ];
    for (count, (one, does, at, what)) in cases.into_iter().enumerate() {
        let disk = one.disk();
        disk.before(move |disk, call| {
            disk.meta(one.to)?;
            does(disk, call, one.from)
        });
        let told = one.run(&disk);
        disk.quiet();
        let said = lines(&[(at, what), (one.from, &stays(one.to))]);
        assert_eq!(told, said, "case {count}");
        assert!(one.is_at(one.to, &disk.all()), "case {count}");
    }
}

/// Once a file of the folder was removed here, the line is the same.
#[test]
fn a_copy_of_which_the_source_went_in_part_is_told_in_the_same_way() {
    let one = &MOVES[3];
    let all = ["a.txt", "b/c.txt", "z.txt"].map(|name| format!("{}/{name}", one.from));
    let disk = one.disk();
    disk.before(move |disk, call| {
        if let Call::RemoveFile(at) = call {
            for other in all.iter().filter(|other| *other != at.as_str()) {
                if disk.text(other).is_some() {
                    disk.put(other, "newer");
                }
            }
        }
        None
    });
    let told = one.run(&disk);
    let last = (one.from.into(), stays(one.to));
    assert_eq!(told.last(), Some(&last), "{told:?}");
}

/// The source goes, or cannot be looked at, right before the copy gets its name. The copy is all
/// that is sure then, and it gets the name.
#[test]
fn a_source_that_goes_before_the_rename_does_not_cost_the_copy() {
    let mut done = 0;
    for one in &MOVES[..3] {
        for (gone, trouble) in [
            (true, Trouble::Gone),
            (false, Trouble::Damaged),
            (false, Trouble::NotAnswered),
        ] {
            let disk = one.disk();
            let (mut synced, did) = (false, Rc::new(Cell::new(false)));
            let does = did.clone();
            // The last look at the source before the rename is the only one after the first `sync`.
            disk.before(move |disk, call| {
                synced |= matches!(call, Call::Sync(at) if at.as_str().contains(".part-"));
                if !synced || does.get() || *call != Call::Look(place(one.from)) {
                    return None;
                }
                assert!(disk.all().keys().any(|at| at.contains(".part-")));
                does.set(true);
                if gone {
                    disk.take(one.from);
                }
                Some(trouble)
            });
            let told = one.run(&disk);
            assert!(did.get());
            let when = format!("{} {trouble:?}: {told:?}", one.from);
            assert!(one.is_at(one.to, &disk.all()), "{when}");
            assert!(!disk.all().keys().any(|at| at.contains(".part-")), "{when}");
            done += 1;
        }
    }
    assert_eq!(done, 9);
}

/// The reason is the same twice, first for a file that could not be read and at the end for the
/// target. The line for the whole is about the end.
#[test]
fn of_two_failures_for_the_same_reason_the_last_ends_the_move() {
    let one = &MOVES[3];
    let disk = one.disk();
    disk.set_mode("/home/me/trip/a.txt", 0);
    let replace = |_: &Place, _: &Place| Err(ErrorKind::PermissionDenied.into());
    let told = across(
        &disk,
        &replace,
        &same(&disk),
        &named(one.from),
        &named(one.to),
    );
    assert_eq!(told, lines(&[("/apps/trip", "permission denied")]));
    assert!(one.is_at(one.from, &disk.all()));
}

/// However many files fail, the notes have an end, and the last one is kept: it says why the whole
/// did not go.
#[test]
fn the_notes_have_an_end_and_keep_the_last() {
    let disk = MOVES[0].disk();
    let target = target(&disk);
    for number in 0..FAILED + 2 {
        let at = place(&format!("/apps/a/{number}"));
        target.note(&at, Side::Source, Trouble::NotAllowed, None);
    }
    target.note(&target.from, Side::Target, Trouble::Full, None);
    let failed = target.failed.borrow();
    assert_eq!(failed.len(), FAILED);
    assert_eq!(failed[0].entry, place("/apps/a/0"));
    assert_eq!(failed[FAILED - 1].why, Trouble::Full.into());
}

/// Sets the time to 0, as `touch -d @0` does. Files out of an archive often have it.
fn without_time(disk: &Memory, at: &str) {
    disk.set(&place(at), None, Some(0)).unwrap();
    disk.calls.borrow_mut().clear();
}

#[test]
fn a_file_with_the_time_0_is_moved_too() {
    for one in &MOVES {
        let disk = one.disk();
        for (at, _) in one.files {
            without_time(&disk, at);
        }
        assert_eq!(one.run(&disk), lines(&[]), "{}", one.from);
        let all = disk.all();
        assert!(one.is_at(one.to, &all), "{all:#?}");
        assert!(!all.keys().any(|at| at.starts_with(one.from)), "{all:#?}");
        for (below, _) in one.moves() {
            let (_, now) = disk.meta(&format!("{}{below}", one.to)).unwrap();
            assert_eq!(now.mtime_ns, 0);
        }
    }
}

/// No time and no size shows this change. Only the contents do, or nothing if they were read just
/// before: the look after the comparison cannot see it.
#[test]
fn a_change_in_a_file_with_the_time_0_is_seen() {
    let one = &MOVES[3];
    let at = "/home/me/trip/b/c.txt";
    for step in 0.. {
        let disk = one.disk();
        without_time(&disk, at);
        let mut count = 0;
        let did = Rc::new(Cell::new(false));
        let does = did.clone();
        let compared = Rc::new(Cell::new(false));
        let was_compared = compared.clone();
        disk.before(move |disk, call| {
            count += 1;
            let read = was_compared.take() || *call == Call::RemoveFile(place(at));
            if count == step + 1 && !read && disk.meta(at).is_some() {
                disk.put(at, "2wo 2wo");
                disk.set(&place(at), None, Some(0)).unwrap();
                does.set(true);
            }
            None
        });
        let same = |a: &Place, b: &Place| {
            compared.set(true);
            same(&disk)(a, b)
        };
        let told = go_same(&disk, &same, one.from, one.to);
        let steps = disk.calls.borrow().len();
        let all = disk.all();
        let there = all.values().any(|text| text == "2wo 2wo");
        assert_eq!(there, did.get(), "step {step}: {told:?} {all:#?}");
        if steps <= step {
            break;
        }
    }
}

/// The bytes were read already and are the same. What comes then has to be seen by a look.
#[test]
fn what_is_written_during_a_comparison_survives() {
    // Another size with no time again, a new time, and another file with that name.
    let writes: [fn(&Memory, &str); 3] = [
        |disk, at| {
            disk.put(at, "longer than before");
            disk.set(&place(at), None, Some(0)).unwrap();
        },
        |disk, at| disk.put(at, "2wo 2wo"),
        |disk, at| {
            disk.take(at);
            disk.put(at, "2wo 2wo");
            disk.set(&place(at), None, Some(0)).unwrap();
        },
    ];
    let mut done = 0;
    for (one, below) in [(&MOVES[0], ""), (&MOVES[1], ""), (&MOVES[3], "/b/c.txt")] {
        let at = format!("{}{below}", one.from);
        for (kind, write) in writes.iter().enumerate() {
            // Each comparison: before the rename for a file, and at both looks after it.
            for which in 0.. {
                let disk = one.disk();
                without_time(&disk, &at);
                let (count, new) = (Cell::new(0), RefCell::new(None));
                let same = |a: &Place, b: &Place| {
                    let is = same(&disk)(a, b);
                    if count.replace(count.get() + 1) == which {
                        write(&disk, &at);
                        *new.borrow_mut() = disk.text(&at);
                    }
                    is
                };
                let told = go_same(&disk, &same, one.from, one.to);
                let Some(new) = new.take() else { break };
                let when = format!("write {kind} in comparison {which} of {at}");
                assert_eq!(disk.text(&at), Some(new), "{when}: {told:?}");
                assert_eq!(told[0].0, Path::new(&at), "{when}: {told:?}");
                done += 1;
            }
        }
    }
    assert_eq!(done, 3 * (3 + 3 + 2));
}

/// Each entry that stayed has its line.
#[test]
fn every_entry_that_stayed_is_told() {
    let one = &MOVES[3];
    let disk = one.disk();
    disk.set_mode("/home/me/trip/a.txt", 0);
    disk.set_mode("/home/me/trip/b/c.txt", 0);
    let mut told = one.run(&disk);
    let last = told.pop().unwrap();
    told.sort();
    let said = [
        ("/home/me/trip/a.txt", "permission denied"),
        ("/home/me/trip/b/c.txt", "permission denied"),
    ];
    assert_eq!(told, lines(&said));
    let what = stays("/apps/trip");
    assert_eq!(last, (PathBuf::from("/home/me/trip"), what));
}

/// The lines have an end, and the last one but one says how many are missing.
#[test]
fn very_many_entries_that_stayed_are_counted() {
    let disk = with(&[("/apps/t/good", "good")]);
    for number in 0..1_203 {
        let at = format!("/apps/t/{number}");
        disk.put(&at, "x");
        disk.set_mode(&at, 0);
    }
    let told = go(&disk, "/apps/t", "/home/me/t");
    let denied = |(_, what): &&(PathBuf, String)| what == "permission denied";
    let shown = told.iter().filter(denied).count();
    let what = format!("and {} more", 1_203 - shown);
    let last = [("/apps/t", &*what), ("/apps/t", &stays("/home/me/t"))];
    assert_eq!(told[shown..], lines(&last));
    assert!(shown < 1_203);
}

/// It is told with its real path, so that a person can remove it.
#[test]
fn an_unfinished_copy_that_stays_is_told_where_it_is() {
    for (one, folder) in [(&MOVES[0], "/home/me"), (&MOVES[3], "/apps")] {
        let disk = one.disk();
        disk.before(|_, call| match call {
            Call::Sync(_) => Some(Trouble::Damaged),
            Call::RemoveFile(at) if at.as_str().contains(".part-") => Some(Trouble::NotAllowed),
            _ => None,
        });
        let told = one.run(&disk);
        let all = disk.all();
        let part = |at: &str| at.strip_prefix(folder)?.contains(".part-").then_some(());
        let (at, _) = told
            .iter()
            .find(|(_, what)| what == "an unfinished copy that could not be removed")
            .unwrap_or_else(|| panic!("{told:?}"));
        let at = at.to_str().unwrap();
        assert!(part(at).is_some(), "{at}");
        assert_eq!(at.matches('/').count(), folder.matches('/').count() + 1);
        assert!(
            all.keys().any(|there| there.starts_with(at)),
            "{at}: {all:#?}"
        );
        assert!(one.is_at(one.from, &all));
    }
}

/// Nobody could see there whether the copy is still the copy.
#[test]
fn a_target_folder_without_an_identity_is_refused() {
    let disk = MOVES[0].disk();
    let before = disk.all();
    let said = lines(&[("/x", "its volume cannot take this")]);
    assert_eq!(go(&disk, "/apps/a", "/x"), said);
    assert_eq!(disk.all(), before);
    let looks = |call: &Call| matches!(call, Call::Look(_) | Call::Names(_));
    assert!(disk.calls.borrow().iter().all(looks));
}

/// `mv` removes what it moved. The Trash is for Files.
#[test]
fn a_move_makes_no_trash() {
    for one in &MOVES {
        let disk = one.disk();
        assert_eq!(one.run(&disk), lines(&[]));
        let trash = |at: &Place| at.as_str().contains(".trash");
        for call in disk.calls.borrow().iter() {
            let makes = match call {
                Call::MakeFolder(at) | Call::WriteNew(at) => trash(at),
                Call::RenameNew(_, to) => trash(to),
                _ => false,
            };
            assert!(!makes, "{}: {call:?}", one.from);
        }
        assert!(!disk.all().keys().any(|at| at.contains(".trash")));
    }
}

/// A `.trash` in the target folder is a folder like any other for `mv`. It is not looked at, so it
/// does not matter what is there, and nothing in it is a reason for anything.
#[test]
fn a_trash_in_the_target_folder_is_of_no_interest() {
    let trash = |one: &Move| format!("{}/.trash", place(one.to).parent().unwrap().as_str());
    let kinds: [fn(&Memory, &str); 5] = [
        |_, _| {},
        |disk, trash| disk.put(&format!("{trash}/7/old"), "old"),
        |disk, trash| {
            disk.put(&format!("{trash}/7/old"), "old");
            disk.set_mode(trash, 0o700);
        },
        |disk, trash| {
            disk.folder(trash);
            disk.set_mode(trash, 0);
        },
        |disk, trash| disk.put(trash, "a file"),
    ];
    for one in &MOVES {
        for (count, make) in kinds.iter().enumerate() {
            let (disk, trash) = (one.disk(), trash(one));
            make(&disk, &trash);
            let inside = |disk: &Memory| -> Vec<_> {
                let all = disk.all().into_iter();
                all.filter(|(at, _)| at.starts_with(&trash)).collect()
            };
            let before = inside(&disk);
            disk.calls.borrow_mut().clear();
            assert_eq!(one.run(&disk), lines(&[]), "{} {count}", one.from);
            assert_eq!(inside(&disk), before);
            let calls = disk.calls.borrow();
            let asked: Vec<_> = calls
                .iter()
                .filter(|call| format!("{call:?}").contains(".trash"))
                .collect();
            assert!(asked.is_empty(), "{} {count}: {asked:?}", one.from);
        }
    }
}

/// The copy goes right after it was made. That there is no `.trash` is not the reason for it.
#[test]
fn a_copy_that_goes_at_once_is_told_as_lost() {
    for one in &MOVES[..3] {
        let disk = one.disk();
        disk.before(|disk, call| {
            if let Call::Look(at) = call
                && at.as_str().contains(".part-")
                && disk.meta(at.as_str()).is_some()
            {
                disk.take(at.as_str());
            }
            None
        });
        let told = one.run(&disk);
        assert_eq!(told, lines(&[(one.to, NOT_KEPT)]), "{}", one.from);
        assert!(one.is_at(one.from, &disk.all()));
    }
}

/// Only what keeps records asks for these two. A move that came to them would be a move into the
/// Trash, which `mv` never means.
#[test]
fn a_move_reads_and_writes_no_record() {
    let disk = with(&[
        ("/apps/a", "a text"),
        ("/home/me/.trash/7.from", "a record"),
    ]);
    let target = target(&disk);
    let record = place("/home/me/.trash/7.from");
    assert_eq!(target.read(&record, 100), Err(Trouble::NotPossible));
    let other = place("/home/me/.trash/8.from");
    assert_eq!(target.write_new(&other, b"x"), Err(Trouble::NotPossible));
    assert!(disk.calls.borrow().is_empty());
}

/// The rename is refused, and then the copy cannot be removed. It is where it was made, and one
/// hears of it there.
#[test]
fn an_unfinished_copy_is_told_if_the_rename_was_refused() {
    for one in &MOVES {
        let disk = one.disk();
        disk.before(|_, call| match call {
            Call::RemoveFile(at) | Call::RemoveFolder(at) if at.as_str().contains(".part-") => {
                Some(Trouble::NotAllowed)
            }
            _ => None,
        });
        let replace = |_: &Place, _: &Place| Err(ErrorKind::PermissionDenied.into());
        let told = across(
            &disk,
            &replace,
            &same(&disk),
            &named(one.from),
            &named(one.to),
        );
        let part = disk
            .all()
            .into_keys()
            .find(|at| at.contains(".part-") && at.trim_end_matches('/').ends_with("part-1"))
            .unwrap_or_else(|| panic!("{told:?} {:#?}", disk.all()));
        let part = part.trim_end_matches('/');
        let what = "an unfinished copy that could not be removed";
        let said = lines(&[(one.to, "permission denied"), (part, what)]);
        assert_eq!(told, said);
        assert!(one.is_at(one.from, &disk.all()));
    }
}

/// Before the copy has its name, somebody puts another file in its place.
#[test]
fn a_copy_that_was_exchanged_is_told_and_theirs_stays() {
    let one = &MOVES[1];
    let disk = one.disk();
    disk.before(|disk, call| {
        if let Call::Sync(at) = call
            && at.as_str().contains(".part-")
        {
            disk.take(at.as_str());
            disk.put(at.as_str(), "theirs");
        }
        None
    });
    let told = one.run(&disk);
    let first = ("/home/me/a".into(), NOT_KEPT.to_owned());
    assert_eq!(told[0], first, "{told:?}");
    let all = disk.all();
    assert_eq!(all["/apps/a"], "a text");
    assert_eq!(all["/home/me/a"], "older");
    assert!(all.values().any(|text| text == "theirs"), "{all:#?}");
}

/// The same at any step while the copy is unfinished, with a file that is shorter. The first line is
/// about the copy. Only before the first look at the copy nobody can know that it was exchanged.
#[test]
fn a_copy_that_was_exchanged_at_any_step_is_not_the_source_s_fault() {
    let mut done = 0;
    for one in &MOVES[..2] {
        for step in 0.. {
            let disk = one.disk();
            let mut count = 0;
            let (mut looked, did) = (false, Rc::new(Cell::new(None)));
            let does = did.clone();
            disk.before(move |disk, call| {
                count += 1;
                let all = disk.all();
                let part = all.keys().find(|at| at.contains(".part-"));
                if let (true, Some(part)) = (count == step + 1, part) {
                    disk.take(part);
                    disk.put(part, "x");
                    does.set(Some(looked));
                }
                looked |= matches!(call, Call::Look(at) if at.as_str().contains(".part-"))
                    && part.is_some();
                None
            });
            let told = one.run(&disk);
            let steps = disk.calls.borrow().len();
            if let Some(looked) = did.get() {
                let (at, what) = match looked {
                    true => (one.to, NOT_KEPT),
                    false => (one.from, NEITHER),
                };
                let first = (at.into(), what.to_owned());
                assert_eq!(told[0], first, "step {step}: {told:?}");
                assert_eq!(disk.text(one.from).unwrap(), "a text", "step {step}");
                done += 1;
            }
            if steps <= step {
                break;
            }
        }
    }
    assert!(done >= 8, "{done}");
}

/// A look at the copy is about the target.
#[test]
fn a_look_at_the_copy_that_fails_is_told_with_the_target() {
    for (trouble, what) in [
        (Trouble::Damaged, "the disk has an error"),
        (Trouble::NotAllowed, "permission denied"),
        (Trouble::NotAnswered, "its file service does not answer"),
    ] {
        let one = &MOVES[1];
        let disk = one.disk();
        let mut synced = false;
        disk.before(move |_, call| {
            synced |= matches!(call, Call::Sync(_));
            let part = matches!(call, Call::Look(at) if at.as_str().contains(".part-"));
            (synced && part).then_some(trouble)
        });
        let told = one.run(&disk);
        assert_eq!(told[0], ("/home/me/a".into(), what.to_owned()), "{told:?}");
        assert_eq!(disk.text("/apps/a").unwrap(), "a text");
        assert_eq!(disk.text("/home/me/a").unwrap(), "older");
    }
}

#[test]
fn a_file_that_cannot_be_compared_stays() {
    let one = &MOVES[0];
    let disk = one.disk();
    without_time(&disk, one.from);
    let same = |_: &Place, _: &Place| -> io::Result<bool> { Err(ErrorKind::Other.into()) };
    let said = [
        ("/apps/a", "a disk has an error, here or at /home/me/b"),
        ("/apps/a", &stays("/home/me/b")),
    ];
    let told = go_same(&disk, &same, one.from, one.to);
    assert_eq!(told, lines(&said));
    assert_eq!(disk.text("/apps/a").unwrap(), "a text");
}

#[test]
fn contents_are_the_same_only_to_the_end() {
    let long = [vec![1; 100_000], vec![2]].concat();
    let same = |a: &[u8], b: &[u8]| same_contents(a, b).unwrap();
    assert!(same(b"", b"") && same(&long, &long));
    assert!(!same(b"", b"a") && !same(&long, &long[..100_000]) && !same(&long[..8192], &long));
    let mut other = long.clone();
    other[100_000] = 3;
    assert!(!same(&long, &other));
    // It does not come in the same pieces from two disks.
    let pieces = long[..3].chain(&long[3..70_000]).chain(&long[70_000..]);
    assert!(same_contents(&long[..], pieces).unwrap());
}

/// A log can grow while it is copied. The old file is not given up for a copy like that.
#[test]
fn a_file_that_is_written_during_the_copy_replaces_nothing() {
    let one = &MOVES[1];
    // The last one is seen only in the contents.
    let texts = ["a text and more", "a", "b text"].map(|text| (text, None));
    for (text, time) in texts.into_iter().chain([("b text", Some(0))]) {
        let disk = one.disk();
        if time.is_some() {
            without_time(&disk, "/apps/a");
        }
        disk.before(move |disk, call| {
            // With the time 0 it is written when its bytes were read already.
            let now = match time {
                None => matches!(call, Call::Piece(_)),
                Some(_) => matches!(call, Call::Sync(_)),
            };
            if now {
                disk.put("/apps/a", text);
                if time.is_some() {
                    disk.set(&place("/apps/a"), None, time).unwrap();
                }
            }
            None
        });
        let what = match text {
            // The copy is shorter than the file was, which has more than one reason.
            "a" => NEITHER,
            _ => "changed while it was moved",
        };
        let said = lines(&[("/apps/a", what)]);
        assert_eq!(one.run(&disk), said, "{text}");
        assert_eq!(disk.text("/home/me/a").unwrap(), "older");
        assert_eq!(disk.text("/apps/a").unwrap(), text);
        assert!(!disk.all().keys().any(|at| at.contains(".part-")));
    }
}

#[test]
fn too_many_files_come_with_an_advice() {
    let said = "too many files for one move, move it in parts";
    assert_eq!(words(Why::TooMany), said);
}

/// Then it is there under its new name, and nothing is wrong at the target.
#[test]
fn a_source_that_is_renamed_meanwhile_is_not_the_target_s_fault() {
    for one in &MOVES {
        let away = format!("{}-away", one.from);
        for step in 0.. {
            let disk = one.disk();
            let mut count = 0;
            let to = away.clone();
            disk.before(move |disk, _| {
                count += 1;
                if count == step + 1 && disk.meta(one.from).is_some() {
                    disk.rename(one.from, &to);
                }
                None
            });
            let told = one.run(&disk);
            let steps = disk.calls.borrow().len();
            let wrong = told.iter().find(|(at, _)| !at.starts_with(one.from));
            assert_eq!(wrong, None, "step {step} of {}: {told:?}", one.from);
            if steps <= step {
                break;
            }
        }
    }
}

/// It has no name to get in another folder. That is not a path that is too long.
#[test]
fn the_root_is_not_moved() {
    let disk = MOVES[0].disk();
    let said = lines(&[("/", A_VOLUME)]);
    assert_eq!(go(&disk, "/", "/home/me/root"), said);
}

#[test]
fn nothing_goes_into_a_file_or_into_itself() {
    let disk = with(&[
        ("/apps/t/x", "X"),
        ("/home/me/file", "file"),
        ("/tmp/theirs", "theirs"),
    ]);
    disk.folder("/apps/t/mnt");
    *disk.alias.borrow_mut() = Some((place("/apps/t/mnt"), place(TMP)));
    let before = disk.all();
    let said = lines(&[("/home/me/file/x", "not a directory")]);
    assert_eq!(go(&disk, "/apps/t/x", "/home/me/file/x"), said);
    let said = lines(&[("/apps/t", "cannot move a folder into itself")]);
    assert_eq!(go(&disk, "/apps/t", "/apps/t/mnt/t"), said);
    assert_eq!(disk.all(), before);
}

/// The source is on a volume that shows in the target folder, and has the name of that volume, or
/// one that `Target` uses itself. Neither is taken for something at the target.
#[test]
fn a_source_below_the_target_folder_is_found() {
    for mount in ["/home/me/mnt", "/home/me/to", "/home/me/to/to_"] {
        let name = place(mount).name().unwrap().to_owned();
        let below = format!("/apps/{name}/{name}/x");
        let disk = with(&[(below.as_str(), "X"), ("/apps/file", "file")]);
        disk.folder(mount);
        *disk.alias.borrow_mut() = Some((place(mount), place(APPS)));
        for (from, to) in [(name.as_str(), "new"), ("file", "file")] {
            let from = format!("{mount}/{from}");
            let said = go(&disk, &from, &format!("/home/me/{to}"));
            assert_eq!(said, lines(&[]), "{from}");
        }
        let new = format!("/home/me/new/{name}/x");
        assert_eq!(disk.text(&new).unwrap(), "X");
        assert_eq!(disk.text("/home/me/file").unwrap(), "file");
        assert_eq!(disk.text(&below), None);
        assert_eq!(disk.text("/apps/file"), None);
    }
}

/// Files keeps this name in the home for itself. `mv` has no Trash, so elsewhere it is a name like
/// any other. If it is refused all the same, that has nothing to do with a folder in itself.
#[test]
fn the_name_of_the_trash_is_told_as_what_it_is() {
    assert_eq!(words(Why::Protected), "this name is kept for the Trash");
    let disk = with(&[("/apps/.trash/x", "X")]);
    assert_eq!(go(&disk, "/apps/.trash", "/tmp/.trash"), lines(&[]));
    assert_eq!(disk.text("/tmp/.trash/x").unwrap(), "X");
}

/// The services of Sumi have no rename that refuses a taken name. The disk in memory has one, so
/// that something new in `run` could go well here and not there.
#[test]
fn no_other_name_is_given() {
    let disk = MOVES[0].disk();
    let target = target(&disk);
    let other = target.shown_in.join("other").unwrap();
    let no = target.rename_new(&place("/apps/a"), &other);
    assert_eq!(no, Err(Trouble::NotPossible));
    assert!(
        !disk
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::RenameNew(..)))
    );
}

/// For `/apps/a`, which is to go to `/home/me/b`.
fn target(disk: &Memory) -> Target<'_> {
    let folder = place(HOME);
    let (shown_in, shown) = shown(&place("/apps/a"), &folder).unwrap();
    let (_, meta) = disk.meta(HOME).unwrap();
    Target {
        disk,
        replace: &|_, _| panic!("this is not the name"),
        same: &|_, _| panic!("nothing is compared"),
        from: place("/apps/a"),
        file: None,
        folder,
        folder_id: meta.id,
        shown_in,
        shown,
        real: place("/home/me/b"),
        given: Cell::default(),
        renamed: Cell::default(),
        copy: Cell::default(),
        failed: RefCell::default(),
    }
}

/// On the Mac's own disk, which has one volume here: so the last step is a rename, and what is seen
/// is that the paths, the disk and the rename fit together.
#[test]
fn the_real_disk_is_used_with_the_paths_of_the_tool() {
    let folder = std::env::temp_dir().join(format!("sumi-tools-moving-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("to")).unwrap();
    let [a, b, no] = ["a", "to/b", "no"].map(|name| folder.join(name));
    std::fs::write(&a, "a text").unwrap();
    std::fs::write(&b, "older").unwrap();
    let moved = to_another_volume(&a, &b);
    let left = (a.exists(), std::fs::read_to_string(&b).unwrap());
    let missing = to_another_volume(&no, &b);
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(moved, lines(&[]));
    assert_eq!(left, (false, "a text".into()));
    assert_eq!(missing, [(no, "not found".to_owned())]);
}
