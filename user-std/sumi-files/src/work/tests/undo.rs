//! Undo: it takes back what was done, and leaves what changed since.
use super::*;
use crate::{
    disk::memory::{HOME, TMP},
    work::{
        trash::TrashId,
        undo::{ROOM, STEPS, Steps, has_room, size},
    },
};

type Prepare = fn(&Memory) -> Request;
type DoesAt = fn(&Memory, &str);

fn undone(disk: &Memory, step: &Option<Step>) -> Outcome {
    let step = step.clone().expect("a step");
    quietly(disk, Request::Undo { step })
}

/// Everything but the Trash, which can stay when it is empty.
fn outside(disk: &Memory) -> BTreeMap<String, String> {
    let mut all = disk.all();
    all.retain(|path, _| !path.starts_with(TRASH));
    all
}

fn texts_in_trash(disk: &Memory) -> Vec<String> {
    let all = below(disk, TRASH).into_iter();
    let things = all
        .filter(|(path, _)| !path.is_empty() && !path.ends_with('/') && !path.ends_with(".from"));
    things.map(|(_, text)| text).collect()
}

#[test]
fn undo_brings_everything_back() {
    let requests: [(What, Prepare); 7] = [
        (What::NewFolder, |disk| new_folder(disk, HOME, "new")),
        (What::Rename, |disk| rename(disk, "/home/me/a/t", "u")),
        (What::Copy, |disk| {
            copy(disk, &["/home/me/a/t", "/home/me/a/x"], "/home/me/to")
        }),
        (What::Copy, |disk| copy(disk, &["/apps/p"], "/home/me/to")),
        (What::Move, |disk| {
            moving(disk, &["/home/me/a/x", "/home/me/a/t"], "/home/me/to")
        }),
        // A folder after something that was in it.
        (What::Move, |disk| {
            moving(disk, &["/home/me/a/t/b", "/home/me/a/t"], "/home/me/to")
        }),
        (What::Trash, |disk| {
            to_trash(
                disk,
                &["/home/me/a/t/a.txt", "/home/me/a/t", "/home/me/a/x"],
            )
        }),
    ];
    for (what, request) in requests {
        let disk = Memory::new();
        tree(&disk, "/home/me/a/t");
        disk.put("/home/me/a/x", "x");
        disk.put("/apps/p", "p");
        disk.folder("/home/me/to");
        let before = outside(&disk);
        let outcome = quietly(&disk, request(&disk));
        assert_eq!(outcome.left, []);
        assert_ne!(outside(&disk), before);
        let step = outcome.step.as_ref().unwrap();
        assert_eq!((step.what, step.done.len()), (what, outcome.done));
        let back = undone(&disk, &outcome.step);
        assert_eq!(
            (back.done, back.left),
            (step.done.len(), vec![]),
            "{what:?}"
        );
        assert_eq!((back.step, back.elsewhere), (None, vec![]), "{what:?}");
        assert_eq!(outside(&disk), before, "{what:?}");
        // A second time there is nothing to take back, and nothing changes.
        let again = undone(&disk, &outcome.step);
        assert_eq!((again.done, outside(&disk)), (0, before), "{what:?}");
    }
}

#[test]
fn undo_of_a_copy_goes_to_the_trash() {
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    let outcome = quietly(&disk, copy(&disk, &["/apps/x"], HOME));
    assert_eq!(undone(&disk, &outcome.step).done, 1);
    assert_eq!(disk.meta("/home/me/x"), None);
    assert_eq!(disk.text(&held_at(&disk, "x")).unwrap(), "text");
    assert_eq!(disk.text("/apps/x").unwrap(), "text");
}

#[test]
fn a_copy_that_is_written_at_the_last_moment_is_not_undone() {
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    let step = quietly(&disk, copy(&disk, &["/apps/x"], HOME)).step;
    let into_trash = |call: &Call| matches!(call, Call::RenameNew(_, to) if place(TRASH).holds(to));
    once(&disk, into_trash, |disk| {
        disk.put("/home/me/x", "written since");
    });
    let back = undone(&disk, &step);
    assert_eq!(
        (back.done, why(&back)),
        (0, vec![("/home/me/x", Why::Changed)])
    );
    assert_eq!(disk.text("/home/me/x").unwrap(), "written since");
    assert_eq!(texts_in_trash(&disk), Vec::<String>::new());
}

#[test]
fn an_undo_without_an_answer_does_not_blame_the_copy() {
    for step in 1.. {
        let disk = Memory::new();
        disk.put("/apps/x", "text");
        let made = quietly(&disk, copy(&disk, &["/apps/x"], HOME)).step;
        let begin = disk.calls.borrow().len();
        disk.before(move |disk, _| {
            (disk.calls.borrow().len() == begin + step).then_some(Trouble::NotAnswered)
        });
        let back = quietly(
            &disk,
            Request::Undo {
                step: made.unwrap(),
            },
        );
        let calls = disk.calls.borrow().len() - begin;
        disk.quiet();
        if calls < step {
            break;
        }
        for (_, why) in &back.left {
            assert_eq!(*why, trouble(Trouble::NotAnswered), "{step}");
        }
        let there = disk.text("/home/me/x").is_some();
        assert!(
            there != texts_in_trash(&disk).contains(&"text".to_owned()),
            "{step}"
        );
    }
}

#[test]
fn a_new_folder_that_nobody_can_read_is_not_taken_for_empty_or_full() {
    let disk = Memory::new();
    let step = quietly(&disk, new_folder(&disk, HOME, "new")).step;
    // It has another time now, so what is in it counts.
    disk.put("/home/me/new/in", "text");
    disk.before(|_, call| {
        (*call == Call::Names(place("/home/me/new"))).then_some(Trouble::NotAnswered)
    });
    let back = quietly(
        &disk,
        Request::Undo {
            step: step.unwrap(),
        },
    );
    disk.quiet();
    let left = [("/home/me/new", trouble(Trouble::NotAnswered))];
    assert_eq!((back.done, why(&back)), (0, left.to_vec()));
    assert_eq!(disk.text("/home/me/new/in").unwrap(), "text");
}

#[test]
fn what_was_replaced_and_stays_in_the_trash_can_be_undone() {
    let disk = Memory::new();
    disk.put("/apps/x", "new");
    disk.put("/home/me/x", "old");
    let request = moving(&disk, &["/apps/x"], HOME);
    // The source is gone for good. Then somebody takes the copy, and the old one cannot come back.
    disk.before(|disk, call| match call {
        Call::RenameNew(from, _) if place(TRASH).holds(from) => Some(Trouble::NotAllowed),
        Call::RemoveFile(at) if at.as_str() == "/apps/x" => {
            disk.take("/home/me/x");
            None
        }
        _ => None,
    });
    let outcome = go(&disk, request, &Person::always(Replace));
    disk.quiet();
    assert_eq!(outcome.elsewhere, [place(&held_at(&disk, "x"))]);
    assert_eq!(undone(&disk, &outcome.step).done, 1);
    assert_eq!(disk.text("/home/me/x").unwrap(), "old");
}

#[test]
fn undo_refuses_after_a_change() {
    let requests: [(With, &str); 4] = [
        (|disk, at| copy(disk, &[at], "/home/me/to"), "/home/me/to/x"),
        (
            |disk, at| moving(disk, &[at], "/home/me/to"),
            "/home/me/to/x",
        ),
        (|disk, at| rename(disk, at, "y"), "/home/me/a/y"),
        (|disk, _| new_folder(disk, HOME, "new"), "/home/me/new"),
    ];
    let changes: [(DoesAt, Why); 4] = [
        (
            |disk, at| disk.put(&format!("{at}/in"), "written since"),
            Why::Changed,
        ),
        (|disk, at| disk.take(at), trouble(Trouble::Gone)),
        (
            |disk, at| {
                disk.take(at);
                disk.put(at, "another one");
            },
            Why::Changed,
        ),
        (
            |disk, at| disk.rename(at, "/home/me/away"),
            trouble(Trouble::Gone),
        ),
    ];
    for (request, now) in requests {
        for folder in [false, true] {
            for (n, (change, reason)) in changes.into_iter().enumerate() {
                let disk = Memory::new();
                match folder {
                    true => disk.folder("/home/me/a/x"),
                    false => disk.put("/home/me/a/x", "text"),
                }
                disk.folder("/home/me/to");
                let outcome = quietly(&disk, request(&disk, "/home/me/a/x"));
                if n == 0 && !folder && now != "/home/me/new" {
                    disk.put(now, "TEXT");
                } else {
                    change(&disk, now);
                }
                let before = disk.all();
                let back = undone(&disk, &outcome.step);
                let step = outcome.step.as_ref().unwrap();
                if n == 0 && folder && matches!(step.what, What::Move | What::Rename) {
                    // It goes back with all that is in it, and nothing is out of sight.
                    assert_eq!((back.done, back.left), (1, vec![]));
                    assert_eq!(disk.text("/home/me/a/x/in").unwrap(), "written since");
                    continue;
                }
                assert_eq!(why(&back), [(now, reason)], "{n}");
                assert_eq!((back.done, disk.all()), (0, before), "{n}");
            }
        }
    }
}

#[test]
fn undo_does_the_rest() {
    let disk = Memory::new();
    for name in ["x", "y", "z"] {
        disk.put(&format!("/home/me/a/{name}"), name);
    }
    disk.folder("/home/me/to");
    let items = ["/home/me/a/x", "/home/me/a/y", "/home/me/a/z"];
    let outcome = quietly(&disk, moving(&disk, &items, "/home/me/to"));
    // One name is taken, and one file changed.
    disk.put("/home/me/a/x", "theirs");
    disk.put("/home/me/to/y", "changed");
    let back = undone(&disk, &outcome.step);
    let left = [
        ("/home/me/to/y", Why::Changed),
        ("/home/me/to/x", trouble(Trouble::Exists)),
    ];
    assert_eq!((back.done, why(&back)), (1, left.to_vec()));
    assert_eq!(disk.text("/home/me/a/x").unwrap(), "theirs");
    assert_eq!(disk.text("/home/me/to/x").unwrap(), "x");
    assert_eq!(disk.text("/home/me/a/z").unwrap(), "z");
    // Out of the Trash the old folder has to be there, as the person asked for the old place.
    let outcome = quietly(&disk, to_trash(&disk, &["/home/me/a/z"]));
    disk.take("/home/me/a");
    let back = undone(&disk, &outcome.step);
    assert_eq!(why(&back), [("/home/me/a/z", trouble(Trouble::Gone))]);
    assert_eq!(held(&disk).len(), 1);
    // And it must still be the same thing.
    disk.folder("/home/me/a");
    let at = held_at(&disk, "z");
    disk.take(&at);
    disk.put(&at, "another");
    assert_eq!(undone(&disk, &outcome.step).done, 0);
    assert_eq!(disk.text(&at).unwrap(), "another");
}

#[test]
fn undo_of_replace_brings_the_old_one_back() {
    let requests: [With; 3] = [
        |disk, at| copy(disk, &[at], HOME),
        |disk, at| moving(disk, &[at], HOME),
        |disk, _| copy(disk, &["/apps/x"], HOME),
    ];
    for request in requests {
        for folder in [false, true] {
            let disk = Memory::new();
            disk.put("/home/me/a/x", "new");
            disk.put("/apps/x", "from a volume without a Trash");
            match folder {
                true => tree(&disk, "/home/me/x"),
                false => disk.put("/home/me/x", "old"),
            }
            let id = disk.item("/home/me/x").id;
            let before = outside(&disk);
            let request = request(&disk, "/home/me/a/x");
            let outcome = go(&disk, request, &Person::always(Replace));
            assert_eq!(outcome.step.as_ref().unwrap().done.len(), 2);
            let back = undone(&disk, &outcome.step);
            assert_eq!((back.done, back.left), (2, vec![]));
            assert_eq!((outside(&disk), disk.item("/home/me/x").id), (before, id));
        }
    }
    // Two of one name that replaced each other.
    let disk = Memory::new();
    for at in ["/home/me/a/x", "/home/me/b/x", "/home/me/x"] {
        disk.put(at, at);
    }
    let before = outside(&disk);
    for make in [copy, moving] {
        let request = make(&disk, &["/home/me/a/x", "/home/me/b/x"], HOME);
        let outcome = go(&disk, request, &Person::always(Replace));
        assert_eq!(disk.text("/home/me/x").unwrap(), "/home/me/b/x");
        let back = undone(&disk, &outcome.step);
        assert_eq!((back.done, back.left), (4, vec![]));
        assert_eq!(outside(&disk), before);
    }
}

#[test]
fn undo_of_replace_says_that_the_old_one_was_deleted_for_good() {
    let disk = Memory::new();
    disk.put("/apps/x", "new");
    disk.put("/home/me/x", "old");
    let request = copy(&disk, &["/apps/x"], HOME);
    let outcome = go(&disk, request, &Person::always(Replace));
    quietly(&disk, delete_trashed(all_held(&disk)));
    let back = undone(&disk, &outcome.step);
    // The name is empty now, and the copy that had it is in the Trash.
    assert_eq!(
        (back.done, why(&back)),
        (1, vec![("/home/me/x", trouble(Trouble::Gone))])
    );
    assert_eq!(disk.meta("/home/me/x"), None);
    assert_eq!(texts_in_trash(&disk), ["new"]);
}

#[test]
fn undo_of_a_move_to_another_volume_brings_the_source_back() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    let (before, id) = (below(&disk, "/home/me/t"), disk.item("/home/me/t").id);
    let outcome = quietly(&disk, moving(&disk, &["/home/me/t"], TMP));
    assert_eq!(outcome.step.as_ref().unwrap().what, What::Move);
    let back = undone(&disk, &outcome.step);
    // The copy stays, and one hears of it.
    assert_eq!(why(&back), [("/tmp/t", trouble(Trouble::NotPossible))]);
    assert_eq!(back.done, 1);
    assert_eq!(disk.item("/home/me/t").id, id);
    assert_eq!(below(&disk, "/home/me/t"), before);
    assert_eq!(below(&disk, "/tmp/t"), before);
}

#[test]
fn what_has_no_trash_has_no_undo() {
    let disk = Memory::new();
    for at in ["/apps/x", "/apps/y", "/apps/z", "/home/me/x", "/home/me/d"] {
        disk.put(at, at);
    }
    let requests = [
        copy(&disk, &["/apps/x"], TMP),
        moving(&disk, &["/apps/y"], TMP),
        new_folder(&disk, TMP, "new"),
        // Its source is gone for good.
        moving(&disk, &["/apps/z"], HOME),
        // Also if something could come back from the Trash: its name is taken.
        moving(&disk, &["/apps/x"], HOME),
        delete(&disk, &["/home/me/d"]),
    ];
    for request in requests {
        let outcome = go(&disk, request.clone(), &Person::always(Replace));
        assert_eq!((outcome.done, outcome.step), (1, None), "{request:?}");
    }
    assert_eq!(texts_in_trash(&disk), ["/home/me/x"]);
    // A rename needs none.
    let outcome = quietly(&disk, rename(&disk, "/tmp/y", "w"));
    assert_eq!(undone(&disk, &outcome.step).done, 1);
    assert_eq!(disk.text("/tmp/y").unwrap(), "/apps/y");
    // And with nothing done there is nothing to undo.
    disk.put("/tmp/w", "w");
    let nothing = quietly(&disk, rename(&disk, "/tmp/y", "w"));
    assert_eq!((nothing.done, nothing.step), (0, None));
    let own = quietly(&disk, rename(&disk, "/tmp/y", "y"));
    assert_eq!((own.done, own.step), (1, None));
}

#[test]
fn a_thing_in_two_places_is_undone_as_a_copy() {
    // The source changed while it was moved, so it stayed.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let request = moving(&disk, &["/apps/t"], HOME);
    let named = |call: &Call| matches!(call, Call::RenameNew(_, to) if *to == place("/home/me/t"));
    once(&disk, named, |disk| disk.put("/apps/t/b/new", "new"));
    let outcome = quietly(&disk, request);
    assert_eq!(outcome.both, [(place("/apps/t"), place("/home/me/t"))]);
    let step = outcome.step.as_ref().unwrap();
    assert_eq!((step.what, step.done.len()), (What::Copy, 1));
    let back = undone(&disk, &outcome.step);
    assert_eq!((back.done, back.left), (1, vec![]));
    assert_eq!(disk.meta("/home/me/t"), None);
    assert_eq!(below(&disk, "/apps/t").len(), 10);

    // Some of the source is gone for good. Then the copy is all there is of that.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let request = moving(&disk, &["/apps/t"], HOME);
    let mut gone = 0;
    disk.before(move |disk, call| {
        gone += usize::from(matches!(call, Call::RemoveFile(_)));
        if gone == 2 {
            gone += 1;
            disk.put("/apps/t/new", "new");
        }
        None
    });
    let outcome = quietly(&disk, request);
    assert_eq!(outcome.both, [(place("/apps/t"), place("/home/me/t"))]);
    assert_eq!(outcome.step, None);
}

#[test]
fn a_source_that_is_elsewhere_can_be_undone() {
    // It changed in the Trash, and its name was taken.
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    let request = moving(&disk, &["/home/me/t"], TMP);
    disk.before(|disk, call| {
        let Call::RenameNew(from, to) = call else {
            return None;
        };
        if place(TRASH).holds(to) {
            disk.put("/home/me/t/b/new", "new");
        } else if place(TRASH).holds(from) {
            disk.put("/home/me/t", "theirs");
        }
        None
    });
    let outcome = quietly(&disk, request);
    disk.quiet();
    assert_eq!(outcome.elsewhere.len(), 1);
    assert_eq!(undone(&disk, &outcome.step).done, 0);
    disk.take("/home/me/t");
    assert_eq!(undone(&disk, &outcome.step).done, 1);
    assert_eq!(disk.text("/home/me/t/b/new").unwrap(), "new");
}

#[test]
fn a_stopped_move_can_be_undone() {
    let mut done = BTreeSet::new();
    for to in ["/home/me/to", TMP] {
        for step in 1.. {
            let disk = Memory::new();
            tree(&disk, "/home/me/a/t");
            disk.put("/home/me/a/x", "x");
            disk.folder("/home/me/to");
            let before = outside(&disk);
            let request = moving(&disk, &["/home/me/a/x", "/home/me/a/t"], to);
            let cancel = Rc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            disk.before(move |disk, _| {
                stop.fetch_or(disk.calls.borrow().len() == step, Ordering::Relaxed);
                None
            });
            let outcome = run(&disk, request, &Person::nobody(), &cancel, &mut |_| {});
            disk.quiet();
            done.insert(outcome.done);
            if outcome.step.is_some() {
                undone(&disk, &outcome.step);
            } else {
                assert_eq!(outcome.done, 0);
            }
            let mut now = outside(&disk);
            // Copies on a volume without a Trash stay.
            now.retain(|path, _| !path.starts_with("/tmp/") || path == "/tmp/");
            assert_eq!(now, before, "{to}, {step}");
            if !outcome.cancelled {
                break;
            }
        }
    }
    assert_eq!(done, BTreeSet::from([0, 1, 2]));
}

#[test]
fn undo_never_loses_or_replaces_whatever_stops_it() {
    // Something else takes each name, or the machine stops, at every step.
    for taken in [false, true] {
        for step in 0.. {
            let disk = Memory::new();
            disk.put("/home/me/a/x", "new");
            disk.put("/home/me/x", "old");
            let request = moving(&disk, &["/home/me/a/x"], HOME);
            let outcome = go(&disk, request, &Person::always(Replace));
            let begin = disk.calls.borrow().len();
            if taken {
                disk.before(move |disk, _| {
                    if disk.calls.borrow().len() == begin + step + 1 {
                        for at in ["/home/me/a/x", "/home/me/x"] {
                            if disk.meta(at).is_none() {
                                disk.put(at, "theirs");
                            }
                        }
                    }
                    None
                });
            } else {
                disk.stop.set(Some(begin + step));
            }
            let back = undone(&disk, &outcome.step);
            let end = disk.calls.borrow().len();
            disk.quiet();
            let texts: Vec<_> = disk.all().into_values().collect();
            for text in ["new", "old"] {
                assert!(texts.iter().any(|now| now == text), "{text}, {step}");
            }
            assert_eq!(back.done + back.left.len(), 2, "{step}");
            if end < begin + step {
                break;
            }
        }
    }
}

#[test]
fn a_step_leads_to_no_protected_place() {
    // Nobody can make one by hand and get at the Trash or the home with it.
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    disk.put("/home/me/y", "y");
    quietly(&disk, to_trash(&disk, &["/home/me/y"]));
    let side = |path: &str| {
        let (kind, meta) = disk.meta(path).unwrap();
        Side {
            item: disk.item(path),
            kind,
            size: meta.size,
            mtime_ns: meta.mtime_ns,
        }
    };
    let held_y = held_at(&disk, "y");
    let done = vec![
        Done::Made(side(TRASH)),
        Done::Made(side(HOME)),
        Done::Made(side(&held_y)),
        Done::Renamed {
            from: place("/home/me/.trash/9"),
            now: side("/home/me/x"),
        },
        Done::Renamed {
            from: place("/home/me/z"),
            now: side(&held_y),
        },
        Done::Trashed {
            from: place("/home/me/.trash/y"),
            item: all_held(&disk)[0],
        },
    ];
    let before = disk.all();
    let step = Step {
        what: What::Move,
        done,
    };
    let back = undone(&disk, &Some(step));
    assert_eq!(back.left.len(), 6);
    assert!(back.left.iter().all(|(_, why)| *why == Why::Protected));
    assert_eq!(disk.all(), before);
}

fn step_of(paths: usize, text: &str) -> Step {
    let item = InTrash {
        id: TrashId(1),
        what: Identity {
            service: 1,
            file: 1,
        },
    };
    let from = place(text);
    let done = Done::Trashed { from, item };
    Step {
        what: What::Trash,
        done: vec![done; paths],
    }
}

#[test]
fn the_21st_step_forgets_the_first() {
    let mut steps = Steps::default();
    assert_eq!(steps.last(), None);
    assert_eq!(steps.take(), None);
    let nth = |n: usize| step_of(1, &format!("/{n}"));
    for n in 0..=STEPS {
        steps.push(nth(n));
    }
    assert_eq!(steps.last(), Some(&nth(STEPS)));
    for n in (1..=STEPS).rev() {
        assert_eq!(steps.take(), Some(nth(n)));
    }
    assert_eq!(steps.take(), None);
}

#[test]
fn steps_take_only_so_much_memory() {
    let big = step_of(ROOM / 300, &format!("/{}", "x".repeat(100)));
    let mut steps = Steps::default();
    for _ in 0..10 {
        steps.push(big.clone());
    }
    let kept = std::iter::from_fn(|| steps.take()).count();
    assert!((1..5).contains(&kept), "{kept}");
}

#[test]
fn what_is_taken_makes_room_for_others() {
    // Two of them fit.
    let big = step_of(1, "/x");
    let big = step_of(ROOM / 2 / big.size(), "/x");
    let mut steps = Steps::default();
    for _ in 0..STEPS {
        steps.push(big.clone());
        assert!(steps.take().is_some());
    }
    steps.push(big.clone());
    steps.push(big);
    assert_eq!(std::iter::from_fn(|| steps.take()).count(), 2);
}

#[test]
fn whether_there_is_room_is_known_before_and_holds() {
    // Whatever becomes of each, and however long their paths are: two notes, and no more.
    let requests: [fn(Vec<Item>, Item) -> Request; 3] = [
        |items, to| Request::Copy { items, to },
        |items, to| Request::Move { items, to },
        |items, _| Request::Trash { items },
    ];
    for (n, request) in requests.into_iter().enumerate() {
        for (from, to) in [
            (HOME, "/home/me/to"),
            (HOME, "/apps"),
            ("/apps", "/home/me/to"),
        ] {
            let disk = Memory::new();
            disk.folder("/home/me/to");
            let name = |n: usize| format!("{n}-{}", "x".repeat(150));
            let mut items = Vec::new();
            for n in 0..20 {
                let from = format!("{from}/{}", name(n));
                disk.put(&from, "new");
                disk.put(&format!("{to}/{}", name(n)), "old");
                items.push(disk.item(&from));
            }
            let request = request(items, disk.item(to));
            let bound = size(&request).unwrap();
            assert!(has_room(&request));
            let person = Person::always(Replace);
            let outcome = go(&disk, request, &person);
            let step = outcome.step.map_or(0, |step| step.size());
            assert!(step <= bound, "{n} {from} {to}: {step} of {bound}");
        }
    }
    // 10,000 files from one folder always have it.
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    disk.folder("/home/me/to");
    let item = |n: usize| Item {
        place: place(&format!("/home/me/pictures/2026/holiday/IMG_{n:06}.jpeg")),
        id: disk.item("/home/me/x").id,
    };
    let to = disk.item("/home/me/to");
    let many = |count| Request::Move {
        items: (0..count).map(item).collect(),
        to: to.clone(),
    };
    assert!(has_room(&many(10_000)));
    assert!(!has_room(&many(20_000)));
    // With too many, nothing at all is kept, though all but one of them are not there.
    let Request::Move { mut items, .. } = many(40_000) else {
        panic!()
    };
    items[0] = disk.item("/home/me/x");
    let request = Request::Trash { items };
    assert!(!has_room(&request));
    let outcome = quietly(&disk, request);
    assert_eq!((outcome.done, outcome.step), (1, None));
    // These have no undo at all.
    let undo = Request::Undo {
        step: step_of(1, "/x"),
    };
    for request in [undo, Request::Delete { items: vec![] }] {
        assert!(!has_room(&request));
    }
}

#[test]
fn steps_that_follow_each_other_can_all_be_undone() {
    // The folder of the first step gets something and gives it back, and has another time then.
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    disk.folder("/home/me/t");
    let before = outside(&disk);
    let mut steps = Steps::default();
    let mut then = |request: fn(&Memory) -> Request| {
        steps.push(quietly(&disk, request(&disk)).step.unwrap());
    };
    then(|disk| new_folder(disk, HOME, "new"));
    then(|disk| rename(disk, "/home/me/t", "u"));
    then(|disk| moving(disk, &["/home/me/x"], "/home/me/u"));
    then(|disk| moving(disk, &["/home/me/u"], "/home/me/new"));
    then(|disk| to_trash(disk, &["/home/me/new/u"]));
    while let Some(step) = steps.take() {
        let back = undone(&disk, &Some(step));
        assert_eq!((back.done, back.left), (1, vec![]));
    }
    assert_eq!(outside(&disk), before);
}
