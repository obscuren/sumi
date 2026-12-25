use super::*;
use crate::disk::memory::{Call, Memory, place};
use crate::work::trash::{Trashed, list};
use Answer::{KeepBoth, Replace, Skip};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

mod back;
mod order;
mod remove;
mod strange;
mod told;
mod trash;
mod twice;
mod undo;
mod walk;

const TRASH: &str = "/home/me/.trash";

type Answers<'a> = dyn FnMut(&Clash) -> Option<(Answer, bool)> + 'a;

/// Answers with a function, and remembers what it was asked.
pub struct Person<'a> {
    answer: RefCell<Box<Answers<'a>>>,
    asked: RefCell<Vec<Clash>>,
}

impl<'a> Person<'a> {
    pub fn new(answer: impl FnMut(&Clash) -> Option<(Answer, bool)> + 'a) -> Self {
        Self {
            answer: RefCell::new(Box::new(answer)),
            asked: RefCell::default(),
        }
    }

    fn always(answer: Answer) -> Self {
        Self::new(move |_| Some((answer, false)))
    }

    /// Somebody who must not be asked.
    fn nobody() -> Self {
        Self::new(|clash| panic!("asked about {clash:?}"))
    }

    fn asked(&self) -> usize {
        self.asked.borrow().len()
    }
}

impl Asker for Person<'_> {
    fn ask(&self, clash: &Clash) -> Option<(Answer, bool)> {
        self.asked.borrow_mut().push(clash.clone());
        (self.answer.borrow_mut())(clash)
    }
}

fn go(disk: &Memory, request: Request, person: &Person) -> Outcome {
    let cancel = AtomicBool::new(false);
    run(disk, request, person, &cancel, &mut |_| {})
}

fn quietly(disk: &Memory, request: Request) -> Outcome {
    go(disk, request, &Person::nobody())
}

fn copy(disk: &Memory, items: &[&str], to: &str) -> Request {
    Request::Copy {
        items: items.iter().map(|path| disk.item(path)).collect(),
        to: disk.item(to),
    }
}

fn moving(disk: &Memory, items: &[&str], to: &str) -> Request {
    Request::Move {
        items: items.iter().map(|path| disk.item(path)).collect(),
        to: disk.item(to),
    }
}

fn rename(disk: &Memory, path: &str, name: &str) -> Request {
    Request::Rename {
        item: disk.item(path),
        name: name.to_owned(),
    }
}

fn new_folder(disk: &Memory, at: &str, name: &str) -> Request {
    Request::NewFolder {
        at: disk.item(at),
        name: name.to_owned(),
    }
}

fn to_trash(disk: &Memory, items: &[&str]) -> Request {
    Request::Trash {
        items: items.iter().map(|path| disk.item(path)).collect(),
    }
}

fn delete(disk: &Memory, items: &[&str]) -> Request {
    Request::Delete {
        items: items.iter().map(|path| disk.item(path)).collect(),
    }
}

fn delete_trashed(items: Vec<InTrash>) -> Request {
    Request::DeleteTrashed { items }
}

fn is_removal(call: &Call) -> bool {
    matches!(call, Call::RemoveFile(_) | Call::RemoveFolder(_))
}

fn never() -> AtomicBool {
    AtomicBool::new(false)
}

/// All that is in the Trash, in the order of the names.
fn held(disk: &Memory) -> Vec<Trashed> {
    let mut all = list(disk, &never()).unwrap().items;
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// All of it, to be named in a request.
fn all_held(disk: &Memory) -> Vec<InTrash> {
    held(disk).iter().map(Trashed::item).collect()
}

/// Where the only thing in the Trash with this name is.
fn held_at(disk: &Memory, name: &str) -> String {
    let all = held(disk);
    let mut found = all.iter().filter(|one| one.name == name);
    let one = found.next().unwrap_or_else(|| panic!("no {name}"));
    assert!(found.next().is_none());
    format!("{TRASH}/{:x}/{name}", one.id.0)
}

/// Whether this is what the Trash keeps beside its things.
fn is_record(path: &str) -> bool {
    path.starts_with(TRASH) && path.ends_with(".from")
}

/// A request with the thing at this place.
type With = fn(&Memory, &str) -> Request;

/// What another program does.
type Does = fn(&Memory);

/// A folder with something of everything in it, each file with its path as its text.
fn tree(disk: &Memory, at: &str) {
    for file in ["a.txt", "b/c.txt", "b/deep/d.txt", "b/deep/e.txt", "z.txt"] {
        let path = format!("{at}/{file}");
        disk.put(&path, &format!("text of {path}"));
    }
    disk.folder(&format!("{at}/empty"));
}

/// What is below `at`, by path from there.
fn below(disk: &Memory, at: &str) -> BTreeMap<String, String> {
    let start = format!("{at}/");
    disk.all()
        .into_iter()
        .filter_map(|(path, text)| Some((path.strip_prefix(&start)?.to_owned(), text)))
        .collect()
}

fn is_part(path: &str) -> bool {
    path.split('/')
        .any(|name| name.starts_with('.') && name.contains(".part-"))
}

fn parts(disk: &Memory) -> Vec<String> {
    disk.all()
        .into_keys()
        .filter(|path| is_part(path))
        .collect()
}

fn why(outcome: &Outcome) -> Vec<(&str, Why)> {
    let left = outcome.left.iter();
    left.map(|(at, why)| (at.as_str(), *why)).collect()
}

fn trouble(trouble: Trouble) -> Why {
    Why::Trouble(trouble)
}

/// A question that is only true for the call that comes as the `number`th of those for which `when`
/// holds.
fn nth(number: usize, when: fn(&Call) -> bool) -> impl Fn(&Memory, &Call) -> bool {
    move |disk, call| when(call) && disk.calls.borrow().iter().filter(|c| when(c)).count() == number
}

fn is_sync(call: &Call) -> bool {
    matches!(call, Call::Sync(_))
}

/// Calls `does` before the first step for which `when` holds.
fn once(
    disk: &Memory,
    when: impl Fn(&Call) -> bool + 'static,
    does: impl FnOnce(&Memory) + 'static,
) {
    let mut does = Some(does);
    disk.before(move |disk, call| {
        if when(call)
            && let Some(does) = does.take()
        {
            does(disk);
        }
        None
    });
}

#[test]
fn each_request_does_what_it_says() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    disk.folder("/home/me/to");
    disk.folder("/tmp/to");
    let all = below(&disk, "/home/me/t");

    let outcome = quietly(&disk, new_folder(&disk, "/home/me", "new"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(
        below(&disk, "/home/me/new"),
        BTreeMap::from([(String::new(), String::new())])
    );
    assert_eq!(disk.meta("/home/me/new").unwrap().1.mode, 0o755);

    let outcome = quietly(
        &disk,
        copy(&disk, &["/home/me/t", "/home/me/t/a.txt"], "/home/me/to"),
    );
    assert_eq!((outcome.done, outcome.left), (2, vec![]));
    assert_eq!(below(&disk, "/home/me/to/t"), all);
    assert_eq!(below(&disk, "/home/me/t"), all);
    assert_eq!(
        disk.text("/home/me/to/a.txt").unwrap(),
        "text of /home/me/t/a.txt"
    );

    let id = disk.item("/home/me/t").id;
    let outcome = quietly(&disk, rename(&disk, "/home/me/t", "u"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(disk.item("/home/me/u").id, id);

    let outcome = quietly(&disk, moving(&disk, &["/home/me/u"], "/home/me/new"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(disk.item("/home/me/new/u").id, id);
    assert_eq!(disk.meta("/home/me/u"), None);

    // To another volume: the copy is new, and the source is in the Trash.
    let outcome = quietly(&disk, moving(&disk, &["/home/me/new/u"], "/tmp/to"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(below(&disk, "/tmp/to/u"), all);
    assert_eq!(disk.item(&held_at(&disk, "u")).id, id);
    assert_eq!(disk.meta("/home/me/new/u"), None);

    // From one without a Trash.
    let outcome = quietly(&disk, moving(&disk, &["/tmp/to/u"], "/apps"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(below(&disk, "/apps/u"), all);
    assert_eq!(disk.meta("/tmp/to/u"), None);
    assert_eq!(parts(&disk), Vec::<String>::new());
}

#[test]
fn no_change_ever_replaces_a_name() {
    type Put = fn(&Memory, &str);
    let targets: [Put; 6] = [
        |disk, at| disk.put(at, "theirs"),
        |disk, at| disk.put(&format!("{at}/inside"), "theirs"),
        |disk, at| disk.folder(at),
        |disk, at| disk.link(at, "nowhere"),
        |disk, at| disk.other(at),
        |disk, at| tree(disk, at),
    ];
    let requests: [(&str, With); 6] = [
        ("/home/me/to/x", |disk, _| {
            new_folder(disk, "/home/me/to", "x")
        }),
        ("/home/me/from/y", |disk, from| rename(disk, from, "y")),
        ("/home/me/to/x", |disk, from| {
            copy(disk, &[from], "/home/me/to")
        }),
        ("/tmp/to/x", |disk, from| copy(disk, &[from], "/tmp/to")),
        ("/home/me/to/x", |disk, from| {
            moving(disk, &[from], "/home/me/to")
        }),
        ("/tmp/to/x", |disk, from| moving(disk, &[from], "/tmp/to")),
    ];
    for (at, request) in requests {
        for target in targets {
            for folder in [false, true] {
                for answer in [None, Some(Skip), Some(KeepBoth), Some(Replace)] {
                    let disk = Memory::new();
                    let from = "/home/me/from/x";
                    if folder {
                        tree(&disk, from)
                    } else {
                        disk.put(from, "mine")
                    }
                    disk.folder("/home/me/to");
                    disk.folder("/tmp/to");
                    target(&disk, at);
                    disk.put(TRASH, "no folder");
                    let (id, all) = (disk.item(at).id, below(&disk, at));
                    let text = disk.text(at);
                    let mine = below(&disk, from);
                    let request = request(&disk, from);
                    // Without a Trash nothing can be replaced, whatever somebody answers.
                    let person = Person::new(|clash| {
                        assert!(!clash.replace);
                        answer.map(|answer| (answer, false))
                    });
                    let outcome = run(
                        &disk,
                        request,
                        &person,
                        &AtomicBool::new(false),
                        &mut |_| {},
                    );
                    assert_eq!(disk.item(at).id, id);
                    assert_eq!((below(&disk, at), disk.text(at)), (all, text));
                    assert_eq!(parts(&disk), Vec::<String>::new());
                    // And what was to go there is still somewhere, whole.
                    let places = [from, "/home/me/to/x (2)", "/tmp/to/x (2)"];
                    assert!(
                        places
                            .iter()
                            .any(|at| { disk.meta(at).is_some() && below(&disk, at) == mine })
                    );
                    assert_eq!(outcome.done + outcome.left.len(), 1, "{outcome:?}");
                }
            }
        }
    }
}

#[test]
fn a_name_made_meanwhile_stops_the_rename() {
    let theirs = |to: &'static str| {
        let disk = Memory::new();
        disk.put("/home/me/x", "mine");
        disk.folder("/home/me/to");
        once(
            &disk,
            |call| matches!(call, Call::RenameNew(..)),
            move |disk| disk.put(to, "theirs"),
        );
        disk
    };
    let disk = theirs("/home/me/y");
    let outcome = quietly(&disk, rename(&disk, "/home/me/x", "y"));
    assert_eq!(why(&outcome), [("/home/me/x", trouble(Trouble::Exists))]);
    assert_eq!(disk.text("/home/me/x").unwrap(), "mine");
    assert_eq!(disk.text("/home/me/y").unwrap(), "theirs");

    // One that goes to a folder can ask, though nobody had the name when it began.
    for (request, answer, new) in [
        (copy as fn(&Memory, &[&str], &str) -> Request, Skip, None),
        (copy, KeepBoth, Some("mine")),
        (moving, Skip, None),
        (moving, KeepBoth, Some("mine")),
    ] {
        let disk = theirs("/home/me/to/x");
        let person = Person::always(answer);
        let outcome = go(
            &disk,
            request(&disk, &["/home/me/x"], "/home/me/to"),
            &person,
        );
        assert_eq!(person.asked(), 1);
        assert_eq!(disk.text("/home/me/to/x").unwrap(), "theirs");
        assert_eq!(disk.text("/home/me/to/x (2)").as_deref(), new);
        assert_eq!(outcome.done, usize::from(new.is_some()));
        assert_eq!(parts(&disk), Vec::<String>::new());
        assert!(disk.all().values().any(|text| text == "mine"));
    }
}

#[test]
fn another_file_under_the_same_name_is_left_alone() {
    for folder in [false, true] {
        for request in [
            |disk: &Memory| rename(disk, "/home/me/x", "y"),
            |disk: &Memory| copy(disk, &["/home/me/x"], "/tmp"),
            |disk: &Memory| moving(disk, &["/home/me/x"], "/home/me/to"),
            |disk: &Memory| moving(disk, &["/home/me/x"], "/tmp"),
        ] {
            let disk = Memory::new();
            let put = |disk: &Memory| {
                if folder {
                    tree(disk, "/home/me/x")
                } else {
                    disk.put("/home/me/x", "text")
                }
            };
            put(&disk);
            disk.folder("/home/me/to");
            let request = request(&disk);
            disk.take("/home/me/x");
            put(&disk);
            let before = disk.all();
            let outcome = quietly(&disk, request.clone());
            assert_eq!(why(&outcome), [("/home/me/x", Why::Changed)]);
            assert_eq!(disk.all(), before);
            // And one that is gone is told as that.
            disk.take("/home/me/x");
            let outcome = quietly(&disk, request);
            assert_eq!(why(&outcome), [("/home/me/x", trouble(Trouble::Gone))]);
        }
    }
}

#[test]
fn a_source_that_is_swapped_at_the_last_moment_is_not_moved() {
    // Between the question and the answer.
    let disk = Rc::new(Memory::new());
    disk.put("/home/me/x", "mine");
    disk.put("/home/me/to/x", "theirs");
    let request = moving(&disk, &["/home/me/x"], "/home/me/to");
    let person = Person::new(|_| {
        disk.take("/home/me/x");
        disk.put("/home/me/x", "another");
        Some((KeepBoth, false))
    });
    let outcome = go(&disk, request, &person);
    assert_eq!(why(&outcome), [("/home/me/x", Why::Changed)]);
    assert_eq!(disk.text("/home/me/x").unwrap(), "another");
}

#[test]
fn a_target_folder_that_was_swapped_gets_nothing() {
    let swap = |disk: &Memory, to: &str| {
        disk.rename(to, &format!("{to}-old"));
        disk.folder(to);
    };
    let requests = [
        |disk: &Memory, to: &str| new_folder(disk, to, "new"),
        |disk: &Memory, to: &str| copy(disk, &["/home/me/x"], to),
        |disk: &Memory, to: &str| moving(disk, &["/home/me/x"], to),
    ];
    for to in ["/home/me/to", "/tmp/to"] {
        for request in requests {
            let disk = Memory::new();
            tree(&disk, "/home/me/x");
            disk.folder(to);
            let request = request(&disk, to);
            swap(&disk, to);
            let before = disk.all();
            let outcome = quietly(&disk, request);
            assert_eq!((outcome.done, outcome.left[0].1), (0, Why::Changed));
            assert_eq!(disk.all(), before);
        }
        // While the copy is made, and when all is in it.
        let piece = |call: &Call| matches!(call, Call::Piece(_));
        for request in &requests[1..] {
            for moment in [piece, is_sync] {
                let disk = Memory::new();
                tree(&disk, "/home/me/x");
                disk.folder(to);
                let request = request(&disk, to);
                let before = below(&disk, "/home/me/x");
                once(&disk, moment, move |disk| swap(disk, to));
                let outcome = quietly(&disk, request);
                // One that is a single rename copies nothing.
                if disk.calls.borrow().iter().any(piece) {
                    assert_eq!(why(&outcome), [("/home/me/x", Why::Changed)]);
                    assert_eq!(below(&disk, "/home/me/x"), before);
                    assert_eq!(below(&disk, to).len(), 1);
                }
            }
        }
    }
}

/// Everything that can be asked for, on a disk that is ready for it, and what the person answers.
type Scene = (&'static str, fn(&Memory) -> Request, Answer);

fn scenes() -> Vec<Scene> {
    fn ready(disk: &Memory) {
        tree(disk, "/home/me/t");
        tree(disk, "/apps/t");
        disk.put("/home/me/one", "one");
        disk.put("/apps/one", "one of the apps");
        for to in ["/home/me/to", "/apps/to", "/tmp/to"] {
            disk.put(&format!("{to}/other"), &format!("other in {to}"));
        }
        disk.set_mode("/apps/t/b/deep", 0o555);
    }
    /// The same with everything there already.
    fn taken(disk: &Memory) {
        ready(disk);
        disk.set_mode("/apps/t/b/deep", 0o755);
        for to in ["/home/me/to", "/apps/to"] {
            tree(disk, &format!("{to}/t"));
            disk.put(&format!("{to}/one"), &format!("one in {to}"));
        }
    }
    const HOME: &[&str] = &["/home/me/t", "/home/me/one"];
    const APPS: &[&str] = &["/apps/t", "/apps/one"];
    vec![
        (
            "new folder",
            |d| {
                ready(d);
                new_folder(d, "/home/me", "new")
            },
            Skip,
        ),
        (
            "rename",
            |d| {
                ready(d);
                rename(d, "/home/me/t", "u")
            },
            Skip,
        ),
        (
            "rename to a taken name",
            |d| {
                ready(d);
                rename(d, "/home/me/t", "one")
            },
            Skip,
        ),
        (
            "copy",
            |d| {
                ready(d);
                copy(d, HOME, "/home/me/to")
            },
            Skip,
        ),
        (
            "copy away",
            |d| {
                ready(d);
                copy(d, HOME, "/tmp/to")
            },
            Skip,
        ),
        (
            "copy beside",
            |d| {
                taken(d);
                copy(d, APPS, "/home/me/to")
            },
            KeepBoth,
        ),
        (
            "copy over",
            |d| {
                taken(d);
                copy(d, APPS, "/home/me/to")
            },
            Replace,
        ),
        (
            "copy, skip",
            |d| {
                taken(d);
                copy(d, APPS, "/home/me/to")
            },
            Skip,
        ),
        (
            "copy to itself",
            |d| {
                ready(d);
                copy(d, HOME, "/home/me")
            },
            KeepBoth,
        ),
        (
            "move",
            |d| {
                ready(d);
                moving(d, HOME, "/home/me/to")
            },
            Skip,
        ),
        (
            "move beside",
            |d| {
                taken(d);
                moving(d, HOME, "/home/me/to")
            },
            KeepBoth,
        ),
        (
            "move over",
            |d| {
                taken(d);
                moving(d, HOME, "/home/me/to")
            },
            Replace,
        ),
        (
            "move out of the home",
            |d| {
                ready(d);
                moving(d, HOME, "/tmp/to")
            },
            Skip,
        ),
        (
            "move into the home",
            |d| {
                ready(d);
                moving(d, APPS, "/home/me/to")
            },
            Skip,
        ),
        (
            "move into the home, over",
            |d| {
                taken(d);
                moving(d, APPS, "/home/me/to")
            },
            Replace,
        ),
        (
            "move away, beside",
            |d| {
                taken(d);
                moving(d, HOME, "/apps/to")
            },
            KeepBoth,
        ),
        (
            "move from apps",
            |d| {
                ready(d);
                moving(d, APPS, "/tmp/to")
            },
            Skip,
        ),
        (
            "to the Trash",
            |d| {
                ready(d);
                to_trash(d, HOME)
            },
            Skip,
        ),
        (
            "put back",
            |d| {
                ready(d);
                quietly(d, to_trash(d, HOME));
                Request::PutBack { items: all_held(d) }
            },
            Skip,
        ),
        (
            "undo a copy over",
            |d| {
                taken(d);
                undo(d, copy(d, HOME, "/home/me/to"))
            },
            Skip,
        ),
        (
            "undo a move over",
            |d| {
                taken(d);
                undo(d, moving(d, HOME, "/home/me/to"))
            },
            Skip,
        ),
        (
            "undo a move out of the home",
            |d| {
                ready(d);
                undo(d, moving(d, HOME, "/tmp/to"))
            },
            Skip,
        ),
        (
            "undo to the Trash",
            |d| {
                ready(d);
                undo(d, to_trash(d, HOME))
            },
            Skip,
        ),
    ]
}

/// Does this, and gives the request that takes it back.
fn undo(disk: &Memory, request: Request) -> Request {
    let step = go(disk, request, &Person::always(Replace)).step.unwrap();
    Request::Undo { step }
}

#[test]
fn after_a_stop_at_any_step_every_file_is_still_somewhere() {
    for (scene, prepare, answer) in scenes() {
        let whole = Memory::new();
        let request = prepare(&whole);
        let begin = whole.calls.borrow().len();
        go(&whole, request, &Person::always(answer));
        let steps = whole.calls.borrow().len();
        assert!(steps > begin + 1, "{scene}");
        for stop in begin..=steps {
            let disk = Memory::new();
            let request = prepare(&disk);
            disk.keep();
            let before = disk.all();
            let folders: BTreeSet<_> = before.keys().filter(|p| p.ends_with("/t/")).collect();
            disk.stop.set(Some(stop));
            go(&disk, request, &Person::always(answer));
            // The machine can also lose its power, and then each volume may be as it was when it
            // was last told to keep what it has.
            for lost in 0..8 {
                let volumes = ["/home/me", "/apps", "/tmp"];
                let lost: Vec<_> = (0..3)
                    .filter(|n| lost >> n & 1 == 1)
                    .map(|n| volumes[n])
                    .collect();
                let after = disk.all_after(&lost);
                let at = format!("{scene}, stopped after {stop} of {steps}, lost {lost:?}");
                let seen: BTreeMap<_, _> = after
                    .iter()
                    .filter(|(path, _)| !is_part(path) && !is_record(path))
                    .collect();
                for (path, text) in before.iter().filter(|(path, _)| !is_record(path)) {
                    assert!(
                        seen.values().any(|now| *now == text),
                        "{at}: {path} is gone"
                    );
                }
                // And nothing under a real name is half there.
                for (path, text) in &seen {
                    assert!(
                        before.values().any(|was| was == *text),
                        "{at}: {path} is broken"
                    );
                }
                for path in seen
                    .keys()
                    .filter(|path| path.ends_with("/t/") || path.ends_with("/t (2)/"))
                {
                    // One that is taken away piece by piece is the source, and only that.
                    let count = seen
                        .keys()
                        .filter(|other| other.starts_with(path.as_str()))
                        .count();
                    let source = scene.starts_with("move") && folders.contains(path);
                    assert!(count == 9 || source, "{at}: {path} has {count}");
                }
            }
        }
    }
}

#[test]
fn a_stop_during_a_move_leaves_one_whole_tree() {
    // The source goes only when the copy is whole and safe, so one of the two is always whole.
    let prepare = |disk: &Memory| {
        tree(disk, "/apps/t");
        disk.folder("/tmp/to");
        disk.keep();
        moving(disk, &["/apps/t"], "/tmp/to")
    };
    let disk = Memory::new();
    let request = prepare(&disk);
    let all = below(&disk, "/apps/t");
    assert_eq!(quietly(&disk, request).done, 1);
    let steps = disk.calls.borrow().len();
    for stop in 0..=steps {
        let disk = Memory::new();
        let request = prepare(&disk);
        disk.stop.set(Some(stop));
        quietly(&disk, request);
        for lost in [&[][..], &["/tmp"], &["/apps"]] {
            let after = disk.all_after(lost);
            let whole = |at: &str| {
                all.iter()
                    .all(|(path, text)| after.get(&format!("{at}/{path}")) == Some(text))
            };
            assert!(
                whole("/apps/t") || whole("/tmp/to/t"),
                "{stop} of {steps}, {lost:?}"
            );
        }
    }
}

#[test]
fn a_full_disk_leaves_no_file_under_the_real_name() {
    for request in [copy, moving] {
        let mut full = 0;
        for room in 0.. {
            let disk = Memory::new();
            tree(&disk, "/apps/t");
            disk.put("/apps/last", "l");
            disk.folder("/tmp/to");
            let before = disk.all();
            let request = request(&disk, &["/apps/t", "/apps/last"], "/tmp/to");
            disk.room.set(room);
            let outcome = quietly(&disk, request);
            if outcome.done == 2 {
                break;
            }
            full += 1;
            assert!(!outcome.cancelled);
            if outcome.done == 0 {
                // The second one would have fitted, but nobody tries after a full disk.
                let why_ = trouble(Trouble::Full);
                assert_eq!(why(&outcome), [("/apps/t", why_), ("/apps/last", why_)]);
                // To take something away needs a little room as well.
                let part = place("/tmp/to/.t.part-1");
                match &outcome.unfinished[..] {
                    [] => assert_eq!((disk.all(), disk.room.get()), (before, room)),
                    [at] => assert_eq!((at, disk.room.get()), (&part, 0)),
                    more => panic!("{more:?}"),
                }
            } else {
                // The first one was finished and stays.
                assert_eq!(why(&outcome), [("/apps/last", trouble(Trouble::Full))]);
                assert_eq!(below(&disk, "/tmp/to/t").len(), 9);
                assert_eq!(outcome.unfinished.len(), parts(&disk).len());
                assert!(outcome.unfinished.is_empty() || disk.room.get() == 0);
            }
        }
        assert!(full > 100, "{full}");
    }
}

#[test]
fn a_move_that_left_something_out_keeps_the_source() {
    let spoil: [(&str, Why, Does); 5] = [
        ("b/deep/d.txt", trouble(Trouble::NotAllowed), |disk| {
            disk.set_mode("/apps/t/b/deep/d.txt", 0);
        }),
        ("b/deep", trouble(Trouble::NotAllowed), |disk| {
            disk.set_mode("/apps/t/b/deep", 0o100);
        }),
        ("b/pipe", trouble(Trouble::NotPossible), |disk| {
            disk.other("/apps/t/b/pipe")
        }),
        ("b/link", trouble(Trouble::NotPossible), |disk| {
            disk.link("/apps/t/b/link", "nowhere");
            disk.before(|_, call| {
                matches!(call, Call::CopyLink(..)).then_some(Trouble::NotPossible)
            });
        }),
        ("b/.versions", Why::Bad(Bad::Reserved), |disk| {
            disk.put("/apps/t/b/.versions/v", "a version");
        }),
    ];
    for (name, reason, spoil) in spoil {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.folder("/tmp/to");
        spoil(&disk);
        let before = below(&disk, "/apps/t");
        let outcome = quietly(&disk, moving(&disk, &["/apps/t"], "/tmp/to"));
        let left = format!("/apps/t/{name}");
        assert_eq!((outcome.done, why(&outcome)), (0, vec![(&*left, reason)]));
        assert_eq!(below(&disk, "/apps/t"), before, "{name}");
        // The copy has its name all the same, and everything but that.
        let copy = below(&disk, "/tmp/to/t");
        assert_eq!(copy["z.txt"], "text of /apps/t/z.txt");
        assert_eq!(copy.get(name), None);
        assert_eq!(parts(&disk), Vec::<String>::new());
    }
}

/// Runs a move of `/apps/t` to `/tmp/to` with `does` before each step in turn, but not where
/// `spared` says so.
fn at_each_step(
    does: fn(&Memory),
    spared: fn(&Call) -> bool,
    check: impl Fn(&Memory, &Outcome, usize),
) {
    for step in 1.. {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.folder("/tmp/to");
        let request = moving(&disk, &["/apps/t"], "/tmp/to");
        let now = Rc::new(RefCell::new(Vec::new()));
        let seen = now.clone();
        disk.before(move |disk, call| {
            seen.borrow_mut().push(call.clone());
            if seen.borrow().len() == step && !spared(call) {
                does(disk);
            }
            None
        });
        let outcome = quietly(&disk, request);
        if now.borrow().len() < step {
            assert!(step > 60, "{step}");
            break;
        }
        check(&disk, &outcome, step);
    }
}

#[test]
fn a_file_added_deep_in_the_source_during_the_move_survives() {
    let new = "/apps/t/b/deep/new.txt";
    at_each_step(
        // When the folder is gone, nobody can put anything there.
        |disk| {
            if disk.meta("/apps/t/b/deep").is_some() {
                disk.put("/apps/t/b/deep/new.txt", "new");
            }
        },
        |_| false,
        |disk, outcome, step| {
            let added = disk.all().values().any(|text| text == "new");
            let gone = disk.meta("/apps/t/b/deep").is_none();
            assert!(added || gone, "{step}");
            // If it is not in the copy, the person hears of it.
            if disk.text(new).is_some() {
                assert_eq!(outcome.done, 0, "{step}");
                assert!(
                    outcome.left.iter().all(|(_, why)| *why == Why::Changed),
                    "{outcome:?}"
                );
            } else {
                assert_eq!((outcome.done, &outcome.left), (1, &vec![]), "{step}");
            }
        },
    );
}

#[test]
fn a_nested_file_changed_during_the_move_survives() {
    at_each_step(
        |disk| {
            if disk.meta("/apps/t/b/deep/d.txt").is_some() {
                // As long as before, so that only the time tells.
                disk.put("/apps/t/b/deep/d.txt", "TEXT OF /apps/t/b/deep/d.txt");
            }
        },
        // The moment between the last look and the removal, which nothing can close.
        |call| *call == Call::RemoveFile(place("/apps/t/b/deep/d.txt")),
        |disk, outcome, step| {
            let texts: Vec<_> = disk.all().into_values().collect();
            let changed = texts.iter().any(|text| text.starts_with("TEXT"));
            let both = texts
                .iter()
                .any(|text| text == "text of /apps/t/b/deep/d.txt");
            assert!(changed || both, "{step}");
            if disk.meta("/apps/t/b/deep/d.txt").is_some() {
                assert!(changed, "{step}");
                assert_eq!(outcome.done, 0, "{step}");
            }
        },
    );
}

#[test]
fn a_file_changed_while_the_source_is_removed_survives() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.folder("/tmp/to");
    let request = moving(&disk, &["/apps/t"], "/tmp/to");
    // The entries go in the order of their names.
    once(
        &disk,
        |call| matches!(call, Call::RemoveFile(_)),
        |disk| {
            disk.put("/apps/t/z.txt", "changed");
            disk.take("/apps/t/b/c.txt");
            disk.put("/apps/t/b/c.txt", "another");
        },
    );
    let outcome = quietly(&disk, request);
    assert_eq!(
        why(&outcome),
        [
            ("/apps/t/b/c.txt", Why::Changed),
            ("/apps/t/z.txt", Why::Changed)
        ]
    );
    let left = below(&disk, "/apps/t");
    let left: Vec<_> = left.iter().map(|(path, text)| (&**path, &**text)).collect();
    assert_eq!(
        left,
        [
            ("", ""),
            ("b/", ""),
            ("b/c.txt", "another"),
            ("z.txt", "changed")
        ]
    );
    assert_eq!(below(&disk, "/tmp/to/t").len(), 9);
}

#[test]
fn a_failed_sync_keeps_the_source() {
    for from in ["/apps", "/home/me"] {
        for failure in [Trouble::NotAnswered, Trouble::Full, Trouble::Damaged] {
            // Before the copy has its name, and after it.
            for number in [1, 2] {
                let disk = Memory::new();
                let source = format!("{from}/t");
                tree(&disk, &source);
                disk.folder("/tmp/to");
                let before = below(&disk, &source);
                let fails = nth(number, is_sync);
                disk.before(move |disk, call| fails(disk, call).then_some(failure));
                let outcome = quietly(&disk, moving(&disk, &[&source], "/tmp/to"));
                assert_eq!(why(&outcome), [(&*source, trouble(failure))]);
                assert_eq!(below(&disk, &source), before);
                assert_eq!(parts(&disk), Vec::<String>::new());
                if number == 1 {
                    assert_eq!((disk.meta("/tmp/to/t"), outcome.both), (None, vec![]));
                } else {
                    assert_eq!(below(&disk, "/tmp/to/t"), before);
                    assert_eq!(outcome.both, [(place(&source), place("/tmp/to/t"))]);
                }
            }
        }
    }
}

#[test]
fn the_copy_is_safe_before_it_has_its_name_and_the_source_goes_last() {
    for (request, from) in [
        (copy as fn(&Memory, &[&str], &str) -> Request, "/apps/t"),
        (moving, "/apps/t"),
        (moving, "/home/me/t"),
    ] {
        let disk = Memory::new();
        tree(&disk, from);
        disk.folder("/tmp/to");
        let all = below(&disk, from).len();
        let request = request(&disk, &[from], "/tmp/to");
        let moves = matches!(request, Request::Move { .. });
        quietly(&disk, request);
        let calls = disk.calls.borrow();
        let find = |after: usize, is: &dyn Fn(&Call) -> bool| {
            let found = calls[after..].iter().position(is);
            found.map(|at| after + at)
        };
        // How many things below `at` were looked at in these steps.
        let looks = |steps: &[Call], at: &str| {
            let at = place(at);
            let looks = steps
                .iter()
                .filter(|call| matches!(call, Call::Look(now) if at.holds(now)));
            looks.count()
        };
        let part = place("/tmp/to/.t.part-1");
        let safe = |call: &Call| matches!(call, Call::Sync(file) if part.holds(file));
        let safe = find(0, &safe).unwrap();
        let named = |call: &Call| matches!(call, Call::RenameNew(from, _) if *from == part);
        let named = find(safe, &named).unwrap();
        assert!(looks(&calls[safe..named], part.as_str()) >= all);
        let again = find(named, &is_sync);
        assert_eq!(again.is_some(), moves);
        let Some(again) = again else { continue };
        let goes = |call: &Call| matches!(call, Call::RemoveFile(at) | Call::RenameNew(at, _) if place(from).holds(at));
        let goes = find(0, &goes).unwrap();
        assert!(again < goes);
        assert_eq!(looks(&calls[again..goes], "/tmp/to/t"), 1);
        assert!(looks(&calls[again..goes], from) >= all);
    }
}

#[test]
fn a_copy_that_went_again_keeps_the_source() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.folder("/tmp/to");
    let before = below(&disk, "/apps/t");
    let request = moving(&disk, &["/apps/t"], "/tmp/to");
    disk.before(|disk, _| {
        // As soon as it has its name.
        if disk.meta("/tmp/to/t").is_some() {
            disk.take("/tmp/to/t");
        }
        None
    });
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t", Why::Lost)]);
    assert_eq!(below(&disk, "/apps/t"), before);
    assert_eq!(outcome.both, []);
}

#[test]
fn a_name_that_was_given_without_an_answer_harms_nothing() {
    for (request, answer) in [
        (copy as fn(&Memory, &[&str], &str) -> Request, Skip),
        (moving, Skip),
        (copy, Replace),
        (moving, Replace),
    ] {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.folder("/home/me/to");
        if answer == Replace {
            disk.put("/home/me/to/t", "old");
        }
        let request = request(&disk, &["/apps/t"], "/home/me/to");
        disk.before(|disk, call| match call {
            Call::RenameNew(from, to) if is_part(from.as_str()) => {
                disk.rename(from.as_str(), to.as_str());
                Some(Trouble::NotAnswered)
            }
            _ => None,
        });
        let outcome = go(&disk, request, &Person::always(answer));
        // One look tells that it was given.
        let done = Outcome {
            done: 1,
            step: outcome.step.clone(),
            ..Outcome::default()
        };
        assert_eq!(outcome, done);
        assert_eq!(below(&disk, "/home/me/to/t").len(), 9);
        if answer == Replace {
            assert_eq!(disk.text("/home/me/.trash/2/t").unwrap(), "old");
        }
    }
}

#[test]
fn a_source_that_got_another_name_is_told_once() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let request = moving(&disk, &["/apps/t"], "/tmp");
    // After the last byte of the copy.
    disk.before(|disk, call| {
        if *call == Call::Set(place("/tmp/.t.part-1")) && disk.meta("/apps/t").is_some() {
            disk.rename("/apps/t", "/apps/u");
        }
        None
    });
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t", trouble(Trouble::Gone))]);
    assert_eq!(below(&disk, "/apps/u").len(), 9);
    assert_eq!(below(&disk, "/tmp/t").len(), 9);
}

#[test]
fn a_folder_without_files_is_moved_to_another_volume() {
    let disk = Memory::new();
    disk.folder("/apps/t/a/b");
    disk.folder("/tmp/to");
    let outcome = quietly(&disk, moving(&disk, &["/apps/t"], "/tmp/to"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(disk.meta("/apps/t"), None);
    assert!(disk.meta("/tmp/to/t/a/b").is_some());
    assert!(
        !disk
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, Call::Sync(_)))
    );
}

#[test]
fn who_could_read_the_source_can_read_the_copy() {
    // These are somebody else's, and the copy belongs to this user.
    let disk = Memory::new();
    disk.put("/apps/t/b/x", "text");
    disk.set_mode("/apps/t/b/x", 0o044);
    disk.give_away("/apps/t/b/x");
    disk.set_mode("/apps/t/b", 0o075);
    disk.give_away("/apps/t/b");
    let request = copy(&disk, &["/apps/t"], "/tmp");
    assert_eq!(quietly(&disk, request).left, []);
    assert_eq!(disk.meta("/tmp/t/b/x").unwrap().1.mode, 0o444);
    assert_eq!(disk.meta("/tmp/t/b").unwrap().1.mode, 0o575);
    let request = moving(&disk, &["/apps/t/b/x"], "/tmp");
    assert_eq!(disk.meta("/apps/t/b/x").unwrap().1.mode, 0o044);
    let outcome = quietly(&disk, request);
    // It may not be taken out of the folder.
    assert_eq!(
        why(&outcome),
        [("/apps/t/b/x", trouble(Trouble::NotAllowed))]
    );
    assert_eq!(disk.text("/tmp/x").unwrap(), "text");
}

#[test]
fn a_clash_is_asked_again_if_the_target_changed() {
    let ready = || {
        let disk = Rc::new(Memory::new());
        disk.put("/apps/x", "mine");
        disk.put("/home/me/x", "theirs");
        disk
    };
    // While the question was open: another text, another file, and none.
    let changes: [(Does, usize); 3] = [
        (|disk| disk.put("/home/me/x", "THEIRS"), 2),
        (
            |disk| {
                disk.take("/home/me/x");
                disk.put("/home/me/x", "THEIRS")
            },
            2,
        ),
        (|disk| disk.take("/home/me/x"), 1),
    ];
    for (change, times) in changes {
        for request in [copy, moving] {
            let disk = ready();
            let mut first = true;
            let person = Person::new(|_| {
                if std::mem::take(&mut first) {
                    change(&disk);
                }
                Some((Replace, false))
            });
            let outcome = go(&disk, request(&disk, &["/apps/x"], "/home/me"), &person);
            assert_eq!((outcome.done, person.asked()), (1, times));
            assert_eq!(disk.text("/home/me/x").unwrap(), "mine");
            let kept = (times == 2).then_some("THEIRS");
            assert_eq!(disk.text("/home/me/.trash/2/x").as_deref(), kept);
            if let [first, second] = &person.asked.borrow()[..] {
                assert_ne!(first.target, second.target);
                assert_eq!(first.source, second.source);
            }
        }
    }
    // After the answer, while the copy was made.
    let disk = ready();
    let request = copy(&disk, &["/apps/x"], "/home/me");
    once(
        &disk,
        |call| matches!(call, Call::Piece(_)),
        |disk| disk.put("/home/me/x", "THEIRS"),
    );
    let mut answers = [Replace, Skip].into_iter();
    let person = Person::new(|_| Some((answers.next().unwrap(), false)));
    let outcome = go(&disk, request, &person);
    assert_eq!(why(&outcome), [("/apps/x", Why::Skipped)]);
    assert_eq!(disk.text("/home/me/x").unwrap(), "THEIRS");
    assert_eq!(parts(&disk), Vec::<String>::new());
    // Skip is skip, also if nothing is in the way any more.
    let disk = ready();
    let person = Person::new(|_| {
        disk.take("/home/me/x");
        Some((Skip, false))
    });
    let outcome = go(&disk, moving(&disk, &["/apps/x"], "/home/me"), &person);
    assert_eq!(why(&outcome), [("/apps/x", Why::Skipped)]);
    assert_eq!(disk.text("/apps/x").unwrap(), "mine");
}

#[test]
fn an_answer_that_leaves_the_target_alone_holds_for_all_that_it_does() {
    // A file that somebody writes to all the time would be asked about without an end.
    let disk = Rc::new(Memory::new());
    disk.put("/apps/log", "mine");
    disk.put("/home/me/log", "0");
    let mut lines = 0;
    let person = Person::new(|_| {
        lines += 1;
        disk.put("/home/me/log", &"line".repeat(lines));
        Some((KeepBoth, lines == 3))
    });
    let outcome = go(&disk, copy(&disk, &["/apps/log"], "/home/me"), &person);
    assert_eq!((outcome.done, person.asked()), (1, 3));
    assert_eq!(disk.text("/home/me/log (2)").unwrap(), "mine");
}

#[test]
fn replaced_things_are_in_the_trash_and_come_back_if_it_fails() {
    let ready = || {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.put("/home/me/t/old.txt", "old");
        disk
    };
    let old = |disk: &Memory, at: &str| disk.text(&format!("{at}/old.txt")).is_some();
    for request in [copy, moving] {
        let disk = ready();
        let person = Person::always(Replace);
        let outcome = go(&disk, request(&disk, &["/apps/t"], "/home/me"), &person);
        assert_eq!((outcome.done, person.asked()), (1, 1));
        // As a whole: the two are not joined.
        assert_eq!(below(&disk, "/home/me/t").len(), 9);
        assert!(!old(&disk, "/home/me/t") && old(&disk, "/home/me/.trash/2/t"));
    }
    // The old one is away for only a moment: everything else is ready then.
    let disk = ready();
    go(
        &disk,
        copy(&disk, &["/apps/t"], "/home/me"),
        &Person::always(Replace),
    );
    let calls = disk.calls.borrow();
    let mut changes = calls
        .iter()
        .filter(|call| !matches!(call, Call::Look(_) | Call::Names(_)));
    // The new name is made safe.
    assert!(changes.next_back().is_some_and(is_sync));
    assert!(
        matches!(changes.next_back(), Some(Call::RenameNew(from, _)) if is_part(from.as_str()))
    );
    assert!(
        matches!(changes.next_back(), Some(Call::RenameNew(from, _)) if *from == place("/home/me/t"))
    );
    drop(calls);

    // The name cannot be given: the second of three renames.
    let fails = |disk: &Memory, taken: bool| {
        let mut renames = 0;
        disk.before(move |disk, call| {
            renames += usize::from(matches!(call, Call::RenameNew(..)));
            if renames != 2 || !matches!(call, Call::RenameNew(..)) {
                return None;
            }
            if taken {
                disk.put("/home/me/t", "somebody else's");
            }
            Some(if taken {
                Trouble::Exists
            } else {
                Trouble::NotAllowed
            })
        });
    };
    let disk = ready();
    fails(&disk, false);
    let outcome = go(
        &disk,
        copy(&disk, &["/apps/t"], "/home/me"),
        &Person::always(Replace),
    );
    assert_eq!(why(&outcome), [("/apps/t", trouble(Trouble::NotAllowed))]);
    assert!(old(&disk, "/home/me/t"));
    assert_eq!((outcome.elsewhere, parts(&disk)), (vec![], vec![]));

    // Somebody has the name now. The old one stays in the Trash, and the person hears where.
    let disk = ready();
    fails(&disk, true);
    let mut answers = [Replace, Skip].into_iter();
    let person = Person::new(|_| Some((answers.next().unwrap(), false)));
    let outcome = go(&disk, copy(&disk, &["/apps/t"], "/home/me"), &person);
    assert_eq!(why(&outcome), [("/apps/t", Why::Skipped)]);
    assert_eq!(outcome.elsewhere, [place("/home/me/.trash/2/t")]);
    assert!(old(&disk, "/home/me/.trash/2/t"));
    assert_eq!(disk.text("/home/me/t").unwrap(), "somebody else's");
}

#[test]
fn replace_is_not_offered_for_the_source_itself_or_what_holds_it() {
    let offered = |request: fn(&Memory) -> Request| {
        let disk = Memory::new();
        disk.put("/home/me/a/x/x/file", "text");
        disk.put("/home/me/b/x", "other");
        disk.put("/apps/x", "app");
        disk.put("/apps/to/x", "other app");
        *disk.alias.borrow_mut() = Some((place("/second"), place("/home/me")));
        let before = disk.all();
        let person = Person::always(Replace);
        let outcome = go(&disk, request(&disk), &person);
        let offered = person.asked.borrow()[0].replace;
        if !offered {
            assert_eq!(outcome.left[0].1, trouble(Trouble::NotPossible));
            assert_eq!(disk.all(), before);
        }
        offered
    };
    assert!(offered(|disk| moving(
        disk,
        &["/home/me/b/x"],
        "/home/me/a"
    )));
    assert!(offered(|disk| copy(disk, &["/apps/x"], "/home/me/a")));
    // Itself.
    assert!(!offered(|disk| copy(disk, &["/home/me/a/x"], "/home/me/a")));
    assert!(!offered(|disk| copy(disk, &["/second/a/x"], "/home/me/a")));
    // What holds it.
    assert!(!offered(|disk| moving(
        disk,
        &["/home/me/a/x/x"],
        "/home/me/a"
    )));
    assert!(!offered(|disk| copy(
        disk,
        &["/second/a/x/x"],
        "/home/me/a"
    )));
    // On a volume without a Trash.
    assert!(!offered(|disk| copy(disk, &["/apps/x"], "/apps/to")));
}

#[test]
fn a_copy_keeps_the_mode_and_a_move_the_time_of_files() {
    let modes = [
        ("a.txt", 0o755),
        ("b/c.txt", 0o400),
        ("b/deep/d.txt", 0o644),
        ("b", 0o711),
    ];
    for request in [copy, moving] {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.folder("/tmp/to");
        for (path, mode) in modes {
            disk.set_mode(&format!("/apps/t/{path}"), mode);
        }
        let meta = |at: &str, path: &str| disk.meta(&format!("{at}/{path}")).unwrap().1;
        let before: Vec<_> = modes
            .iter()
            .map(|(path, _)| meta("/apps/t", path))
            .collect();
        let request = request(&disk, &["/apps/t"], "/tmp/to");
        let moves = matches!(request, Request::Move { .. });
        assert_eq!(quietly(&disk, request).done, 1);
        for ((path, mode), before) in modes.iter().zip(before) {
            let after = meta("/tmp/to/t", path);
            assert_eq!(after.mode, *mode, "{path}");
            if *path != "b" {
                assert_eq!(after.mtime_ns == before.mtime_ns, moves, "{path}");
            }
        }
    }
}

#[test]
fn a_folder_without_write_permission_is_copied_whole() {
    let ready = || {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.folder("/tmp/to");
        for path in ["/apps/t/b/deep", "/apps/t/b", "/apps/t"] {
            disk.set_mode(path, 0o555);
        }
        disk
    };
    let disk = ready();
    let before = below(&disk, "/apps/t");
    let outcome = quietly(&disk, copy(&disk, &["/apps/t"], "/tmp/to"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(below(&disk, "/tmp/to/t"), before);
    assert_eq!(disk.meta("/tmp/to/t/b/deep").unwrap().1.mode, 0o555);
    // It can be taken away again when it gets no name.
    let disk = ready();
    let before = disk.all();
    disk.before(|_, call| matches!(call, Call::RenameNew(..)).then_some(Trouble::NotAllowed));
    assert_eq!(quietly(&disk, copy(&disk, &["/apps/t"], "/tmp/to")).done, 0);
    assert_eq!(disk.all(), before);
    // The source of a move keeps its rights, so it stays, and the person hears of it.
    let disk = ready();
    let before = below(&disk, "/apps/t");
    let outcome = quietly(&disk, moving(&disk, &["/apps/t"], "/tmp/to"));
    assert_eq!(outcome.done, 0);
    assert!(
        outcome
            .left
            .iter()
            .all(|(_, why)| *why == trouble(Trouble::NotAllowed))
    );
    assert_eq!(below(&disk, "/apps/t"), before);
    assert_eq!(below(&disk, "/tmp/to/t"), before);
}

#[test]
fn a_folder_does_not_go_into_itself() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    *disk.alias.borrow_mut() = Some((place("/second"), place("/home/me")));
    let before = disk.all();
    for to in [
        "/home/me/t",
        "/home/me/t/b",
        "/home/me/t/b/deep",
        "/second/t/b",
    ] {
        for request in [copy, moving] {
            let outcome = quietly(&disk, request(&disk, &["/home/me/t"], to));
            assert_eq!(why(&outcome), [("/home/me/t", Why::IntoItself)], "{to}");
            assert_eq!(disk.all(), before);
        }
    }
}

#[test]
fn a_copy_does_not_copy_itself() {
    // The folder shows the one that it is copied to.
    let disk = Memory::new();
    disk.put("/apps/t/file", "file");
    disk.folder("/apps/t/mount");
    disk.put("/tmp/m/other", "other");
    *disk.alias.borrow_mut() = Some((place("/apps/t/mount"), place("/tmp/m")));
    let outcome = quietly(&disk, copy(&disk, &["/apps/t"], "/tmp/m"));
    assert_eq!(
        why(&outcome),
        [("/apps/t/mount/.t.part-1", Why::IntoItself)]
    );
    let copied = below(&disk, "/tmp/m/t");
    let copied: Vec<_> = copied.keys().map(|path| &**path).collect();
    assert_eq!(copied, ["", "file", "mount/", "mount/other"]);
}

#[test]
fn a_file_without_a_time_is_not_removed() {
    // Nobody could tell whether it changed.
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    disk.set(&place("/apps/x"), None, Some(0)).unwrap();
    let outcome = quietly(&disk, moving(&disk, &["/apps/x"], "/tmp"));
    assert_eq!(why(&outcome), [("/apps/x", Why::Changed)]);
    assert_eq!(disk.text("/apps/x").unwrap(), "text");
    assert_eq!(disk.text("/tmp/x").unwrap(), "text");
}

#[test]
fn what_is_there_already_is_not_moved() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    let outcome = quietly(&disk, moving(&disk, &["/home/me/x"], "/home/me"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    let outcome = quietly(&disk, rename(&disk, "/home/me/x", "x"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert!(
        disk.calls
            .borrow()
            .iter()
            .all(|call| matches!(call, Call::Look(_)))
    );
}

#[test]
fn a_name_that_nobody_tells_is_not_free_and_not_another_one() {
    // Where it is already, and in another folder.
    for (to, at) in [("/home/me", "/home/me/x"), ("/home/me/to", "/home/me/to/x")] {
        for step in 1.. {
            let disk = Memory::new();
            disk.put("/home/me/x", "text");
            disk.folder("/home/me/to");
            let request = moving(&disk, &["/home/me/x"], to);
            let begin = disk.calls.borrow().len();
            disk.before(move |disk, _| {
                (disk.calls.borrow().len() == begin + step).then_some(Trouble::NotAnswered)
            });
            let person = Person::always(KeepBoth);
            let outcome = go(&disk, request, &person);
            let calls = disk.calls.borrow().len() - begin;
            disk.quiet();
            assert_eq!(person.asked(), 0, "{to} {step}");
            // It is done, or one hears that nobody knows. Then it can have its new place too.
            let there = |path: &str| disk.text(path).as_deref() == Some("text");
            if outcome.done == 1 {
                assert!(there(at) && outcome.left.is_empty(), "{to} {step}");
            } else {
                let silent = [("/home/me/x", trouble(Trouble::NotAnswered))];
                assert_eq!(why(&outcome), silent, "{to} {step}");
                assert!(there("/home/me/x") || there(at), "{to} {step}");
            }
            if calls < step {
                assert_eq!(outcome.done, 1);
                break;
            }
        }
    }
}

#[test]
fn keep_both_counts_up() {
    let disk = Memory::new();
    disk.put("/home/me/x.txt", "text");
    for name in ["x (2).txt", "x (3).txt", "x (4).txt"] {
        let request = copy(&disk, &["/home/me/x.txt"], "/home/me");
        assert_eq!(go(&disk, request, &Person::always(KeepBoth)).done, 1);
        assert_eq!(disk.text(&format!("/home/me/{name}")).unwrap(), "text");
    }
    // Somebody else counts too, and is always faster. The person is asked once all the same.
    disk.folder("/tmp/to");
    disk.put("/tmp/to/x.txt", "theirs");
    let request = copy(&disk, &["/home/me/x.txt"], "/tmp/to");
    disk.before(|disk, call| {
        if let Call::RenameNew(_, to) = call
            && !to.as_str().ends_with("(6).txt")
        {
            disk.put(to.as_str(), "theirs");
        }
        None
    });
    let person = Person::always(KeepBoth);
    assert_eq!((go(&disk, request, &person).done, person.asked()), (1, 1));
    assert_eq!(disk.text("/tmp/to/x (5).txt").unwrap(), "theirs");
    assert_eq!(disk.text("/tmp/to/x (6).txt").unwrap(), "text");
}

#[test]
fn a_name_that_is_always_taken_comes_to_an_end() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    disk.folder("/home/me/to");
    // It cannot be seen, but it is there.
    disk.before(|_, call| matches!(call, Call::RenameNew(..)).then_some(Trouble::Exists));
    for request in [copy, moving] {
        let outcome = quietly(&disk, request(&disk, &["/home/me/x"], "/home/me/to"));
        assert_eq!(why(&outcome), [("/home/me/x", trouble(Trouble::Exists))]);
        assert_eq!(below(&disk, "/home/me/to").len(), 1);
    }
}

#[test]
fn an_answer_for_all_is_asked_once() {
    for answer in [Skip, KeepBoth, Replace] {
        let disk = Memory::new();
        for name in ["a", "b", "c"] {
            disk.put(&format!("/apps/{name}"), "new");
            disk.put(&format!("/home/me/{name}"), "old");
        }
        let person = Person::new(|_| Some((answer, true)));
        let outcome = go(
            &disk,
            copy(&disk, &["/apps/a", "/apps/b", "/apps/c"], "/home/me"),
            &person,
        );
        assert_eq!(person.asked(), 1);
        assert_eq!(outcome.done, if answer == Skip { 0 } else { 3 });
        let new = if answer == Replace { "new" } else { "old" };
        assert_eq!(disk.text("/home/me/c").unwrap(), new);
        // For one is for one.
        let person = Person::always(Skip);
        go(
            &disk,
            copy(&disk, &["/apps/a", "/apps/b"], "/home/me"),
            &person,
        );
        assert_eq!(person.asked(), 2);
    }
}

#[test]
fn replace_for_all_still_asks_where_it_is_not_possible() {
    let disk = Memory::new();
    disk.put("/home/me/a/one", "1");
    disk.put("/home/me/b", "2");
    disk.put("/home/me/c", "3");
    disk.put("/apps/d", "4");
    disk.put("/apps/e", "5");
    for name in ["d", "e"] {
        disk.put(&format!("/home/me/{name}"), "old");
    }
    // The second and the third are the target themselves.
    let items = ["/apps/d", "/home/me/b", "/home/me/c", "/apps/e"];
    let person = Person::new(|clash| Some((if clash.replace { Replace } else { KeepBoth }, true)));
    let outcome = go(&disk, copy(&disk, &items, "/home/me"), &person);
    assert_eq!(outcome.done, 4);
    // Once for each of the two kinds.
    assert_eq!(person.asked(), 2);
    assert_eq!(disk.text("/home/me/b (2)").unwrap(), "2");
    assert_eq!(disk.text("/home/me/c (2)").unwrap(), "3");
    assert_eq!(disk.text("/home/me/d").unwrap(), "4");
    assert_eq!(disk.text("/home/me/e").unwrap(), "5");
}

#[test]
fn an_answer_that_was_not_offered_is_for_nothing() {
    let disk = Memory::new();
    disk.put("/home/me/b", "mine");
    disk.put("/apps/to/b", "old");
    disk.put("/home/me/to/b", "old");
    let person = Person::new(|_| Some((Replace, true)));
    let outcome = go(
        &disk,
        copy(&disk, &["/home/me/b", "/home/me/to/b"], "/apps/to"),
        &person,
    );
    let no = trouble(Trouble::NotPossible);
    assert_eq!(why(&outcome), [("/home/me/b", no), ("/home/me/to/b", no)]);
    assert_eq!(
        (person.asked(), disk.text("/apps/to/b").unwrap()),
        (2, "old".into())
    );
}

#[test]
fn a_part_name_fits_a_name_of_255_bytes() {
    let disk = Memory::new();
    // The numbers are as long as they can be.
    disk.random.set(Some(u64::MAX - 100));
    disk.folder("/tmp/to");
    for name in ["x".repeat(255), "ü".repeat(127) + "x", "日".repeat(85)] {
        assert_eq!(name.len(), 255);
        let path = format!("/home/me/{name}");
        disk.put(&path, &name);
        // Somebody left some of these.
        let request = copy(&disk, &[&path], "/tmp/to");
        assert_eq!(quietly(&disk, request).done, 1);
        assert_eq!(disk.text(&format!("/tmp/to/{name}")).unwrap(), name);
        let outcome = go(
            &disk,
            copy(&disk, &[&path], "/tmp/to"),
            &Person::always(KeepBoth),
        );
        assert_eq!(outcome.done, 1);
    }
    // The name is cut, and no digit of the number.
    let calls = disk.calls.borrow();
    let copies = calls.iter().filter_map(|call| match call {
        Call::CopyFile(_, to) => to.name(),
        _ => None,
    });
    let numbers = (0..6).map(|n| format!(".part-{:016x}", u64::MAX - 100 + n));
    let mut count = 0;
    for (name, number) in copies.zip(numbers) {
        assert!(name.len() <= 255 && name.ends_with(&number), "{name}");
        count += 1;
    }
    assert_eq!(count, 6);
}

#[test]
fn without_random_numbers_nothing_is_begun() {
    let paths = ["/apps/t", "/home/me/x"];
    for request in [copy, moving] {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.put("/home/me/x", "text");
        disk.folder("/home/me/to");
        disk.random.set(None);
        let before = disk.all();
        let outcome = quietly(&disk, request(&disk, &paths, "/home/me/to"));
        let refused = trouble(Trouble::NotPossible);
        assert_eq!(why(&outcome), paths.map(|path| (path, refused)));
        assert_eq!((outcome.done, disk.all()), (0, before));
        assert!(disk.calls.borrow().is_empty());
    }
    // These two make no copy.
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    disk.random.set(None);
    assert_eq!(quietly(&disk, rename(&disk, "/home/me/x", "y")).done, 1);
    assert_eq!(quietly(&disk, new_folder(&disk, "/home/me", "new")).done, 1);
}

#[test]
fn a_copy_without_a_number_is_not_begun_and_the_others_stay() {
    for request in [copy, moving] {
        let disk = Memory::new();
        disk.put("/apps/x", "first");
        disk.put("/apps/y", "second");
        let request = request(&disk, &["/apps/x", "/apps/y"], "/tmp");
        disk.before(|disk, call| {
            if matches!(call, Call::CopyFile(..)) {
                disk.random.set(None);
            }
            None
        });
        let outcome = quietly(&disk, request);
        let refused = trouble(Trouble::NotPossible);
        assert_eq!(
            (outcome.done, why(&outcome)),
            (1, vec![("/apps/y", refused)])
        );
        assert_eq!(disk.text("/tmp/x").unwrap(), "first");
        assert_eq!(disk.text("/apps/y").unwrap(), "second");
        assert_eq!(parts(&disk), Vec::<String>::new());
    }
}

#[test]
fn no_two_copies_ever_have_the_same_name_for_the_time_being() {
    let disk = Memory::new();
    disk.put("/apps/a/x", "text 1");
    disk.put("/apps/b/x", "text 2");
    let paths = ["/apps/a/x", "/apps/b/x"];
    for _ in 0..3 {
        let request = copy(&disk, &paths, "/tmp");
        assert_eq!(go(&disk, request, &Person::always(KeepBoth)).done, 2);
    }
    let calls = disk.calls.borrow();
    let names = calls.iter().filter_map(|call| match call {
        Call::CopyFile(_, to) => Some(to.as_str()),
        _ => None,
    });
    let names: Vec<_> = names.collect();
    let different: BTreeSet<_> = names.iter().collect();
    assert_eq!((names.len(), different.len()), (6, 6));
}

#[test]
fn a_copy_that_somebody_left_is_not_touched() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    disk.put("/tmp/.x.part-1", "left by a crash");
    disk.put("/tmp/.x.part-2/y", "a folder");
    assert_eq!(quietly(&disk, copy(&disk, &["/home/me/x"], "/tmp")).done, 1);
    assert_eq!(disk.text("/tmp/x").unwrap(), "text");
    assert_eq!(disk.text("/tmp/.x.part-1").unwrap(), "left by a crash");
    assert_eq!(disk.text("/tmp/.x.part-2/y").unwrap(), "a folder");
}

#[test]
fn what_somebody_put_into_an_unfinished_copy_is_not_taken_away() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    let request = copy(&disk, &["/home/me/t"], "/tmp");
    disk.before(|disk, call| {
        if matches!(call, Call::RenameNew(..)) {
            disk.put("/tmp/.t.part-1/b/theirs", "theirs");
            disk.take("/tmp/.t.part-1/z.txt");
            disk.put("/tmp/.t.part-1/z.txt", "theirs too");
            return Some(Trouble::NotAllowed);
        }
        None
    });
    assert_eq!(quietly(&disk, request).done, 0);
    let left = below(&disk, "/tmp/.t.part-1");
    assert_eq!(left.len(), 4, "{left:?}");
    assert_eq!(left["b/theirs"], "theirs");
    assert_eq!(left["z.txt"], "theirs too");
}

#[test]
fn two_names_that_differ_in_case_are_two_files() {
    let disk = Memory::new();
    // The second pair is one letter, and a letter with a mark.
    for (a, b) in [("Report", "report"), ("\u{e9}", "e\u{301}")] {
        disk.put(&format!("/home/me/{a}"), a);
        disk.put(&format!("/home/me/to/{b}"), b);
        disk.put("/home/me/third", "third");
        // No clash, and nobody is asked.
        let request = moving(&disk, &[&format!("/home/me/{a}")], "/home/me/to");
        assert_eq!(quietly(&disk, request).done, 1);
        assert_eq!(disk.text(&format!("/home/me/to/{a}")).unwrap(), a);
        assert_eq!(disk.text(&format!("/home/me/to/{b}")).unwrap(), b);
        disk.take(&format!("/home/me/to/{a}"));
        assert_eq!(
            quietly(&disk, rename(&disk, &format!("/home/me/to/{b}"), a)).done,
            1
        );
        assert_eq!(disk.text(&format!("/home/me/to/{a}")).unwrap(), b);
    }
}

#[test]
fn a_reserved_name_is_told_before_it_is_tried() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    disk.put("/apps/.versions/x", "text");
    for request in [
        new_folder(&disk, "/home/me", ".versions"),
        rename(&disk, "/home/me/x", ".versions"),
        copy(&disk, &["/apps/.versions"], "/home/me"),
        moving(&disk, &["/apps/.versions"], "/home/me"),
    ] {
        let outcome = quietly(&disk, request);
        assert_eq!(outcome.left[0].1, Why::Bad(Bad::Reserved));
    }
    for (name, bad) in [("", Bad::Empty), ("..", Bad::Dots), ("a/b", Bad::Slash)] {
        let outcome = quietly(&disk, rename(&disk, "/home/me/x", name));
        assert_eq!(why(&outcome), [("/home/me/x", Why::Bad(bad))]);
    }
    assert!(
        disk.calls
            .borrow()
            .iter()
            .all(|call| matches!(call, Call::Look(_)))
    );
}

#[test]
fn a_link_is_never_followed() {
    for request in [copy, moving] {
        let disk = Memory::new();
        tree(&disk, "/home/me/t");
        disk.link("/apps/f/to-a-folder", "/home/me/t");
        disk.link("/apps/f/to-a-file", "/home/me/t/a.txt");
        disk.link("/apps/alone", "/home/me/t");
        disk.put("/apps/f/file", "file");
        let before = below(&disk, "/home/me/t");
        let outcome = quietly(&disk, request(&disk, &["/apps/f"], "/tmp"));
        assert_eq!((outcome.done, outcome.left), (1, vec![]));
        assert_eq!(below(&disk, "/home/me/t"), before);
        assert_eq!(disk.text("/tmp/f/to-a-folder").unwrap(), "-> /home/me/t");
        assert_eq!(
            disk.text("/tmp/f/to-a-file").unwrap(),
            "-> /home/me/t/a.txt"
        );
        assert_eq!(disk.meta("/tmp/f/to-a-folder").unwrap().0, Kind::Link);
        // Nothing makes a link alone safe, so its source stays.
        let outcome = quietly(&disk, request(&disk, &["/apps/alone"], "/tmp"));
        assert_eq!(disk.text("/tmp/alone").unwrap(), "-> /home/me/t");
        assert!(disk.meta("/apps/alone").is_some());
        assert_eq!(below(&disk, "/home/me/t"), before);
        assert_eq!(outcome.done + outcome.left.len(), 1);
    }
}

#[test]
fn a_file_that_cannot_be_read_is_in_the_report() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    disk.put("/home/me/x", "text");
    let request = copy(&disk, &["/home/me/t", "/home/me/x"], "/tmp");
    disk.set_mode("/home/me/x", 0);
    disk.set_mode("/home/me/t/b/c.txt", 0);
    let outcome = quietly(&disk, request);
    let refused = trouble(Trouble::NotAllowed);
    assert_eq!(
        why(&outcome),
        [("/home/me/t/b/c.txt", refused), ("/home/me/x", refused)]
    );
    assert_eq!(outcome.done, 0);
    assert_eq!(below(&disk, "/tmp/t").len(), 8);
    assert_eq!(disk.meta("/tmp/x"), None);
    // A folder that says nothing about what is in it is not copied as an empty one.
    disk.put("/home/me/secret/file", "text");
    disk.set_mode("/home/me/secret", 0o300);
    let outcome = quietly(&disk, copy(&disk, &["/home/me/secret"], "/tmp"));
    assert_eq!(why(&outcome), [("/home/me/secret", refused)]);
    assert_eq!(disk.meta("/tmp/secret"), None);
    assert_eq!(parts(&disk), Vec::<String>::new());
}

#[test]
fn a_file_that_changes_while_it_is_copied_is_in_the_report() {
    // Without another file nothing can make safe that the half one is gone, so there is no copy.
    for other in [true, false] {
        let disk = Memory::new();
        disk.put("/home/me/t/log", "0123456789");
        if other {
            disk.put("/home/me/t/other", "text");
        }
        let request = copy(&disk, &["/home/me/t"], "/tmp");
        let log = |call: &Call| matches!(call, Call::Piece(at) if at.as_str().ends_with("/log"));
        once(&disk, log, |disk| disk.put("/home/me/t/log", "0"));
        let outcome = quietly(&disk, request);
        let told = ["/home/me/t", "/home/me/t/log"].map(|at| (at, Why::Changed));
        assert_eq!(why(&outcome), told[usize::from(other)..]);
        assert_eq!(disk.meta("/tmp/t").is_some(), other);
        assert_eq!(disk.meta("/tmp/t/log"), None);
        assert_eq!(parts(&disk), Vec::<String>::new());
    }
}

/// Runs `request` and cancels it before the step for which `when` holds.
fn cancelled(
    disk: &Memory,
    request: Request,
    when: impl Fn(&Memory, &Call) -> bool + 'static,
) -> Outcome {
    let cancel = Rc::new(AtomicBool::new(false));
    let set = cancel.clone();
    disk.before(move |disk, call| {
        if when(disk, call) {
            set.store(true, Ordering::Relaxed);
        }
        None
    });
    run(disk, request, &Person::nobody(), &cancel, &mut |_| {})
}

#[test]
fn a_cancelled_move_says_what_went() {
    // Files on one volume: the first two went.
    let disk = Memory::new();
    for name in ["a", "b", "c", "d"] {
        disk.put(&format!("/home/me/{name}"), name);
    }
    disk.folder("/home/me/to");
    let items = ["/home/me/a", "/home/me/b", "/home/me/c", "/home/me/d"];
    let outcome = cancelled(
        &disk,
        moving(&disk, &items, "/home/me/to"),
        |_, call| matches!(call, Call::RenameNew(from, _) if from.as_str() == "/home/me/b"),
    );
    let no = trouble(Trouble::Cancelled);
    assert_eq!((outcome.done, outcome.cancelled), (2, true));
    assert_eq!(why(&outcome), [("/home/me/c", no), ("/home/me/d", no)]);
    assert!(disk.meta("/home/me/to/b").is_some() && disk.meta("/home/me/c").is_some());

    // A folder on its way to another volume: at each step it is whole in one of the two places,
    // and nothing is left of the copy.
    for step in 1.. {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.put("/apps/x", "x");
        disk.folder("/tmp/to");
        let before = disk.all();
        let request = moving(&disk, &["/apps/t", "/apps/x"], "/tmp/to");
        let outcome = cancelled(&disk, request, move |disk, _| {
            disk.calls.borrow().len() == step
        });
        if disk.calls.borrow().len() < step {
            break;
        }
        let there = |at: &str| disk.meta(at).is_some();
        match outcome.done {
            0 => {
                assert_eq!(why(&outcome), [("/apps/t", no), ("/apps/x", no)]);
                assert_eq!(disk.all(), before);
            }
            1 => {
                assert_eq!(why(&outcome), [("/apps/x", no)]);
                assert_eq!(below(&disk, "/tmp/to/t").len(), 9);
                assert!(!there("/apps/t") && there("/apps/x") && !there("/tmp/to/x"));
            }
            _ => assert_eq!(outcome.left, []),
        }
        assert_eq!(outcome.cancelled, outcome.done < 2);
        assert_eq!(parts(&disk), Vec::<String>::new());
    }
}

#[test]
fn a_question_can_be_cancelled() {
    for request in [copy, moving] {
        let disk = Memory::new();
        disk.put("/home/me/x", "mine");
        disk.put("/home/me/y", "mine");
        disk.put("/home/me/to/x", "theirs");
        let before = disk.all();
        let request = request(&disk, &["/home/me/x", "/home/me/y"], "/home/me/to");
        let outcome = go(&disk, request.clone(), &Person::new(|_| None));
        assert_eq!(
            (outcome.done, outcome.left.len(), outcome.cancelled),
            (0, 2, true)
        );
        assert_eq!(disk.all(), before);
        // While it was open, though an answer came.
        let cancel = AtomicBool::new(false);
        let person = Person::new(|_| {
            cancel.store(true, Ordering::Relaxed);
            Some((KeepBoth, false))
        });
        let outcome = run(&disk, request, &person, &cancel, &mut |_| {});
        assert!(outcome.cancelled);
        assert_eq!(disk.all(), before);
    }
}

#[test]
fn the_home_and_what_holds_it_stay() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    let home = disk.item("/home/me");
    for request in [
        Request::Rename {
            item: home.clone(),
            name: "you".into(),
        },
        Request::Move {
            items: vec![home],
            to: disk.item("/tmp"),
        },
    ] {
        let outcome = quietly(&disk, request);
        assert_eq!(why(&outcome), [("/home/me", Why::Protected)]);
    }
    // To copy it is no change, and it is a good place for something new.
    assert_eq!(quietly(&disk, copy(&disk, &["/home/me"], "/tmp")).done, 1);
    assert_eq!(quietly(&disk, new_folder(&disk, "/home/me", "new")).done, 1);
}

#[test]
fn without_a_trash_what_leaves_the_home_stays_there_too() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    let before = below(&disk, "/home/me/t");
    disk.put(TRASH, "no folder");
    let outcome = quietly(&disk, moving(&disk, &["/home/me/t"], "/tmp"));
    assert_eq!(
        why(&outcome),
        [("/home/me/t", trouble(Trouble::NotPossible))]
    );
    assert_eq!(below(&disk, "/home/me/t"), before);
    assert_eq!(below(&disk, "/tmp/t"), before);
}

#[test]
fn what_cannot_be_told_apart_is_not_touched() {
    let disk = Memory::new();
    disk.put("/tmp/x", "text");
    let mut nobody = disk.item("/tmp/x");
    nobody.id = Identity {
        service: 0,
        file: 0,
    };
    let to = disk.item("/tmp");
    let none = Item {
        place: place("/home"),
        id: nobody.id,
    };
    for request in [
        Request::Rename {
            item: nobody.clone(),
            name: "y".into(),
        },
        Request::Move {
            items: vec![nobody],
            to: to.clone(),
        },
        Request::Copy {
            items: vec![none],
            to,
        },
    ] {
        let outcome = quietly(&disk, request);
        assert_eq!(outcome.left[0].1, trouble(Trouble::NotPossible));
    }
    assert_eq!(disk.all().len(), 4);
}

#[test]
fn another_volume_in_a_folder_does_not_move_with_it() {
    // A folder of the second volume shows the third one.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.folder("/apps/t/mount");
    disk.put("/tmp/m/file", "on the third volume");
    *disk.alias.borrow_mut() = Some((place("/apps/t/mount"), place("/tmp/m")));
    disk.folder("/home/me/to");
    let before = disk.all();
    let outcome = quietly(&disk, moving(&disk, &["/apps/t"], "/home/me/to"));
    assert_eq!(
        why(&outcome),
        [("/apps/t/mount", trouble(Trouble::NotPossible))]
    );
    for (path, text) in before {
        assert_eq!(disk.all().get(&path), Some(&text));
    }
    // A copy takes along what one sees.
    let person = Person::always(KeepBoth);
    assert_eq!(
        go(&disk, copy(&disk, &["/apps/t"], "/home/me/to"), &person).done,
        1
    );
    assert_eq!(
        disk.text("/home/me/to/t (2)/mount/file").unwrap(),
        "on the third volume"
    );
}

#[test]
fn a_silent_service_is_not_waited_for_at_each_file() {
    let disk = Memory::new();
    for n in 0..50 {
        disk.put(&format!("/apps/t/{n}"), "text");
    }
    let request = copy(&disk, &["/apps/t"], "/tmp");
    // It stops when the copy is to get its name, and then nothing can be taken back.
    let mut silent = false;
    let asked = Rc::new(RefCell::new(0));
    let count = asked.clone();
    disk.before(move |_, call| {
        silent |= matches!(call, Call::RenameNew(..));
        *count.borrow_mut() += usize::from(silent);
        silent.then_some(Trouble::NotAnswered)
    });
    assert_eq!(quietly(&disk, request).done, 0);
    // The name, whether it has it, whether it can be taken away, and whether it is still there.
    assert_eq!(*asked.borrow(), 4);
}

#[test]
fn the_progress_goes_up_to_all_of_it() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.put("/apps/x", "12345");
    let size: usize = disk.all().values().map(String::len).sum();
    let request = copy(&disk, &["/apps/t", "/apps/x"], "/tmp");
    let mut told: Vec<Progress> = Vec::new();
    let cancel = AtomicBool::new(false);
    run(&disk, request, &Person::nobody(), &cancel, &mut |now| {
        told.push(now)
    });
    assert!(
        told.windows(2)
            .all(|two| two[0].bytes <= two[1].bytes && two[0].done <= two[1].done)
    );
    let last = Progress {
        done: 2,
        items: 2,
        bytes: size as u64,
    };
    assert_eq!(told.last(), Some(&last));
    assert!(told.len() > 8);
}

#[test]
fn a_path_that_gets_too_long_is_in_the_report() {
    let disk = Memory::new();
    let name = "n".repeat(203);
    let deep = format!("/apps/t/{name}/{name}/{name}/{name}");
    disk.put(&deep, "deep");
    let to = format!("/tmp/{name}");
    disk.folder(&to);
    let outcome = quietly(&disk, moving(&disk, &["/apps/t"], &to));
    assert_eq!(why(&outcome), [(&*deep, Why::Bad(Bad::TooLong))]);
    assert_eq!(disk.text(&deep).unwrap(), "deep");
    let copied = below(&disk, &to);
    assert_eq!(copied.len(), 5, "{copied:?}");
}

#[test]
fn a_real_folder_is_copied_and_moved() {
    use crate::disk::Volumes;
    use std::fs;
    let name = format!("sumi-files-work-{}", std::process::id());
    let temp = fs::canonicalize(std::env::temp_dir()).unwrap().join(name);
    fs::create_dir_all(temp.join("from/b/deep")).unwrap();
    fs::create_dir(temp.join("to")).unwrap();
    // More than one piece.
    let long: Vec<u8> = (0..100_000_u32).map(|n| n as u8).collect();
    fs::write(temp.join("from/b/deep/long"), &long).unwrap();
    std::os::unix::fs::symlink("nowhere", temp.join("from/link")).unwrap();
    let disk = Volumes::new(place(temp.to_str().unwrap()));
    let item = |path: &str| {
        let place = place(temp.join(path).to_str().unwrap());
        let (_, meta) = disk.look(&place).unwrap();
        Item { place, id: meta.id }
    };
    let go = |request| {
        let person = Person::always(KeepBoth);
        run(
            &disk,
            request,
            &person,
            &AtomicBool::new(false),
            &mut |_| {},
        )
    };
    let (items, to) = (vec![item("from")], item("to"));
    let outcome = go(Request::Copy {
        items: items.clone(),
        to: to.clone(),
    });
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    let outcome = go(Request::Move { items, to });
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    for copy in ["to/from", "to/from (2)"] {
        assert_eq!(fs::read(temp.join(copy).join("b/deep/long")).unwrap(), long);
        assert!(temp.join(copy).join("link").is_symlink());
    }
    assert!(!temp.join("from").exists());
    assert_eq!(fs::read_dir(temp.join("to")).unwrap().count(), 2);
    fs::remove_dir_all(temp).unwrap();
}

/// Lets something happen as soon as all of `/apps/t` is in `/tmp/to/.t.part-1`.
fn after_the_copy(disk: &Memory, does: impl FnOnce(&Memory) + 'static) {
    let end = Call::Set(place("/tmp/to/.t.part-1"));
    once(disk, move |call| *call == end, does);
}

#[test]
fn a_source_that_changed_during_the_copy_stays_whole() {
    const D: &str = "/apps/t/b/deep/d.txt";
    let changes: [(Does, &str); 5] = [
        (|disk| disk.put(D, "new"), D),
        // Another file with the same size and time.
        (
            |disk| {
                let (_, meta) = disk.meta(D).unwrap();
                let text = disk.text(D).unwrap();
                disk.take(D);
                disk.put(D, &text);
                disk.set(&place(D), None, Some(meta.mtime_ns)).unwrap();
            },
            D,
        ),
        // Another size with the same time.
        (
            |disk| {
                let (_, meta) = disk.meta(D).unwrap();
                disk.put(D, "new");
                disk.set(&place(D), None, Some(meta.mtime_ns)).unwrap();
            },
            D,
        ),
        (
            |disk| {
                disk.take(D);
                disk.folder(D);
            },
            D,
        ),
        (
            |disk| disk.put("/apps/t/b/deep/new", "new"),
            "/apps/t/b/deep/new",
        ),
    ];
    for (change, at) in changes {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.folder("/tmp/to");
        let request = moving(&disk, &["/apps/t"], "/tmp/to");
        after_the_copy(&disk, change);
        let outcome = quietly(&disk, request);
        assert_eq!(why(&outcome), [(at, Why::Changed)]);
        let removal = |call: &Call| matches!(call, Call::RemoveFile(_) | Call::RemoveFolder(_));
        assert!(!disk.calls.borrow().iter().any(removal));
        assert_eq!(below(&disk, "/tmp/to/t").len(), 9);
    }
}

#[test]
fn a_cancel_between_the_copy_and_its_name_takes_the_copy_away() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.folder("/tmp/to");
    let before = disk.all();
    let request = moving(&disk, &["/apps/t"], "/tmp/to");
    let cancel = Rc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    after_the_copy(&disk, move |_| stop.store(true, Ordering::Relaxed));
    let person = Person::nobody();
    let outcome = run(&disk, request, &person, &cancel, &mut |_| {});
    assert!(outcome.cancelled);
    assert_eq!(why(&outcome), [("/apps/t", CANCELLED)]);
    assert_eq!(disk.all(), before);
}

#[test]
fn a_cancel_is_heard_among_folders_without_files() {
    let disk = Memory::new();
    for n in 0..20 {
        disk.folder(&format!("/apps/t/{n}"));
    }
    let request = copy(&disk, &["/apps/t"], "/tmp");
    let cancel = Rc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let made = |call: &Call| matches!(call, Call::MakeFolder(_));
    once(&disk, made, move |_| stop.store(true, Ordering::Relaxed));
    let person = Person::nobody();
    run(&disk, request, &person, &cancel, &mut |_| {});
    assert_eq!(
        disk.calls.borrow().iter().filter(|call| made(call)).count(),
        1
    );
}

#[test]
fn a_cancel_is_a_cancel_whatever_else_happens() {
    // The target folder is swapped just then.
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    disk.folder("/tmp/to");
    let request = copy(&disk, &["/apps/x"], "/tmp/to");
    let cancel = Rc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let piece = |call: &Call| matches!(call, Call::Piece(_));
    once(&disk, piece, move |disk| {
        disk.rename("/tmp/to", "/tmp/old");
        disk.folder("/tmp/to");
        stop.store(true, Ordering::Relaxed);
    });
    let person = Person::nobody();
    let outcome = run(&disk, request, &person, &cancel, &mut |_| {});
    assert_eq!(why(&outcome), [("/apps/x", CANCELLED)]);
    assert!(outcome.cancelled);
}

#[test]
fn a_target_folder_that_goes_with_the_copy_is_told_as_changed() {
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    disk.folder("/tmp/to");
    let request = copy(&disk, &["/apps/x"], "/tmp/to");
    let part = Call::Look(place("/tmp/to/.x.part-1"));
    once(
        &disk,
        move |call| *call == part,
        |disk| {
            disk.rename("/tmp/to", "/tmp/old");
            disk.folder("/tmp/to");
        },
    );
    assert_eq!(why(&quietly(&disk, request)), [("/apps/x", Why::Changed)]);
}

#[test]
fn nobody_is_asked_about_another_folder_and_nothing_is_made_in_it() {
    let swap = |disk: &Memory| {
        disk.rename("/tmp/to", "/tmp/old");
        disk.put("/tmp/to/x", "not to be asked about");
    };
    for request in [copy, moving] {
        let ready = || {
            let disk = Rc::new(Memory::new());
            disk.put("/apps/x", "text");
            disk.put("/tmp/to/x", "there");
            disk
        };
        let disk = ready();
        let request_ = request(&disk, &["/apps/x"], "/tmp/to");
        swap(&disk);
        assert_eq!(why(&quietly(&disk, request_)), [("/apps/x", Why::Changed)]);
        // While the question is open.
        let disk = ready();
        let request_ = request(&disk, &["/apps/x"], "/tmp/to");
        let person = Person::new(|_| {
            swap(&disk);
            Some((KeepBoth, true))
        });
        let outcome = go(&disk, request_, &person);
        assert_eq!(why(&outcome), [("/apps/x", Why::Changed)]);
        let copied = |call: &Call| matches!(call, Call::CopyFile(..));
        assert!(!disk.calls.borrow().iter().any(copied));
    }
}

#[test]
fn a_file_is_no_folder_to_put_something_into() {
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    disk.put("/tmp/file", "text");
    let no = trouble(Trouble::NotPossible);
    for request in [copy, moving] {
        let outcome = quietly(&disk, request(&disk, &["/apps/x"], "/tmp/file"));
        assert_eq!(why(&outcome), [("/apps/x", no)]);
    }
    let outcome = quietly(&disk, new_folder(&disk, "/tmp/file", "new"));
    assert_eq!(why(&outcome), [("/tmp/file", no)]);
}

#[test]
fn a_folder_that_one_can_only_go_through_is_no_obstacle() {
    let disk = Memory::new();
    disk.put("/apps/t/file", "text");
    disk.folder("/tmp/closed/to");
    let request = copy(&disk, &["/apps/t"], "/tmp/closed/to");
    let closed = place("/tmp/closed");
    disk.before(move |_, call| {
        (*call == Call::Look(closed.clone())).then_some(Trouble::NotAllowed)
    });
    assert_eq!(quietly(&disk, request).done, 1);
    // Nor does it hide what is above it.
    let request = copy(&disk, &["/tmp"], "/tmp/closed/to");
    assert_eq!(why(&quietly(&disk, request)), [("/tmp", Why::IntoItself)]);
}

#[test]
fn what_a_service_puts_in_the_place_of_the_copy_is_not_taken_for_it() {
    // The target folder shows another volume from one moment to the next.
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    disk.folder("/home/me/to");
    disk.put("/tmp/m/.x.part-1", "mine");
    let request = copy(&disk, &["/apps/x"], "/home/me/to");
    let part = Call::Look(place("/home/me/to/.x.part-1"));
    once(
        &disk,
        move |call| *call == part,
        |disk| {
            *disk.alias.borrow_mut() = Some((place("/home/me/to"), place("/tmp/m")));
        },
    );
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/x", trouble(Trouble::NotPossible))]);
    assert_eq!(disk.text("/tmp/m/.x.part-1").unwrap(), "mine");
}

#[test]
fn a_folder_that_tells_nothing_of_itself_is_left_out() {
    let disk = Memory::new();
    disk.put("/apps/t/file", "text");
    disk.folder("/apps/t/mounts");
    *disk.alias.borrow_mut() = Some((place("/apps/t/mounts"), place("/home")));
    let outcome = quietly(&disk, copy(&disk, &["/apps/t"], "/tmp"));
    let no = trouble(Trouble::NotPossible);
    assert_eq!(why(&outcome), [("/apps/t/mounts", no)]);
    assert_eq!(below(&disk, "/tmp/t").len(), 2);
}

#[test]
fn the_home_is_never_replaced() {
    let disk = Memory::with_home("/home/me/users/me");
    disk.put("/home/me/users/me/file", "text");
    disk.put("/apps/users", "text");
    disk.put("/apps/me", "text");
    for (item, to) in [("/apps/users", "/home/me"), ("/apps/me", "/home/me/users")] {
        let person = Person::always(Skip);
        go(&disk, copy(&disk, &[item], to), &person);
        assert!(!person.asked.borrow()[0].replace, "{item}");
    }
}

#[test]
fn replace_for_all_is_asked_again_too_if_the_target_changed() {
    let disk = Rc::new(Memory::new());
    disk.put("/apps/x", "mine");
    disk.put("/home/me/x", "theirs");
    let mut first = true;
    let person = Person::new(|_| {
        if std::mem::take(&mut first) {
            disk.put("/home/me/x", "THEIRS");
            return Some((Replace, true));
        }
        Some((Skip, false))
    });
    let outcome = go(&disk, copy(&disk, &["/apps/x"], "/home/me"), &person);
    assert_eq!(why(&outcome), [("/apps/x", Why::Skipped)]);
    assert_eq!(disk.text("/home/me/x").unwrap(), "THEIRS");
}

#[test]
fn a_name_that_is_taken_but_not_seen_is_not_tried_again() {
    let disk = Memory::new();
    disk.put("/apps/x", "mine");
    disk.put("/tmp/x", "theirs");
    let hidden = place("/tmp/x (2)");
    disk.before(move |_, call| {
        matches!(call, Call::RenameNew(_, to) if *to == hidden).then_some(Trouble::Exists)
    });
    let person = Person::always(KeepBoth);
    assert_eq!(
        go(&disk, copy(&disk, &["/apps/x"], "/tmp"), &person).done,
        1
    );
    assert_eq!(disk.text("/tmp/x (3)").unwrap(), "mine");
}

#[test]
fn nothing_goes_to_the_trash_for_a_source_that_is_another_one() {
    let disk = Rc::new(Memory::new());
    disk.put("/home/me/x", "mine");
    disk.put("/home/me/to/x", "theirs");
    let request = moving(&disk, &["/home/me/x"], "/home/me/to");
    let person = Person::new(|_| {
        disk.take("/home/me/x");
        disk.put("/home/me/x", "another");
        Some((Replace, false))
    });
    let outcome = go(&disk, request, &person);
    assert_eq!(why(&outcome), [("/home/me/x", Why::Changed)]);
    let renamed = |call: &Call| matches!(call, Call::RenameNew(..));
    assert!(!disk.calls.borrow().iter().any(renamed));
}

#[test]
fn another_file_in_the_place_of_the_source_does_not_go_to_the_trash() {
    let disk = Memory::new();
    disk.put("/home/me/x", "mine");
    let request = moving(&disk, &["/home/me/x"], "/tmp");
    let sync = |call: &Call| matches!(call, Call::Sync(_));
    once(&disk, sync, |disk| {
        disk.take("/home/me/x");
        disk.put("/home/me/x", "another");
    });
    assert_eq!(
        why(&quietly(&disk, request)),
        [("/home/me/x", Why::Changed)]
    );
    assert_eq!(disk.text("/home/me/x").unwrap(), "another");
    assert_eq!(disk.text("/tmp/x").unwrap(), "mine");
}

#[test]
fn folders_whose_copy_went_again_stay() {
    let disk = Memory::new();
    disk.folder("/apps/t/a");
    disk.folder("/apps/t/b");
    let request = moving(&disk, &["/apps/t"], "/tmp");
    disk.before(|disk, _| {
        if disk.meta("/tmp/t").is_some() {
            disk.take("/tmp/t");
        }
        None
    });
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t", Why::Lost)]);
    assert_eq!(below(&disk, "/apps/t").len(), 3);
}

#[test]
fn a_source_that_somebody_else_removes_too_is_gone_and_that_is_all() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.folder("/tmp/to");
    let request = moving(&disk, &["/apps/t"], "/tmp/to");
    // After the last look at all of it.
    let removal = |call: &Call| matches!(call, Call::RemoveFile(_));
    once(&disk, removal, |disk| disk.take("/apps/t/b/c.txt"));
    let outcome = quietly(&disk, request);
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(disk.meta("/apps/t"), None);
}

#[test]
fn after_a_removal_without_an_answer_nothing_more_is_removed() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.folder("/tmp/to");
    let request = moving(&disk, &["/apps/t"], "/tmp/to");
    let removal = |call: &Call| matches!(call, Call::RemoveFile(_) | Call::RemoveFolder(_));
    disk.before(move |_, call| removal(call).then_some(Trouble::NotAnswered));
    let outcome = quietly(&disk, request);
    assert_eq!((outcome.done, outcome.left.len()), (0, 1));
    assert_eq!(
        disk.calls
            .borrow()
            .iter()
            .filter(|call| removal(call))
            .count(),
        1
    );
}

#[test]
fn the_example_in_the_documentation_is_so() {
    // docs/internals/files/changing-files.md
    let disk = Memory::new();
    disk.put("/apps/trip/a.txt", "a");
    disk.put("/apps/trip/b/c.txt", "c");
    let request = moving(&disk, &["/apps/trip"], "/home/me");
    let removal = |call: &Call| matches!(call, Call::RemoveFile(_));
    once(&disk, removal, |disk| {
        disk.put("/apps/trip/b/c.txt", "newer")
    });
    let outcome = quietly(&disk, request);
    let calls = disk.calls.borrow();
    let changes = calls.iter().filter_map(|call| match call {
        Call::MakeFolder(at) => Some(format!("folder {}", at.as_str())),
        Call::CopyFile(_, to) => Some(format!("copy {}", to.as_str())),
        Call::Set(at) => Some(format!("set {}", at.as_str())),
        Call::RenameNew(_, to) => Some(format!("name {}", to.as_str())),
        Call::Sync(at) => Some(format!("sync {}", at.as_str())),
        Call::RemoveFile(at) | Call::RemoveFolder(at) => Some(format!("remove {}", at.as_str())),
        _ => None,
    });
    let changes: Vec<_> = changes.collect();
    assert_eq!(
        changes,
        [
            "folder /home/me/.trip.part-1",
            "copy /home/me/.trip.part-1/a.txt",
            "set /home/me/.trip.part-1/a.txt",
            "folder /home/me/.trip.part-1/b",
            "copy /home/me/.trip.part-1/b/c.txt",
            "set /home/me/.trip.part-1/b/c.txt",
            "set /home/me/.trip.part-1/b",
            "set /home/me/.trip.part-1",
            "sync /home/me/.trip.part-1/a.txt",
            "name /home/me/trip",
            "sync /home/me/trip/a.txt",
            "remove /apps/trip/a.txt",
        ]
    );
    assert_eq!(outcome.done, 0);
    assert_eq!(why(&outcome), [("/apps/trip/b/c.txt", Why::Changed)]);
    assert_eq!(disk.text("/home/me/trip/b/c.txt").unwrap(), "c");
    assert_eq!(disk.text("/apps/trip/b/c.txt").unwrap(), "newer");
}
