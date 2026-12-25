//! The order of the steps of a copy: nothing half gets a real name, whatever ends and whenever.
use super::*;
use crate::disk::memory::HOME;

type Make = fn(&Memory, &[&str], &str) -> Request;

const BOTH: [Make; 2] = [copy, moving];
const DAMAGED: Why = Why::Trouble(Trouble::Damaged);

#[test]
fn half_a_file_has_no_real_name_after_any_restart_and_any_stop() {
    // The service of the copy loses its last changes before the step `first`. Before each step from
    // there on, Files ends, or the machine stops.
    for request in BOTH {
        for back in [1, 2, 3, 5, 1000] {
            for first in 1.. {
                let disk = Memory::new();
                tree(&disk, "/apps/t");
                disk.put("/apps/one", "one");
                disk.folder("/home/me/to");
                let request = request(&disk, &["/apps/t", "/apps/one"], "/home/me/to");
                disk.keep();
                disk.restarts.set(true);
                let was = below(&disk, "/apps");
                let texts = was.clone();
                let look = move |disk: &Memory| {
                    let step = disk.calls.borrow().len();
                    for all in [disk.all(), disk.all_after(&[HOME])] {
                        for (path, text) in all.iter().filter(|(path, _)| !is_part(path)) {
                            let Some(path) = path.strip_prefix("/home/me/to/") else {
                                continue;
                            };
                            let at = format!("loses {back} before {first}, stops at {step}");
                            assert!(path.is_empty() || texts.get(path) == Some(text), "{at}");
                        }
                    }
                };
                let each = look.clone();
                disk.before(move |disk, _| {
                    let step = disk.calls.borrow().len();
                    if step == first {
                        disk.restart(HOME, back);
                    }
                    if step >= first {
                        each(disk);
                    }
                    None
                });
                let outcome = quietly(&disk, request);
                look(&disk);
                // And what is missing is told.
                let now = below(&disk, "/home/me/to");
                for path in was.keys() {
                    let from = place(&format!("/apps/{path}"));
                    let told = outcome.left.iter().any(|(at, _)| at.holds(&from));
                    let at = format!("loses {back} before {first}: {outcome:?}");
                    assert!(now.contains_key(path) || told, "{path}, {at}");
                }
                if disk.calls.borrow().len() < first {
                    break;
                }
            }
        }
    }
}

#[test]
fn a_mode_or_a_time_that_went_again_gets_no_name() {
    for request in BOTH {
        let moves = request as usize == moving as Make as usize;
        for back in [1, 2, 3, 5] {
            for first in 1.. {
                let disk = Memory::new();
                tree(&disk, "/apps/t");
                disk.set_mode("/apps/t/b", 0o711);
                // As a new file has it, so only the time tells.
                disk.set_mode("/apps/t/b/c.txt", 0o600);
                disk.folder("/home/me/to");
                let request = request(&disk, &["/apps/t"], "/home/me/to");
                let was: Vec<_> = below(&disk, "/apps/t")
                    .into_keys()
                    .map(|path| path.trim_end_matches('/').to_owned())
                    .map(|path| (disk.meta(&format!("/apps/t/{path}")).unwrap(), path))
                    .collect();
                disk.restarts.set(true);
                disk.before(move |disk, _| {
                    if disk.calls.borrow().len() == first {
                        disk.restart(HOME, back);
                    }
                    None
                });
                let outcome = quietly(&disk, request);
                for ((kind, was), path) in &was {
                    let Some((_, now)) = disk.meta(&format!("/home/me/to/t/{path}")) else {
                        continue;
                    };
                    let at = format!("{path}, loses {back} before {first}: {outcome:?}");
                    assert_eq!(now.mode, was.mode, "{at}");
                    if moves && !is_folder(*kind) {
                        assert_eq!(now.mtime_ns, was.mtime_ns, "{at}");
                    }
                }
                if disk.calls.borrow().len() < first {
                    break;
                }
            }
        }
    }
}

#[test]
fn a_hole_is_told_also_if_something_was_left_out_before() {
    for request in BOTH {
        for back in [1, 2, 4, 1000] {
            for first in 1.. {
                let disk = Memory::new();
                tree(&disk, "/apps/t");
                disk.set_mode("/apps/t/a.txt", 0);
                disk.folder("/home/me/to");
                let request = request(&disk, &["/apps/t"], "/home/me/to");
                let was = below(&disk, "/apps/t");
                disk.restarts.set(true);
                disk.before(move |disk, _| {
                    if disk.calls.borrow().len() == first {
                        disk.restart(HOME, back);
                    }
                    None
                });
                let outcome = quietly(&disk, request);
                let at = format!("loses {back} before {first}: {outcome:?}");
                let now = below(&disk, "/home/me/to/t");
                let there = disk.meta("/home/me/to/t").is_some();
                for path in was.keys() {
                    let path_ = place(&format!("/apps/t/{path}"));
                    let told = outcome.left.iter().any(|(at, _)| at.holds(&path_));
                    assert!(now.contains_key(path) || told, "{path}, {at}");
                }
                // Without the name nothing says that there are two.
                assert!(there || outcome.both.is_empty(), "{at}");
                assert_eq!(below(&disk, "/apps/t"), was, "{at}");
                if disk.calls.borrow().len() < first {
                    break;
                }
            }
        }
    }
}

#[test]
fn a_damaged_file_is_left_out_and_the_rest_goes_on() {
    let file = "/apps/t/b/c.txt";
    let new = "/tmp/.t.part-1/b/c.txt";
    let steps = [
        Call::Look(place(file)),
        Call::CopyFile(place(file), place(new)),
        Call::Piece(place(new)),
    ];
    for request in BOTH {
        for step in steps.clone() {
            let disk = Memory::new();
            tree(&disk, "/apps/t");
            disk.put("/apps/x", "text");
            let before = below(&disk, "/apps/t");
            let request = request(&disk, &["/apps/t", "/apps/x"], "/tmp");
            let bad = step.clone();
            disk.before(move |_, call| (*call == bad).then_some(Trouble::Damaged));
            let outcome = quietly(&disk, request);
            assert_eq!(why(&outcome), [(file, DAMAGED)], "{step:?}");
            assert_eq!((outcome.done, outcome.unfinished), (1, vec![]));
            assert_eq!(disk.meta("/tmp/t/b/c.txt"), None);
            assert_eq!(below(&disk, "/tmp/t").len(), before.len() - 1);
            assert_eq!(below(&disk, "/apps/t"), before);
        }
    }
}

#[test]
fn a_damaged_folder_is_left_out_and_the_rest_goes_on() {
    let folder = place("/apps/t/b");
    for request in BOTH {
        for step in [Call::Look(folder.clone()), Call::Names(folder.clone())] {
            let disk = Memory::new();
            tree(&disk, "/apps/t");
            let before = below(&disk, "/apps/t");
            let request = request(&disk, &["/apps/t"], "/tmp");
            disk.before(move |_, call| (*call == step).then_some(Trouble::Damaged));
            let outcome = quietly(&disk, request);
            assert_eq!(why(&outcome), [("/apps/t/b", DAMAGED)]);
            assert_eq!(disk.text("/tmp/t/z.txt").unwrap(), "text of /apps/t/z.txt");
            assert_eq!(below(&disk, "/apps/t"), before);
        }
    }
    // One that was good when it was copied. Its source stays with all that is in it.
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let before = below(&disk, "/apps/t");
    let request = moving(&disk, &["/apps/t"], "/tmp");
    let names = Call::Names(folder);
    disk.before(move |disk, call| {
        let seen = disk.calls.borrow().iter().filter(|c| **c == names).count();
        (*call == names && seen == 2).then_some(Trouble::Damaged)
    });
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t/b", DAMAGED)]);
    assert_eq!(outcome.both, [(place("/apps/t"), place("/tmp/t"))]);
    assert_eq!(below(&disk, "/apps/t"), before);
}

#[test]
fn half_a_file_that_stays_is_the_end_of_the_item() {
    for request in BOTH {
        for reason in [Trouble::Damaged, Trouble::NotAllowed] {
            let disk = Memory::new();
            tree(&disk, "/apps/t");
            disk.put("/apps/x", "text");
            let before = below(&disk, "/apps/t");
            let request = request(&disk, &["/apps/t", "/apps/x"], "/tmp");
            let half = Call::Piece(place("/tmp/.t.part-1/b/c.txt"));
            disk.before(move |disk, call| {
                (*call == half).then(|| {
                    disk.set_mode("/tmp/.t.part-1/b", 0o500);
                    reason
                })
            });
            let outcome = quietly(&disk, request);
            let silent = trouble(Trouble::NotAnswered);
            assert_eq!(why(&outcome), [("/apps/t", silent)]);
            assert_eq!(outcome.done, 1);
            assert_eq!(disk.meta("/tmp/t"), None);
            assert_eq!(outcome.unfinished, [place("/tmp/.t.part-1")]);
            assert_eq!(below(&disk, "/apps/t"), before);
        }
    }
}

#[test]
fn a_name_given_by_a_disk_with_an_error_is_looked_at() {
    for request in BOTH {
        let disk = Memory::new();
        disk.put("/apps/x", "text");
        let request = request(&disk, &["/apps/x"], "/tmp");
        disk.before(|disk, call| match call {
            Call::RenameNew(from, to) => {
                disk.rename(from.as_str(), to.as_str());
                Some(Trouble::Damaged)
            }
            _ => None,
        });
        let outcome = quietly(&disk, request);
        assert_eq!((outcome.done, outcome.left), (1, vec![]));
        assert_eq!(disk.text("/tmp/x").unwrap(), "text");
    }
}

#[test]
fn folders_alone_are_looked_at_with_their_name() {
    // Nothing brings them to the disk, so they can also go between the look and the name.
    for request in BOTH {
        for back in 1..=8 {
            let disk = Memory::new();
            disk.folder("/apps/t/a/b");
            disk.folder("/apps/t/c");
            disk.folder("/home/me/to");
            let request = request(&disk, &["/apps/t"], "/home/me/to");
            let was = below(&disk, "/apps/t");
            disk.keep();
            disk.restarts.set(true);
            let named = |call: &Call| matches!(call, Call::RenameNew(..));
            once(&disk, named, move |disk| disk.restart(HOME, back));
            let outcome = quietly(&disk, request);
            // Of the four folders and their modes, the folder itself was the first.
            let there = disk.meta("/home/me/to/t").is_some();
            assert_eq!(there, back < 8);
            let gone = trouble(Trouble::Gone);
            let reason = if there { Why::Lost } else { gone };
            assert_eq!(why(&outcome), [("/apps/t", reason)], "{back}");
            let both = (place("/apps/t"), place("/home/me/to/t"));
            assert_eq!(outcome.both, Vec::from_iter(there.then_some(both)));
            assert_eq!(below(&disk, "/apps/t"), was);
        }
    }
}

#[test]
fn a_cancel_after_the_name_changes_nothing_for_folders_alone() {
    for request in BOTH {
        let disk = Memory::new();
        disk.folder("/apps/t/a/b");
        let request = request(&disk, &["/apps/t"], "/tmp");
        let cancel = Rc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        disk.before(move |_, call| {
            stop.fetch_or(matches!(call, Call::RenameNew(..)), Ordering::Relaxed);
            None
        });
        let person = Person::nobody();
        let outcome = run_with(&disk, &Numbers, request, &person, &cancel, &mut |_| {});
        assert_eq!((outcome.done, outcome.left), (1, vec![]));
    }
}

#[test]
fn a_service_that_gets_silent_ends_the_look_at_the_copy() {
    let disk = Memory::new();
    for n in 10..60 {
        disk.put(&format!("/apps/t/{n}"), "text");
    }
    let request = copy(&disk, &["/apps/t"], "/tmp");
    let look = Call::Look(place("/tmp/.t.part-1/20"));
    let asked = Rc::new(RefCell::new(0));
    let count = asked.clone();
    let (mut safe, mut silent) = (false, false);
    disk.before(move |_, call| {
        safe |= is_sync(call);
        silent |= safe && *call == look;
        *count.borrow_mut() += usize::from(silent);
        silent.then_some(Trouble::NotAnswered)
    });
    let outcome = quietly(&disk, request);
    let silent = trouble(Trouble::NotAnswered);
    assert_eq!(why(&outcome), [("/apps/t", silent)]);
    // That file, whether the copy can be taken away, and whether it is still there.
    assert_eq!(*asked.borrow(), 3);
}

#[test]
fn a_file_that_grew_can_be_copied_alone() {
    for request in BOTH {
        let disk = Memory::new();
        disk.put("/apps/log", "text");
        let request = request(&disk, &["/apps/log"], "/tmp");
        let copies = |call: &Call| matches!(call, Call::CopyFile(..));
        once(&disk, copies, |disk| disk.put("/apps/log", "text and more"));
        let outcome = quietly(&disk, request);
        assert_eq!(why(&outcome), [("/apps/log", Why::Changed)]);
        assert_eq!(disk.text("/tmp/log").unwrap(), "text and more");
        assert_eq!(disk.text("/apps/log").unwrap(), "text and more");
        let calls = disk.calls.borrow();
        let part = Call::Sync(place("/tmp/.log.part-1"));
        assert!(calls.contains(&part));
    }
}

#[test]
fn a_cancel_before_the_name_takes_the_copy_away() {
    for request in BOTH {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        let before = disk.all();
        let request = request(&disk, &["/apps/t"], "/tmp");
        let cancel = Rc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        disk.before(move |_, call| {
            stop.fetch_or(matches!(call, Call::Sync(_)), Ordering::Relaxed);
            None
        });
        let person = Person::nobody();
        let outcome = run_with(&disk, &Numbers, request, &person, &cancel, &mut |_| {});
        assert!(outcome.cancelled);
        assert_eq!(why(&outcome), [("/apps/t", CANCELLED)]);
        assert_eq!(disk.all(), before);
    }
}

#[test]
fn both_is_only_told_as_long_as_there_are_two() {
    // Something was left out, so the source stayed. Then the copy loses its name.
    let disk = Memory::new();
    disk.put("/apps/t/x", "text");
    disk.put("/apps/t/y", "text");
    disk.set_mode("/apps/t/x", 0);
    disk.put("/apps/one", "one");
    disk.folder("/home/me/to");
    let request = moving(&disk, &["/apps/t", "/apps/one"], "/home/me/to");
    disk.restarts.set(true);
    once(
        &disk,
        |call| *call == Call::Look(place("/apps/one")),
        |disk| disk.restart(HOME, 1),
    );
    let outcome = quietly(&disk, request);
    assert_eq!(disk.meta("/home/me/to/t"), None);
    assert_eq!((outcome.done, outcome.both), (1, vec![]));
    assert_eq!(outcome.left.last(), Some(&(place("/apps/t"), Why::Lost)));
    assert_eq!(outcome.unfinished, [place("/home/me/to/.t.part-1")]);
}

#[test]
fn the_file_that_is_made_safe_can_be_deep_in_the_folder() {
    let disk = Memory::new();
    disk.folder("/apps/t/a");
    disk.put("/apps/t/b/c/x", "text");
    let outcome = quietly(&disk, moving(&disk, &["/apps/t"], "/tmp"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    let calls = disk.calls.borrow();
    let syncs: Vec<_> = calls.iter().filter(|call| is_sync(call)).collect();
    let [part, now] = ["/tmp/.t.part-1/b/c/x", "/tmp/t/b/c/x"].map(|at| Call::Sync(place(at)));
    assert_eq!(syncs, [&part, &now]);
}

#[test]
fn another_file_under_the_new_name_is_not_taken_for_the_own_one() {
    // The answer is lost, and the name was not given, as somebody else has it.
    for (request, new) in [
        (copy as Make, "/tmp/x"),
        (moving, "/tmp/x"),
        (|disk, _, _| rename(disk, "/apps/x", "y"), "/apps/y"),
    ] {
        let disk = Memory::new();
        disk.put("/apps/x", "text");
        let request = request(&disk, &["/apps/x"], "/tmp");
        disk.before(move |disk, call| {
            matches!(call, Call::RenameNew(..)).then(|| {
                disk.put(new, "theirs");
                Trouble::NotAnswered
            })
        });
        let outcome = quietly(&disk, request);
        let silent = trouble(Trouble::NotAnswered);
        assert_eq!(why(&outcome), [("/apps/x", silent)]);
        assert_eq!((outcome.done, outcome.both), (0, vec![]));
        assert_eq!(disk.text("/apps/x").unwrap(), "text");
        assert_eq!(disk.text(new).unwrap(), "theirs");
    }
}

#[test]
fn an_item_that_the_next_one_replaced_is_not_lost() {
    for request in BOTH {
        let disk = Memory::new();
        disk.put("/apps/a/x", "first");
        disk.put("/apps/b/x", "second");
        let request = request(&disk, &["/apps/a/x", "/apps/b/x"], "/home/me");
        let outcome = go(&disk, request, &Person::always(Replace));
        assert_eq!((outcome.done, outcome.left), (2, vec![]));
        assert_eq!(disk.text("/home/me/x").unwrap(), "second");
        assert_eq!(disk.text("/home/me/.trash/1/x").unwrap(), "first");
    }
    // The first one is still in its old place, and its copy is in the Trash.
    let disk = Memory::new();
    disk.put("/apps/a/x", "first");
    disk.put("/apps/b/x", "second");
    disk.set_mode("/apps/a", 0o500);
    let request = moving(&disk, &["/apps/a/x", "/apps/b/x"], "/home/me");
    let outcome = go(&disk, request, &Person::always(Replace));
    let refused = trouble(Trouble::NotAllowed);
    assert_eq!(why(&outcome), [("/apps/a/x", refused)]);
    assert_eq!((outcome.done, outcome.both), (1, vec![]));
}

#[test]
fn names_that_are_lost_are_told_among_very_many() {
    // They are looked for in between, so that nobody has to keep all of them in mind. The service
    // ends right then, or at the end of the request.
    for at_once in [true, false] {
        for back in [1, 3, 1_000_000] {
            let disk = Memory::new();
            let from = |n| format!("/home/me/from/{n:04}");
            for n in 0..NAMED + 5 {
                disk.put(&from(n), "text");
            }
            disk.folder("/home/me/to");
            let items: Vec<_> = (0..NAMED + 5).map(from).collect();
            let items: Vec<_> = items.iter().map(String::as_str).collect();
            let request = moving(&disk, &items, "/home/me/to");
            let mut renames = 0;
            disk.before(move |disk, call| {
                if matches!(call, Call::RenameNew(..)) {
                    renames += 1;
                    // It can lose no more than these.
                    disk.restarts.set(renames > NAMED - 5);
                }
                let last = Call::Look(place("/home/me/to/1004"));
                if at_once && is_sync(call) || *call == last && renames == NAMED + 5 {
                    disk.restart(HOME, back);
                }
                None
            });
            let outcome = quietly(&disk, request);
            let mut there = 0;
            for n in 0..NAMED + 5 {
                let done = disk.meta(&format!("/home/me/to/{n:04}")).is_some();
                there += usize::from(done);
                assert_ne!(done, disk.meta(&from(n)).is_some());
                let told = outcome.left.contains(&(place(&from(n)), Why::Lost));
                assert_ne!(done, told, "{n}, {at_once}, {back}");
            }
            assert_eq!(outcome.done, there);
            assert!(there < NAMED + 5);
        }
    }
}

#[test]
fn a_new_file_that_cannot_be_looked_at_gets_no_name() {
    for reason in [Trouble::Damaged, Trouble::NotAllowed] {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        let request = copy(&disk, &["/apps/t"], "/home/me");
        disk.restarts.set(true);
        let new = Call::Look(place("/home/me/.t.part-1/b/c.txt"));
        disk.before(move |disk, call| {
            (*call == new).then(|| {
                // Half of it is gone, and nobody can see that.
                disk.restart(HOME, 1);
                reason
            })
        });
        let outcome = quietly(&disk, request);
        let silent = trouble(Trouble::NotAnswered);
        assert_eq!(why(&outcome), [("/apps/t", silent)]);
        assert_eq!(disk.meta("/home/me/t"), None);
        assert_eq!(outcome.unfinished, [place("/home/me/.t.part-1")]);
    }
}

#[test]
fn an_item_that_replaced_another_and_is_lost_does_not_count() {
    let disk = Memory::new();
    disk.put("/apps/a/t/x", "first");
    disk.put("/apps/b/t/x", "second");
    disk.put("/apps/b/t/y", "closed");
    disk.set_mode("/apps/b/t/y", 0);
    let request = copy(&disk, &["/apps/a/t", "/apps/b/t"], "/home/me");
    disk.restarts.set(true);
    let mut names = 0;
    disk.before(move |disk, call| {
        let given = matches!(call, Call::RenameNew(from, _) if is_part(from.as_str()));
        names += usize::from(given);
        // The look at the end of the request, after the one that follows the name.
        let seen = disk.calls.borrow();
        let since = seen
            .iter()
            .rev()
            .position(|call| matches!(call, Call::RenameNew(..)));
        drop(seen);
        if names == 2 && since == Some(2) {
            disk.restart(HOME, 1);
        }
        None
    });
    let outcome = go(&disk, request, &Person::always(Replace));
    let refused = trouble(Trouble::NotAllowed);
    let left = [("/apps/b/t/y", refused), ("/apps/b/t", Why::Lost)];
    assert_eq!((outcome.done, why(&outcome)), (1, left.to_vec()));
}

#[test]
fn a_mode_that_no_service_keeps_is_no_reason() {
    let disk = Memory::new();
    disk.put("/apps/t/x", "text");
    disk.set_mode("/apps/t/x", 0o4755);
    disk.set_mode("/apps/t", 0o2755);
    let outcome = quietly(&disk, moving(&disk, &["/apps/t"], "/home/me"));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(disk.meta("/home/me/t/x").unwrap().1.mode, 0o755);
}

#[test]
fn two_modes_that_changed_places_are_noticed() {
    let disk = Memory::new();
    disk.put("/apps/t/x", "text");
    disk.put("/apps/t/y", "text");
    disk.set_mode("/apps/t/y", 0o600);
    let before = disk.all();
    let request = copy(&disk, &["/apps/t"], "/tmp");
    once(&disk, is_sync, |disk| {
        disk.set_mode("/tmp/.t.part-1/x", 0o600);
        disk.set_mode("/tmp/.t.part-1/y", 0o644);
    });
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t", Why::Lost)]);
    assert_eq!(disk.all(), before);
}

#[test]
fn a_name_in_the_copy_that_somebody_took_is_left_out() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    let request = copy(&disk, &["/apps/t"], "/tmp");
    let new = "/tmp/.t.part-1/b/c.txt";
    let copies = move |call: &Call| matches!(call, Call::CopyFile(_, to) if to.as_str() == new);
    once(&disk, copies, move |disk| disk.put(new, "theirs"));
    let outcome = quietly(&disk, request);
    let taken = trouble(Trouble::Exists);
    assert_eq!(why(&outcome), [("/apps/t/b/c.txt", taken)]);
    assert_eq!(disk.text("/tmp/t/b/c.txt").unwrap(), "theirs");
    assert_eq!(below(&disk, "/tmp/t").len(), 9);
}

#[test]
fn a_last_look_without_a_result_is_not_done() {
    let items = ["/apps/a", "/apps/b", "/apps/c"];
    let ready = || {
        let disk = Memory::new();
        for item in items {
            disk.put(item, "text");
        }
        let request = copy(&disk, &items, "/tmp");
        (disk, request)
    };
    let end = move |disk: &Memory| {
        let calls = disk.calls.borrow();
        // Two looks belong to the last copy itself: one after its name, and this one.
        let named = |call: &Call| matches!(call, Call::RenameNew(..));
        calls.iter().filter(|call| named(call)).count() == items.len()
            && calls.iter().rev().position(named).unwrap() > 1
    };
    // One of them cannot be looked at any more. The others can.
    let (disk, request) = ready();
    let bad = Call::Look(place("/tmp/b"));
    disk.before(move |disk, call| (end(disk) && *call == bad).then_some(Trouble::Damaged));
    let outcome = quietly(&disk, request);
    assert_eq!(
        (outcome.done, why(&outcome)),
        (2, vec![("/apps/b", DAMAGED)])
    );
    // The service is silent. It is not waited for at each of them.
    let (disk, request) = ready();
    let asked = Rc::new(RefCell::new(0));
    let count = asked.clone();
    disk.before(move |disk, _| {
        end(disk).then(|| {
            *count.borrow_mut() += 1;
            Trouble::NotAnswered
        })
    });
    let outcome = quietly(&disk, request);
    let silent = trouble(Trouble::NotAnswered);
    assert_eq!(why(&outcome), items.map(|item| (item, silent)));
    assert_eq!((outcome.done, *asked.borrow()), (0, 1));
}

#[test]
fn half_a_file_that_was_removed_and_comes_back_gets_no_name() {
    // The copy of one file ends in the middle, and the service of the copy takes back that its half
    // was removed. In the second folder nothing else is there that could be brought to the disk.
    for (others, item) in [(true, "/apps/t"), (false, "/apps/u")] {
        for request in BOTH {
            for back in 1..5 {
                for after in 0.. {
                    let disk = Memory::new();
                    disk.put(&format!("{item}/a/bad"), "text");
                    if others {
                        disk.put(&format!("{item}/a/good"), "good");
                    }
                    disk.folder("/home/me/to");
                    let request = request(&disk, &[item], "/home/me/to");
                    let was = below(&disk, "/apps");
                    let texts = was.clone();
                    disk.keep();
                    disk.restarts.set(true);
                    let look = move |disk: &Memory| {
                        for all in [disk.all(), disk.all_after(&[HOME])] {
                            for (path, text) in all.iter().filter(|(path, _)| !is_part(path)) {
                                if let Some(path) = path.strip_prefix("/home/me/to/") {
                                    let whole = path.is_empty() || texts.get(path) == Some(text);
                                    assert!(
                                        whole,
                                        "{path} is {text:?}. {back} back, {after} after"
                                    );
                                }
                            }
                        }
                    };
                    let each = look.clone();
                    let (mut pieces, mut failed) = (0, None);
                    disk.before(move |disk, call| {
                        each(disk);
                        let step = disk.calls.borrow().len();
                        let bad = |at: &Place| at.as_str().ends_with("/bad");
                        pieces += usize::from(matches!(call, Call::Piece(at) if bad(at)));
                        if pieces == 2 && failed.is_none() {
                            failed = Some(step);
                            return Some(Trouble::Damaged);
                        }
                        if failed.is_some_and(|failed| step == failed + 1 + after) {
                            disk.restart(HOME, back);
                        }
                        None
                    });
                    let outcome = quietly(&disk, request);
                    look(&disk);
                    assert_eq!(below(&disk, "/apps"), was);
                    let told = |(at, _): &(Place, Why)| at.holds(&place(&format!("{item}/a/bad")));
                    assert!(outcome.left.iter().any(told), "{outcome:?}");
                    // What came back and nobody can know again is told as a copy that is not whole.
                    if parts(&disk).iter().any(|part| part.ends_with("/bad")) {
                        assert_eq!(outcome.unfinished.len(), 1, "{outcome:?}");
                    }
                    if after > 40 {
                        break;
                    }
                }
            }
        }
    }
}

#[test]
fn a_part_that_cannot_be_looked_at_is_told() {
    // The name is lost, and the copy is under its other one again. The disk has an error there.
    for request in BOTH {
        for reason in [Trouble::Damaged, Trouble::NotAnswered] {
            let disk = Memory::new();
            tree(&disk, "/apps/t");
            let request = request(&disk, &["/apps/t"], "/home/me");
            disk.restarts.set(true);
            let part = "/home/me/.t.part-1";
            let mut named = false;
            disk.before(move |disk, call| {
                if matches!(call, Call::RenameNew(..)) {
                    named = true;
                } else if named && disk.meta("/home/me/t").is_some() {
                    disk.restart(HOME, 1);
                }
                let look = matches!(call, Call::Look(at) if at.as_str() == part);
                (named && look).then_some(reason)
            });
            let outcome = quietly(&disk, request);
            assert_eq!(why(&outcome), [("/apps/t", Why::Lost)]);
            assert!(disk.meta(part).is_some());
            assert_eq!(outcome.unfinished, [place(part)]);
        }
    }
}

#[test]
fn an_entry_of_the_copy_that_cannot_be_looked_at_is_a_hole() {
    for request in BOTH {
        for entry in ["b/c.txt", "b", "z.txt"] {
            let disk = Memory::new();
            tree(&disk, "/apps/t");
            let request = request(&disk, &["/apps/t"], "/home/me");
            let was = below(&disk, "/apps/t");
            let bad = Call::Look(place(&format!("/home/me/.t.part-1/{entry}")));
            let mut safe = false;
            disk.before(move |_, call| {
                safe |= is_sync(call);
                (safe && *call == bad).then_some(Trouble::Damaged)
            });
            let outcome = quietly(&disk, request);
            assert_eq!(why(&outcome), [("/apps/t", Why::Lost)], "{entry}");
            assert_eq!(disk.meta("/home/me/t"), None);
            assert_eq!(below(&disk, "/apps/t"), was);
        }
    }
}

#[test]
fn half_a_file_that_comes_back_and_cannot_be_looked_at_gets_no_name() {
    for request in BOTH {
        let disk = Memory::new();
        disk.put("/apps/t/bad", "text");
        disk.put("/apps/t/good", "good");
        let request = request(&disk, &["/apps/t"], "/home/me");
        disk.restarts.set(true);
        let half = "/home/me/.t.part-1/bad";
        let (mut pieces, mut gone) = (0, false);
        disk.before(move |disk, call| {
            pieces += usize::from(matches!(call, Call::Piece(at) if at.as_str() == half));
            if pieces == 2 {
                pieces += 1;
                return Some(Trouble::Damaged);
            }
            let looks = *call == Call::Look(place(half));
            if gone {
                return looks.then_some(Trouble::Damaged);
            }
            if pieces == 3 && disk.meta(half).is_none() && !looks {
                gone = true;
                // The half was removed, and is there again.
                disk.restart(HOME, 1);
                assert!(disk.meta(half).is_some());
            }
            None
        });
        let outcome = quietly(&disk, request);
        assert_eq!(why(&outcome), [("/apps/t", Why::Lost)]);
        assert_eq!(disk.meta("/home/me/t"), None);
        assert_eq!(outcome.unfinished, [place("/home/me/.t.part-1")]);
    }
}

#[test]
fn what_comes_after_a_path_that_is_too_long_is_copied() {
    let disk = Memory::new();
    let deep = format!("t{}", format!("/{}", "x".repeat(200)).repeat(4));
    let long = "l".repeat(150);
    disk.put(&format!("/apps/a/{deep}/{long}"), "long");
    disk.put(&format!("/apps/a/{deep}/z"), "short");
    disk.put("/apps/a/t/z", "last");
    // The folder on top gets a longer name, and nothing in it notices.
    let top = format!("/apps/{}", "a".repeat(70));
    disk.rename("/apps/a", &top);
    let outcome = quietly(&disk, copy(&disk, &[&format!("{top}/t")], "/tmp"));
    let folder = format!("{top}/{deep}");
    assert_eq!(why(&outcome), [(&*folder, Why::Bad(Bad::TooLong))]);
    assert_eq!(disk.text(&format!("/tmp/{deep}/z")).unwrap(), "short");
    assert_eq!(disk.text("/tmp/t/z").unwrap(), "last");
}
