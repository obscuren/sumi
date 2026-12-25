//! What a service takes back, what nobody answers, and what the person hears of it.
use super::*;
use crate::disk::memory::{APPS, HOME};
use std::cell::Cell;

/// Runs what `prepare` asks for again and again. Before step 1, then before step 2 and so on, `does`
/// is called.
fn each_step(
    prepare: fn(&Memory) -> Request,
    answer: Answer,
    does: impl Fn(&Memory, &Call) + Clone + 'static,
    check: impl Fn(&Memory, &BTreeMap<String, String>, &Outcome, &str),
) {
    for step in 1.. {
        let disk = Memory::new();
        let request = prepare(&disk);
        disk.keep();
        disk.restarts.set(true);
        let before = disk.all();
        let does = does.clone();
        // What `prepare` did is no part of it.
        let begin = disk.calls.borrow().len();
        disk.before(move |disk, call| {
            if disk.calls.borrow().len() == begin + step {
                does(disk, call);
            }
            None
        });
        let outcome = go(&disk, request, &Person::always(answer));
        let steps = disk.calls.borrow().len() - begin;
        if steps < step {
            assert!(step > 1);
            return;
        }
        check(&disk, &before, &outcome, &format!("{step} of {steps}"));
    }
}

/// Whether all of `t` from [`tree`] is at `at`, whoever's text it was.
fn whole(disk: &Memory, at: &str, from: &str, before: &BTreeMap<String, String>) -> bool {
    before
        .iter()
        .filter_map(|(path, text)| Some((path.strip_prefix(from)?, text)))
        .all(|(path, text)| disk.all().get(&format!("{at}{path}")) == Some(text))
}

#[test]
fn a_service_that_loses_its_last_changes_costs_no_file() {
    for (scene, prepare, answer) in scenes() {
        for volume in [HOME, APPS] {
            for back in [1, 2, 7, 1000] {
                let restart = move |disk: &Memory, _: &Call| disk.restart(volume, back);
                each_step(prepare, answer, restart, |disk, before, outcome, step| {
                    let at = format!("{scene}, {volume} loses {back} before {step}: {outcome:?}");
                    let now = disk.all();
                    let seen: BTreeSet<_> = now
                        .iter()
                        .filter(|(path, _)| !is_part(path))
                        .map(|(_, text)| text)
                        .collect();
                    let files = || before.iter().filter(|(path, _)| !is_record(path));
                    for (path, text) in files() {
                        assert!(seen.contains(text), "{at}: {path} is gone\n{now:#?}");
                    }
                    // Nor does it after a loss of power.
                    let after = disk.all_after(&[HOME, APPS]);
                    let seen: BTreeSet<_> = after
                        .iter()
                        .filter(|(path, _)| !is_part(path))
                        .map(|(_, text)| text)
                        .collect();
                    for (path, text) in files() {
                        assert!(seen.contains(text), "{at}: {path} is gone with the power");
                    }
                });
            }
        }
    }
}

#[test]
fn a_copy_that_is_done_is_there_in_the_end() {
    fn prepare(disk: &Memory) -> Request {
        tree(disk, "/apps/t");
        disk.put("/apps/one", "one");
        tree(disk, "/apps/u");
        disk.folder("/home/me/to");
        copy(disk, &["/apps/t", "/apps/one", "/apps/u"], "/home/me/to")
    }
    for back in [1, 3, 10, 1000] {
        let restart = move |disk: &Memory, _: &Call| disk.restart(HOME, back);
        each_step(prepare, Skip, restart, |disk, before, outcome, step| {
            let at = format!("loses {back} before {step}: {outcome:?}");
            let left = |item: &str| {
                let item = place(item);
                outcome.left.iter().any(|(at, _)| item.holds(at))
            };
            let mut done = 0;
            for name in ["t", "one", "u"] {
                let from = format!("/apps/{name}");
                if !left(&from) {
                    done += 1;
                    let there = whole(disk, &format!("/home/me/to/{name}"), &from, before);
                    assert!(there, "{name}, {at}");
                }
            }
            assert_eq!(outcome.done, done, "{at}");
            // A copy that is there and not whole is told with its place.
            for name in ["t", "one", "u"] {
                let (from, to) = (format!("/apps/{name}"), format!("/home/me/to/{name}"));
                let lost = outcome.left.contains(&(place(&from), Why::Lost));
                let told = outcome.both.contains(&(place(&from), place(&to)));
                assert_eq!(told, lost && disk.meta(&to).is_some(), "{name}, {at}");
            }
            // And no file is half there.
            for (path, text) in disk.all().iter().filter(|(path, _)| !is_part(path)) {
                assert!(before.values().any(|was| was == text), "{path}, {at}");
            }
        });
    }
}

#[test]
fn a_source_that_changed_before_it_goes_to_the_trash_stays() {
    // `b/deep` of the folder has another file, another text, and one file less.
    let changes: [Does; 3] = [
        |disk| disk.put("/home/me/t/b/deep/new", "new"),
        |disk| disk.put("/home/me/t/b/deep/d.txt", "new"),
        |disk| disk.take("/home/me/t/b/deep/d.txt"),
    ];
    let sync = |call: &Call| matches!(call, Call::Sync(_));
    for change in changes {
        let disk = Memory::new();
        tree(&disk, "/home/me/t");
        let request = moving(&disk, &["/home/me/t"], "/tmp");
        once(&disk, sync, change);
        let outcome = quietly(&disk, request);
        assert_eq!((outcome.done, outcome.left.len()), (0, 1), "{outcome:?}");
        assert_eq!(outcome.left[0].1, Why::Changed);
        assert!(disk.meta("/home/me/t/a.txt").is_some());
        assert_eq!(disk.meta(TRASH), None);
        assert_eq!(outcome.both, [(place("/home/me/t"), place("/tmp/t"))]);
    }
    // One file, while `sync` runs, and while a question is open.
    for asks in [false, true] {
        let disk = Rc::new(Memory::new());
        disk.put("/home/me/x", "old");
        disk.folder("/tmp/to");
        let request = moving(&disk, &["/home/me/x"], "/tmp/to");
        if asks {
            let named = |call: &Call| matches!(call, Call::RenameNew(..));
            once(&disk, named, |disk| disk.put("/tmp/to/x", "theirs"));
        } else {
            once(&disk, sync, |disk| disk.put("/home/me/x", "new"));
        }
        let person = Person::new(|_| {
            disk.put("/home/me/x", "new");
            Some((KeepBoth, false))
        });
        let outcome = go(&disk, request, &person);
        assert_eq!(person.asked(), usize::from(asks));
        assert_eq!(why(&outcome), [("/home/me/x", Why::Changed)]);
        assert_eq!(disk.text("/home/me/x").unwrap(), "new");
        assert_eq!(disk.meta(TRASH), None);
        let copy = if asks { "/tmp/to/x (2)" } else { "/tmp/to/x" };
        assert_eq!(disk.text(copy).unwrap(), "old");
        assert_eq!(outcome.both, [(place("/home/me/x"), place(copy))]);
    }
}

#[test]
fn what_is_in_two_places_is_told_with_both() {
    let no = Trouble::NotAllowed;
    let removal = |call: &Call| matches!(call, Call::RemoveFile(_));
    for fail in [nth(2, is_sync), nth(1, removal)] {
        let disk = Memory::new();
        disk.put("/apps/x", "text");
        disk.put("/tmp/x", "theirs");
        let request = moving(&disk, &["/apps/x"], "/tmp");
        disk.before(move |disk, call| fail(disk, call).then_some(no));
        let outcome = go(&disk, request, &Person::always(KeepBoth));
        assert_eq!(why(&outcome), [("/apps/x", trouble(no))]);
        assert_eq!(outcome.both, [(place("/apps/x"), place("/tmp/x (2)"))]);
    }
    // There is no Trash.
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    disk.put(TRASH, "no folder");
    let outcome = quietly(&disk, moving(&disk, &["/home/me/x"], "/tmp"));
    assert_eq!(outcome.both, [(place("/home/me/x"), place("/tmp/x"))]);
    // Something is missing in the copy.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.set_mode("/apps/t/z.txt", 0);
    let outcome = quietly(&disk, moving(&disk, &["/apps/t"], "/tmp"));
    assert_eq!(outcome.both, [(place("/apps/t"), place("/tmp/t"))]);
    // One that has its copy is not in two places if it was to be copied, and nor is one that went or
    // that nobody could copy.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.put("/apps/x", "text");
    let copied = quietly(&disk, copy(&disk, &["/apps/t"], "/tmp"));
    let request = moving(&disk, &["/apps/x", "/apps/t"], "/home/me");
    let copies = |call: &Call| matches!(call, Call::MakeFolder(_));
    disk.before(move |_, call| copies(call).then_some(no));
    let moved = quietly(&disk, request);
    assert_eq!((copied.both, moved.both), (vec![], vec![]));
    assert_eq!((moved.done, moved.left.len()), (1, 1));
}

#[test]
fn a_copy_with_half_a_file_gets_no_name() {
    for request in [copy, moving] {
        // The service ends in the middle of a file deep in the folder. What it has of it is left.
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        let before = below(&disk, "/apps/t");
        let request_ = request(&disk, &["/apps/t"], "/tmp");
        let half = Call::Piece(place("/tmp/.t.part-1/b/deep/d.txt"));
        disk.before(move |disk, call| {
            let seen = disk.calls.borrow().iter().filter(|c| **c == half).count();
            (*call == half && seen == 2).then_some(Trouble::NotAnswered)
        });
        let outcome = quietly(&disk, request_);
        assert_eq!(why(&outcome), [("/apps/t", trouble(Trouble::NotAnswered))]);
        assert_eq!(disk.meta("/tmp/t"), None);
        assert_eq!(outcome.unfinished, [place("/tmp/.t.part-1")]);
        assert_eq!(below(&disk, "/apps/t"), before);
        // What was whole in it is gone.
        assert_eq!(disk.meta("/tmp/.t.part-1/a.txt"), None);

        // One look without an answer: then all of it can be taken away.
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        let before = disk.all();
        let request_ = request(&disk, &["/apps/t"], "/tmp");
        let look = Call::Look(place("/apps/t/b/deep/d.txt"));
        disk.before(move |_, call| (*call == look).then_some(Trouble::NotAnswered));
        let outcome = quietly(&disk, request_);
        assert_eq!(why(&outcome), [("/apps/t", trouble(Trouble::NotAnswered))]);
        assert_eq!((outcome.unfinished, disk.all()), (vec![], before));
    }
    // When the source is looked at again, the copy is whole and has its name. So both stay, as
    // nobody knows whether the source changed.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let before = below(&disk, "/apps/t");
    let request = moving(&disk, &["/apps/t"], "/tmp");
    let look = Call::Look(place("/apps/t/b/deep/d.txt"));
    disk.before(move |disk, call| {
        let seen = disk.calls.borrow().iter().filter(|c| **c == look).count();
        (*call == look && seen == 2).then_some(Trouble::NotAnswered)
    });
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t", trouble(Trouble::NotAnswered))]);
    assert_eq!(outcome.both, [(place("/apps/t"), place("/tmp/t"))]);
    assert_eq!(below(&disk, "/apps/t"), before);
    assert_eq!(below(&disk, "/tmp/t"), before);
}

#[test]
fn an_answer_that_is_lost_after_the_deed_costs_nothing_and_is_told() {
    for (scene, prepare, answer) in scenes() {
        let deaf = |disk: &Memory, call: &Call| {
            let change = !matches!(call, Call::Look(_) | Call::Names(_) | Call::Piece(_));
            disk.deaf.set(change);
        };
        each_step(prepare, answer, deaf, |disk, before, outcome, step| {
            let at = format!("{scene}, no answer to {step}: {outcome:?}");
            let now = disk.all();
            let files = before.iter().filter(|(path, _)| !is_record(path));
            for (_, text) in files {
                let mut seen = now.iter().filter(|(path, _)| !is_part(path));
                assert!(seen.any(|(_, now)| now == text), "{at}");
            }
            // A part that is left is told.
            for part in parts(disk) {
                let part = place(part.trim_end_matches('/'));
                assert!(
                    outcome.unfinished.iter().any(|at| at.holds(&part)),
                    "{at}: {part:?}"
                );
            }
            // Under a real name everything is whole.
            for (path, text) in &now {
                let ours = is_part(path) || is_record(path);
                assert!(ours || before.values().any(|was| was == text), "{at}");
            }
        });
    }
}

#[test]
fn a_folder_that_cannot_be_listed_is_told_and_not_copied_as_empty() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.set_mode("/apps/t/b/deep", 0o100);
    let outcome = quietly(&disk, copy(&disk, &["/apps/t"], "/tmp"));
    let refused = trouble(Trouble::NotAllowed);
    assert_eq!(
        (outcome.done, why(&outcome)),
        (0, vec![("/apps/t/b/deep", refused)])
    );
}

#[test]
fn a_folder_that_does_not_get_its_mode_is_told() {
    for (request, at) in [
        (copy as fn(&_, &_, &_) -> _, "/apps/t/b"),
        (moving, "/apps/t"),
    ] {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        let request = request(&disk, &["/apps/t"], "/tmp");
        let part = at.replace("/apps/t", "/tmp/.t.part-1");
        let set = Call::Set(place(&part));
        disk.before(move |_, call| (*call == set).then_some(Trouble::NotAllowed));
        let outcome = quietly(&disk, request);
        let refused = trouble(Trouble::NotAllowed);
        assert_eq!((outcome.done, why(&outcome)), (0, vec![(at, refused)]));
        assert_eq!(below(&disk, "/apps/t").len(), 9);
    }
}

#[test]
fn too_many_files_are_told_before_there_is_no_memory() {
    // The names of one folder alone.
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    for n in 0..30_000 {
        disk.put(&format!("/apps/t/big/{n:0200}"), "");
    }
    for request in [copy, moving] {
        let before = disk.all();
        let outcome = quietly(&disk, request(&disk, &["/apps/t", "/apps/x"], "/tmp"));
        assert_eq!(why(&outcome), [("/apps/t", Why::TooMany)]);
        assert_eq!(outcome.unfinished, []);
        // The next one is not too large.
        assert_eq!(outcome.done, 1);
        disk.take("/tmp/x");
        let left = disk.all().len() + usize::from(disk.meta("/apps/x").is_none());
        assert_eq!(left, before.len());
        if disk.meta("/apps/x").is_none() {
            disk.put("/apps/x", "text");
        }
    }
}

#[test]
fn a_long_report_has_an_end() {
    let disk = Memory::new();
    for n in 0..1500 {
        let path = format!("/apps/t/{n}");
        disk.put(&path, "text");
        disk.set_mode(&path, 0);
    }
    disk.put("/apps/u/x", "text");
    disk.put("/apps/u/y", "text");
    disk.set_mode("/apps/u/x", 0);
    disk.set_mode("/apps/u/y", 0);
    let outcome = quietly(&disk, copy(&disk, &["/apps/t", "/apps/u"], "/tmp"));
    // Each item is named all the same.
    assert_eq!((outcome.left.len(), outcome.more), (1001, 501));
    assert_eq!(outcome.left[1000].0, place("/apps/u/x"));
}

#[test]
fn somebody_elses_parts_are_not_told_as_ours() {
    for request in [copy, moving] {
        let disk = Memory::new();
        disk.put("/apps/x", "text");
        for n in 1..=TRIES {
            disk.put(&format!("/tmp/.x.part-{n:x}"), "theirs");
        }
        let before = disk.all();
        let outcome = quietly(&disk, request(&disk, &["/apps/x"], "/tmp"));
        assert_eq!(why(&outcome), [("/apps/x", trouble(Trouble::Exists))]);
        assert_eq!((outcome.unfinished, disk.all()), (vec![], before));
    }
}

#[test]
fn a_name_that_is_lost_again_leaves_no_copy_that_nobody_knows() {
    let named = |call: &Call| matches!(call, Call::RenameNew(..));
    let part = place("/home/me/to/.t.part-1");
    for request in [copy, moving] {
        // The number of steps after the name when the service loses it.
        for after in 1..=3 {
            let disk = Memory::new();
            disk.put("/apps/t", "text");
            disk.folder("/home/me/to");
            let request = request(&disk, &["/apps/t"], "/home/me/to");
            disk.restarts.set(true);
            disk.before(move |disk, _| {
                let calls = disk.calls.borrow();
                let since = calls.iter().rev().position(named);
                drop(calls);
                if since == Some(after) {
                    disk.restart(HOME, 1);
                }
                None
            });
            let outcome = quietly(&disk, request);
            let calls = disk.calls.borrow();
            let at = format!("{after}: {outcome:?} {:#?}", calls);
            assert!(
                !disk.all().contains_key("/home/me/to/t") || outcome.done == 1,
                "{at}"
            );
            if outcome.done == 1 {
                continue;
            }
            assert_eq!(why(&outcome), [("/apps/t", Why::Lost)], "{at}");
            assert_eq!(disk.text("/apps/t").unwrap(), "text", "{at}");
            assert_eq!(outcome.both, [], "{at}");
            // Either it was taken away or it is told.
            let there = disk.meta(part.as_str()).is_some();
            assert_eq!(outcome.unfinished.contains(&part), there, "{at}");
            // As long as it is known what was made, it is taken away.
            assert!(!there || after == 2, "{at}");
        }
    }
}

#[test]
fn what_somebody_put_into_a_lost_copy_stays_and_is_not_told_as_the_source() {
    // Before the copy has its name, and after it.
    for number in [1, 2] {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.folder("/home/me/to");
        let request = moving(&disk, &["/apps/t"], "/home/me/to");
        disk.restarts.set(true);
        let sync = nth(number, is_sync);
        disk.before(move |disk, call| {
            if sync(disk, call) {
                disk.restart(HOME, 1);
                disk.put("/home/me/to/.t.part-1/b/theirs", "theirs");
            }
            None
        });
        let outcome = quietly(&disk, request);
        assert_eq!(why(&outcome), [("/apps/t", Why::Lost)]);
        assert_eq!(outcome.unfinished, [place("/home/me/to/.t.part-1")]);
        let left = below(&disk, "/home/me/to/.t.part-1");
        let left: Vec<_> = left.keys().map(String::as_str).collect();
        assert_eq!(left, ["", "b/", "b/theirs"]);
    }
}

#[test]
fn a_move_within_one_volume_that_is_lost_is_told() {
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    disk.put("/home/me/y", "y");
    disk.folder("/home/me/to");
    let request = moving(&disk, &["/home/me/x", "/home/me/y"], "/home/me/to");
    disk.restarts.set(true);
    let names = Rc::new(RefCell::new(0));
    disk.before(move |disk, call| {
        // The first step after both have their names.
        if *names.borrow() == 2 {
            disk.restart(HOME, 1);
        }
        *names.borrow_mut() += usize::from(matches!(call, Call::RenameNew(..)));
        if *names.borrow() == 2 && !matches!(call, Call::RenameNew(..)) {
            *names.borrow_mut() = 3;
        }
        None
    });
    let outcome = quietly(&disk, request);
    assert_eq!(
        (outcome.done, why(&outcome)),
        (1, vec![("/home/me/y", Why::Lost)])
    );
    assert_eq!(disk.text("/home/me/y").unwrap(), "y");
    assert_eq!(disk.text("/home/me/to/x").unwrap(), "x");
}

#[test]
fn a_source_in_which_something_got_another_place_stays() {
    // The files are the same ones, and each is as it was.
    let moves: [Does; 2] = [
        |disk| disk.rename("/apps/t/b/c.txt", "/apps/t/b/c2.txt"),
        |disk| {
            disk.rename("/apps/t/b/same", "/apps/t/b/other");
            disk.rename("/apps/t/empty/same", "/apps/t/b/same");
            disk.rename("/apps/t/b/other", "/apps/t/empty/same");
        },
    ];
    for does in moves {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.put("/apps/t/b/same", "1");
        disk.put("/apps/t/empty/same", "2");
        let request = moving(&disk, &["/apps/t"], "/tmp");
        // The copy is ready.
        let ready = Call::Set(place("/tmp/.t.part-1"));
        once(&disk, move |call| *call == ready, does);
        let outcome = quietly(&disk, request);
        assert_eq!(outcome.done, 0);
        assert!(!outcome.left.is_empty());
        assert!(outcome.left.iter().all(|(_, why)| *why == Why::Changed));
        assert_eq!(below(&disk, "/apps/t").len(), 11);
    }
}

#[test]
fn a_copy_that_cannot_be_looked_at_is_told() {
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    let part = place("/tmp/.x.part-1");
    let look = Call::Look(part.clone());
    disk.before(move |_, call| (*call == look).then_some(Trouble::NotAllowed));
    let outcome = quietly(&disk, copy(&disk, &["/apps/x"], "/tmp"));
    assert_eq!(why(&outcome), [("/apps/x", trouble(Trouble::NotAllowed))]);
    assert_eq!(outcome.unfinished, [part]);
}

#[test]
fn a_change_without_an_answer_is_not_taken_for_done() {
    let silent = trouble(Trouble::NotAnswered);
    // Nothing was renamed.
    for request in [
        |disk: &Memory| rename(disk, "/home/me/x", "y"),
        |disk: &Memory| moving(disk, &["/home/me/x"], "/home/me/to"),
        |disk: &Memory| copy(disk, &["/home/me/x"], "/tmp"),
    ] {
        let disk = Memory::new();
        disk.put("/home/me/x", "text");
        disk.folder("/home/me/to");
        let request = request(&disk);
        let before = disk.all();
        let named = |call: &Call| matches!(call, Call::RenameNew(..));
        disk.before(move |_, call| named(call).then_some(Trouble::NotAnswered));
        let outcome = quietly(&disk, request);
        assert_eq!(
            (outcome.done, why(&outcome)),
            (0, vec![("/home/me/x", silent)])
        );
        assert_eq!(disk.all(), before);
    }
    // A file in the copy has perhaps not its mode.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let before = disk.all();
    let request = copy(&disk, &["/apps/t"], "/tmp");
    let set = Call::Set(place("/tmp/.t.part-1/b/c.txt"));
    disk.before(move |_, call| (*call == set).then_some(Trouble::NotAnswered));
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t", silent)]);
    assert_eq!(disk.all(), before);
}

#[test]
fn what_was_missing_in_a_copy_that_went_is_not_counted() {
    let disk = Memory::new();
    for n in 0..1500 {
        let path = format!("/apps/t/{n}");
        disk.put(&path, "text");
        disk.set_mode(&path, 0);
    }
    let request = copy(&disk, &["/apps/t"], "/tmp");
    let refused = Trouble::NotAllowed;
    disk.before(move |_, call| matches!(call, Call::RenameNew(..)).then_some(refused));
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t", trouble(refused))]);
    assert_eq!(outcome.more, 0);
}

#[test]
fn a_folder_that_was_exchanged_while_it_was_emptied_stays() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let request = moving(&disk, &["/apps/t"], "/tmp");
    disk.before(|disk, call| {
        let emptied = disk.meta("/apps/t/b/c.txt").is_none() && disk.meta("/apps/t/old").is_none();
        if emptied && *call == Call::Look(place("/apps/t/b")) {
            disk.rename("/apps/t/b", "/apps/t/old");
            disk.folder("/apps/t/b");
        }
        None
    });
    let outcome = quietly(&disk, request);
    assert_eq!(outcome.done, 0);
    assert_eq!(outcome.left[0], (place("/apps/t/b"), Why::Changed));
    assert!(disk.meta("/apps/t/b").is_some());
}

#[test]
fn what_somebody_else_removes_meanwhile_is_gone_and_that_is_all() {
    // Each time the folder was listed already.
    let theirs = [
        ("/apps/t/b/deep/d.txt", "/apps/t/b/deep/e.txt"),
        ("/apps/t/b/deep/e.txt", "/apps/t/b/deep"),
    ];
    for (last, gone) in theirs {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        let request = moving(&disk, &["/apps/t"], "/tmp");
        let removed = Call::RemoveFile(place(last));
        let after = Rc::new(RefCell::new(false));
        disk.before(move |disk, call| {
            if after.replace(*call == removed) {
                disk.take(gone);
            }
            None
        });
        let outcome = quietly(&disk, request);
        assert_eq!((outcome.done, outcome.left), (1, vec![]), "{gone}");
        assert_eq!(disk.meta("/apps/t"), None);
    }
}

#[test]
fn the_names_of_all_open_folders_count_together() {
    // One more than half of what fits, twice.
    let fill = |disk: &Memory, folder: &str| {
        for n in 0..NAMES / 2 / 208 + 1 {
            disk.put(&format!("{folder}/{n:0200}"), "");
        }
    };
    let disk = Memory::new();
    for folder in [
        "/apps/beside/1",
        "/apps/beside/2",
        "/apps/within",
        "/apps/within/z",
    ] {
        fill(&disk, folder);
    }
    let request = copy(&disk, &["/apps/beside", "/apps/within"], "/tmp");
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/within", Why::TooMany)]);
    assert_eq!((outcome.done, outcome.unfinished), (1, vec![]));
}

#[test]
fn a_file_that_is_shorter_in_its_copy_is_left_out() {
    let short = |disk: &Memory, part: &str| {
        let part = part.to_owned();
        once(
            disk,
            {
                let look = Call::Look(place(&part));
                move |call| *call == look
            },
            move |disk| disk.put(&part, "te"),
        );
    };
    for request in [copy, moving] {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        let request_ = request(&disk, &["/apps/t"], "/tmp");
        short(&disk, "/tmp/.t.part-1/b/c.txt");
        let outcome = quietly(&disk, request_);
        assert_eq!(why(&outcome), [("/apps/t/b/c.txt", Why::Changed)]);
        assert_eq!(disk.meta("/tmp/t/b/c.txt"), None);
        assert_eq!(below(&disk, "/tmp/t").len(), 8);
        assert_eq!(below(&disk, "/apps/t").len(), 9);

        let disk = Memory::new();
        disk.put("/apps/x", "text");
        let before = disk.all();
        let request_ = request(&disk, &["/apps/x"], "/tmp");
        short(&disk, "/tmp/.x.part-1");
        let outcome = quietly(&disk, request_);
        assert_eq!(why(&outcome), [("/apps/x", Why::Changed)]);
        assert_eq!((outcome.unfinished, disk.all()), (vec![], before));
    }
    // If it cannot be taken out, the folder gets no name.
    for failure in [Trouble::NotAllowed, Trouble::Full] {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        let request = copy(&disk, &["/apps/t"], "/tmp");
        let half = place("/tmp/.t.part-1/b/c.txt");
        disk.before(move |disk, call| {
            if *call == Call::Look(half.clone()) {
                disk.put(half.as_str(), "te");
            }
            (*call == Call::RemoveFile(half.clone())).then_some(failure)
        });
        let outcome = quietly(&disk, request);
        assert_eq!((outcome.done, outcome.left.len()), (0, 1));
        assert_eq!(disk.meta("/tmp/t"), None);
        assert_eq!(outcome.unfinished, [place("/tmp/.t.part-1")]);
    }
}

#[test]
fn a_cancel_after_the_copy_has_its_name_changes_nothing() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    let request = moving(&disk, &["/home/me/t"], "/tmp");
    let cancel = Rc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    disk.before(move |_, call| {
        stop.fetch_or(matches!(call, Call::RenameNew(..)), Ordering::Relaxed);
        None
    });
    let person = Person::nobody();
    let outcome = run(&disk, request, &person, &cancel, &mut |_| {});
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(disk.meta("/home/me/t"), None);
}

#[test]
fn what_somebody_puts_in_the_place_of_a_new_file_is_not_touched() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let request = copy(&disk, &["/apps/t"], "/tmp");
    let part = "/tmp/.t.part-1/b/c.txt";
    let look = Call::Look(place(part));
    once(
        &disk,
        move |call| *call == look,
        move |disk| {
            disk.take(part);
            disk.folder(part);
            disk.set_mode(part, 0o711);
        },
    );
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t/b/c.txt", Why::Changed)]);
    assert_eq!(disk.meta("/tmp/t/b/c.txt").unwrap().1.mode, 0o711);

    // Another volume shows in the place of a new folder. Nothing is made in it.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.folder("/home/me/theirs");
    let request = copy(&disk, &["/apps/t"], "/tmp");
    let look = Call::Look(place("/tmp/.t.part-1/b"));
    once(
        &disk,
        move |call| *call == look,
        |disk| {
            let mount = place("/tmp/.t.part-1/b");
            *disk.alias.borrow_mut() = Some((mount, place("/home/me/theirs")));
        },
    );
    let outcome = quietly(&disk, request);
    assert_eq!(
        why(&outcome),
        [("/apps/t/b", trouble(Trouble::NotPossible))]
    );
    assert_eq!(below(&disk, "/home/me/theirs").len(), 1);
}

#[test]
fn an_entry_with_a_path_that_is_too_long_is_told() {
    let disk = Memory::new();
    let times = (sumi_proto::PATH_MAX - 20) / 101;
    let deep = format!("/apps/a/t{}", format!("/{}", "x".repeat(100)).repeat(times));
    disk.put(&format!("{deep}/file"), "text");
    // The folder on top gets a longer name, and nothing in it notices. In the copy it would fit.
    let long = format!("/apps/{}", "a".repeat(250));
    disk.rename("/apps/a", &long);
    let outcome = quietly(&disk, copy(&disk, &[&format!("{long}/t")], "/tmp"));
    assert_eq!((outcome.done, outcome.left.len()), (0, 1));
    assert_eq!(outcome.left[0].1, Why::Bad(Bad::TooLong));
    let last = outcome.left[0].0.as_str();
    assert!(
        last.starts_with(&long) && last.len() > deep.len() - 101,
        "{last}"
    );
}

#[test]
fn elsewhere_is_told_if_it_is_there_or_nobody_knows() {
    let held = place("/home/me/.trash/2/x");
    let scene = |gone: bool, other: bool| {
        let disk = Memory::new();
        disk.put("/apps/x", "new");
        disk.put("/home/me/x", "old");
        let request = copy(&disk, &["/apps/x"], "/home/me");
        let held = held.clone();
        let mut silent = false;
        disk.before(move |disk, call| {
            if matches!(call, Call::RenameNew(from, _) if is_part(from.as_str())) {
                if gone {
                    disk.take(held.as_str());
                    if other {
                        disk.put(held.as_str(), "theirs");
                    }
                    return Some(Trouble::NotAllowed);
                }
                silent = true;
            }
            silent.then_some(Trouble::NotAnswered)
        });
        go(&disk, request, &Person::always(Replace))
    };
    assert_eq!(scene(true, false).elsewhere, []);
    assert_eq!(scene(true, true).elsewhere, []);
    assert_eq!(scene(false, false).elsewhere, std::slice::from_ref(&held));
}

#[test]
fn a_silent_service_is_asked_once_about_all_that_is_elsewhere() {
    let disk = Memory::new();
    let paths = ["/home/me/a/x", "/home/me/a/y", "/home/me/a/z"];
    for path in paths {
        disk.put(path, "new");
        disk.put(&path.replace("/a/", "/"), "old");
    }
    let request = moving(&disk, &paths, "/home/me");
    let looks = Rc::new(Cell::new(0));
    let count = looks.clone();
    let last = place("/home/me/z");
    let (mut named, mut silent) = (false, false);
    disk.before(move |_, call| {
        silent |= named;
        named |= matches!(call, Call::RenameNew(_, to) if *to == last);
        let held = matches!(call, Call::Look(at) if place(TRASH).holds(at));
        count.set(count.get() + usize::from(silent && held));
        silent.then_some(Trouble::NotAnswered)
    });
    let outcome = go(&disk, request, &Person::always(Replace));
    let held =
        [(2, "x"), (3, "y"), (4, "z")].map(|(n, name)| place(&format!("{TRASH}/{n}/{name}")));
    assert_eq!((outcome.done, outcome.elsewhere), (0, held.to_vec()));
    assert_eq!(looks.get(), 1);
}

#[test]
fn keep_both_finds_a_name_after_very_many() {
    let disk = Memory::new();
    disk.put("/apps/x", "text");
    disk.put("/tmp/x", "1");
    for n in 2..=TRIES + 50 {
        disk.put(&format!("/tmp/x ({n})"), "other");
    }
    let request = copy(&disk, &["/apps/x"], "/tmp");
    assert_eq!(go(&disk, request, &Person::always(KeepBoth)).done, 1);
    assert_eq!(
        disk.text(&format!("/tmp/x ({})", TRIES + 51)).unwrap(),
        "text"
    );
}

#[test]
fn a_file_that_is_longer_in_its_copy_is_kept_and_told() {
    // A log gets a line while it is copied.
    let disk = Memory::new();
    disk.put("/apps/t/log", "one");
    let request = copy(&disk, &["/apps/t"], "/tmp");
    let piece = Call::Piece(place("/tmp/.t.part-1/log"));
    once(
        &disk,
        move |call| *call == piece,
        |disk| disk.put("/apps/t/log", "one two"),
    );
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t/log", Why::Changed)]);
    assert_eq!(disk.text("/tmp/t/log").unwrap(), "one two");
}
