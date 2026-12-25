//! What was replaced comes back if what replaced it lost the name, or one hears where it is.
use super::*;
use crate::disk::memory::{HOME, TMP};

const X: &str = "/home/me/x";
/// Where it is if one item was copied before. Two of them took two numbers.
const HELD: &str = "/home/me/.trash/2/x";
const HELD_LATER: &str = "/home/me/.trash/3/x";

type Make = fn(&Memory, &[&str], &str) -> Request;

/// Each way to a new name, and from where: a copy, a move to another volume, and one within it.
const WAYS: [(Make, &str); 3] = [
    (copy, "/apps/a/x"),
    (moving, "/apps/a/x"),
    (moving, "/home/me/a/x"),
];

fn gives(call: &Call) -> bool {
    matches!(call, Call::RenameNew(from, to) if to.as_str() == X && !place(TRASH).holds(from))
}

/// Runs `before` at each step after the one that gives the copy its name.
fn after_the_name(disk: &Memory, mut before: impl FnMut(&Memory, usize, &Call) + 'static) {
    let mut since = None;
    disk.before(move |disk, call| {
        if let Some(since) = &mut since {
            *since += 1;
            before(disk, *since, call);
        } else if gives(call) {
            since = Some(0);
        }
        None
    });
}

#[test]
fn what_was_replaced_comes_back_if_the_new_name_is_lost() {
    for (make, from) in WAYS {
        let disk = Memory::new();
        disk.put(from, "new");
        disk.put(X, "old");
        let request = make(&disk, &[from], "/home/me");
        disk.restarts.set(true);
        after_the_name(&disk, |disk, since, _| {
            if since == 1 {
                disk.restart(HOME, 1);
            }
        });
        let outcome = go(&disk, request, &Person::always(Replace));
        assert_eq!(why(&outcome), [(from, Why::Lost)]);
        assert_eq!((outcome.done, outcome.elsewhere), (0, vec![]));
        assert_eq!(disk.text(X).unwrap(), "old", "{from}");
        assert_eq!(disk.text(from).unwrap(), "new");
        assert_eq!(parts(&disk), Vec::<String>::new());
    }
}

#[test]
fn what_was_replaced_is_never_in_the_trash_alone_and_untold() {
    // The service loses changes once or twice, at any two steps after the name.
    for (make, from) in WAYS {
        for back in [1, 2, 3, 4, 6] {
            for (first, second) in (1..14).flat_map(|n| (n..14).map(move |m| (n, m))) {
                let disk = Memory::new();
                disk.put(from, "new");
                disk.put(X, "old");
                let request = make(&disk, &[from], "/home/me");
                disk.restarts.set(true);
                after_the_name(&disk, move |disk, since, _| {
                    if since == first || since == second {
                        disk.restart(HOME, back);
                    }
                });
                let outcome = go(&disk, request, &Person::always(Replace));
                let at = format!("{from}, {back} at {first} and {second}: {outcome:?}");
                let now = disk.text(X);
                let told = outcome.elsewhere == [place(HELD)];
                assert!(now.is_some() || told, "{at}");
                let held = disk.text(HELD).is_some();
                assert_eq!(held, now.as_deref() != Some("old"), "{at}");
                assert_eq!(outcome.done == 1, now.as_deref() == Some("new"), "{at}");
            }
        }
    }
}

#[test]
fn what_was_replaced_does_not_come_back_over_something_else() {
    for (make, from) in WAYS {
        for theirs in [true, false] {
            let disk = Memory::new();
            disk.put(from, "new");
            disk.put(X, "old");
            let request = make(&disk, &[from], "/home/me");
            disk.restarts.set(true);
            let mut since = None;
            disk.before(move |disk, call| {
                let back = matches!(call, Call::RenameNew(at, _) if at.as_str() == HELD);
                if back && theirs {
                    disk.put(X, "theirs");
                } else if back {
                    return Some(Trouble::NotAllowed);
                }
                if since.is_none() && gives(call) {
                    since = Some(());
                } else if since.take().is_some() {
                    disk.restart(HOME, 1);
                }
                None
            });
            let outcome = go(&disk, request, &Person::always(Replace));
            let now = disk.text(X);
            assert_eq!(now.as_deref(), theirs.then_some("theirs"));
            assert_eq!(disk.text(HELD).unwrap(), "old");
            assert_eq!(why(&outcome), [(from, Why::Lost)]);
            assert_eq!(outcome.elsewhere, [place(HELD)]);
        }
    }
}

#[test]
fn nobody_knows_about_the_new_name_so_the_old_one_is_told() {
    for (make, from) in WAYS {
        for reason in [Trouble::NotAnswered, Trouble::Damaged] {
            let disk = Memory::new();
            disk.put(from, "new");
            disk.put(X, "old");
            let request = make(&disk, &[from], "/home/me");
            let mut named = false;
            disk.before(move |_, call| {
                named |= gives(call);
                let look = matches!(call, Call::Look(at) if at.as_str() == X);
                (named && look).then_some(reason)
            });
            let outcome = go(&disk, request, &Person::always(Replace));
            assert_eq!(outcome.done, 0);
            assert!(outcome.left.iter().all(|(_, why)| *why == trouble(reason)));
            assert_eq!(outcome.elsewhere, [place(HELD)]);
            assert_eq!(disk.text(X).unwrap(), "new");
        }
    }
}

#[test]
fn what_replaced_something_keeps_its_name_after_the_end() {
    // Else the old file would be in the Trash, nothing would have its name, and nobody would hear.
    for (make, from) in WAYS {
        for back in 1..6 {
            let disk = Memory::new();
            disk.put(from, "new");
            disk.put(X, "old");
            let request = make(&disk, &[from], "/home/me");
            disk.restarts.set(true);
            let outcome = go(&disk, request, &Person::always(Replace));
            assert_eq!((outcome.done, outcome.elsewhere), (1, vec![]));
            disk.restart(HOME, back);
            assert_eq!(disk.text(X).unwrap(), "new", "{from}, {back}");
            assert_eq!(disk.text(HELD).unwrap(), "old");
        }
    }
}

#[test]
fn both_does_not_name_what_went_back() {
    // The new name is lost, and one of the next looks at it ends with an error.
    for (make, from) in WAYS {
        for bad in 1..8 {
            let disk = Memory::new();
            disk.put(from, "new");
            disk.put(X, "old");
            let request = make(&disk, &[from], "/home/me");
            disk.restarts.set(true);
            // How many looks at the name there were since it was lost.
            let (mut named, mut looks) = (false, None);
            disk.before(move |disk, call| {
                if named && looks.is_none() {
                    disk.restart(HOME, 1);
                    looks = Some(0);
                }
                named |= gives(call);
                let look = *call == Call::Look(place(X));
                let looks = looks.as_mut()?;
                *looks += usize::from(look);
                (look && *looks == bad).then_some(Trouble::Damaged)
            });
            let outcome = go(&disk, request, &Person::always(Replace));
            let at = format!("{from}, look {bad}: {outcome:?}");
            for (item, copy) in &outcome.both {
                assert_eq!(item.as_str(), from, "{at}");
                assert_eq!(disk.text(copy.as_str()).as_deref(), Some("new"), "{at}");
            }
        }
    }
}

#[test]
fn what_went_back_after_all_is_not_told() {
    // Folders, so nothing makes their names safe. A look at the new name ends with an error, so
    // nobody knows whether `old` belongs in the Trash. Then its way there is taken back.
    let items = ["/home/me/a/x", "/home/me/a/y"];
    let (mut told, mut again) = (0, 0);
    for bad in 1..4 {
        for (step, back) in (1..20).flat_map(|step| (1..8).map(move |back| (step, back))) {
            let disk = Memory::new();
            for item in items {
                disk.folder(item);
            }
            disk.put(X, "old");
            let request = moving(&disk, &items, "/home/me");
            disk.restarts.set(true);
            let (mut since, mut looks) = (None, 0);
            disk.before(move |disk, call| {
                let Some(since) = &mut since else {
                    since = gives(call).then_some(0);
                    return None;
                };
                *since += 1;
                if *since == step {
                    disk.restart(HOME, back);
                }
                let look = *call == Call::Look(place(X));
                looks += usize::from(look);
                (look && looks == bad).then_some(Trouble::Damaged)
            });
            let outcome = go(&disk, request, &Person::always(Replace));
            let at = format!("look {bad}, {back} at {step}: {outcome:?}");
            for held in &outcome.elsewhere {
                assert!(disk.text(held.as_str()).is_some(), "{at}");
            }
            told += outcome.elsewhere.len();
            again += usize::from(disk.text(X).is_some());
        }
    }
    assert!(told > 0 && again > 0);
}

#[test]
fn an_item_that_was_replaced_by_the_next_one_can_be_lost_with_it() {
    // Both are renames on one volume, and nothing is brought to the disk between them.
    let items = ["/home/me/a/x", "/home/me/b/x"];
    for back in 1..14 {
        for first in 1..30 {
            let disk = Memory::new();
            disk.put(items[0], "first");
            disk.put(items[1], "second");
            disk.put(X, "old");
            let request = moving(&disk, &items, "/home/me");
            disk.restarts.set(true);
            after_the_name(&disk, move |disk, since, _| {
                if since == first {
                    disk.restart(HOME, back);
                }
            });
            let outcome = go(&disk, request, &Person::always(Replace));
            let at = format!("{back} at {first}: {outcome:?}\n{:#?}", disk.all());
            for item in items {
                let told = outcome.left.iter().any(|(at, _)| at.as_str() == item);
                assert_eq!(disk.text(item).is_some(), told, "{at}");
            }
            assert_eq!(outcome.done + outcome.left.len(), 2, "{at}");
            assert!(
                disk.text(X).is_some() || !outcome.elsewhere.is_empty(),
                "{at}"
            );
            for held in &outcome.elsewhere {
                assert!(disk.text(held.as_str()).is_some(), "{at}");
            }
        }
    }
}

#[test]
fn what_is_in_the_trash_by_right_is_not_told() {
    let items = ["/apps/a/x", "/apps/b/x", "/apps/c/x"];
    for make in [copy as Make, moving] {
        let disk = Memory::new();
        disk.put(X, "old");
        for item in items {
            disk.put(item, item);
        }
        let request = make(&disk, &items, "/home/me");
        let outcome = go(&disk, request, &Person::always(Replace));
        assert_eq!((outcome.done, outcome.left), (3, vec![]));
        assert_eq!(outcome.elsewhere, []);
        assert_eq!(disk.text(X).unwrap(), items[2]);
    }
}

#[test]
fn only_a_file_can_be_half_there() {
    for make in [copy as Make, moving] {
        let disk = Memory::new();
        disk.folder("/apps/t/a/b");
        disk.other("/apps/t/a/pipe");
        let request = make(&disk, &["/apps/t"], TMP);
        let outcome = quietly(&disk, request);
        let refused = trouble(Trouble::NotPossible);
        assert_eq!(why(&outcome), [("/apps/t/a/pipe", refused)]);
        assert!(disk.meta("/tmp/t/a/b").is_some());
        assert!(disk.meta("/apps/t/a/b").is_some());
    }
}

#[test]
fn a_folder_that_gets_no_copy_names_the_files_that_are_why() {
    for make in [copy as Make, moving] {
        let disk = Memory::new();
        disk.put("/apps/s", "text");
        disk.put("/apps/t/a/bad", "text");
        disk.put("/apps/t/a/worse", "text");
        disk.put("/apps/u", "text");
        let request = make(&disk, &["/apps/s", "/apps/t", "/apps/u"], TMP);
        disk.before(|_, call| {
            let bad = matches!(call, Call::CopyFile(at, _) if at.as_str().contains("/a/"));
            bad.then_some(Trouble::Damaged)
        });
        let outcome = quietly(&disk, request);
        let damaged = trouble(Trouble::Damaged);
        let left = ["/apps/t", "/apps/t/a/bad", "/apps/t/a/worse"].map(|at| (at, damaged));
        assert_eq!(why(&outcome), left);
        assert_eq!(outcome.done, 2);
        assert_eq!(disk.meta("/tmp/t"), None);
        assert_eq!(parts(&disk), Vec::<String>::new());
    }
}

#[test]
fn a_sync_that_fails_makes_nothing_safe() {
    // Between the two, somebody renames the file that is to be brought to the disk, or none can be.
    // Later the service loses its last changes.
    for (one, back) in [(true, 4), (true, 1), (true, 9999), (false, 4), (false, 40)] {
        let disk = Memory::new();
        let from = |n| format!("/home/me/from/{n:04}");
        let all = NAMED + 1;
        for n in 0..all {
            disk.put(&from(n), "text");
        }
        disk.folder("/home/me/to");
        let items: Vec<_> = (0..all).map(from).collect();
        let items: Vec<_> = items.iter().map(String::as_str).collect();
        let request = moving(&disk, &items, "/home/me/to");
        disk.keep();
        disk.restarts.set(true);
        let mut renamed = false;
        let mut lost = false;
        disk.before(move |disk, call| {
            if let Call::Sync(at) = call {
                if one && !renamed {
                    renamed = true;
                    disk.rename(at.as_str(), "/home/me/to/theirs");
                }
                if !one {
                    return Some(Trouble::Damaged);
                }
            }
            let last = Call::Look(place(&format!("/home/me/to/{:04}", all - 1)));
            let named = disk.meta(&format!("/home/me/to/{:04}", all - 1)).is_some();
            if *call == last && named && !lost {
                lost = true;
                disk.restart(HOME, back);
            }
            None
        });
        let outcome = quietly(&disk, request);
        let mut there = 0;
        for n in 0..all {
            let done = disk.meta(&format!("/home/me/to/{n:04}")).is_some();
            there += usize::from(done);
            let told = outcome.left.contains(&(place(&from(n)), Why::Lost));
            assert_ne!(done, told, "{n}, {one}, {back}");
        }
        assert_eq!(outcome.done, there);
        assert!(there < all);
        // It does not try each of a thousand files on a bad disk.
        let calls = disk.calls.borrow();
        assert!(calls.iter().filter(|call| is_sync(call)).count() < 5);
    }
}

#[test]
fn what_went_back_and_got_another_name_is_not_in_the_trash() {
    for (make, from) in WAYS {
        let disk = Memory::new();
        disk.put(from, "new");
        disk.put(X, "old");
        let request = make(&disk, &[from], "/home/me");
        disk.restarts.set(true);
        let mut back = false;
        after_the_name(&disk, move |disk, since, call| {
            if since == 1 {
                disk.restart(HOME, 1);
            }
            // Somebody finds it, and calls it something else.
            if back && matches!(call, Call::Look(at) if at.as_str() == X) {
                back = false;
                disk.rename(X, "/home/me/y");
            }
            back |= matches!(call, Call::RenameNew(at, _) if at.as_str() == HELD);
        });
        let outcome = go(&disk, request, &Person::always(Replace));
        assert_eq!(why(&outcome), [(from, Why::Lost)]);
        assert_eq!(outcome.elsewhere, []);
        assert_eq!(disk.text("/home/me/y").unwrap(), "old");
    }
}

#[test]
fn a_copy_that_comes_back_is_in_two_places_again() {
    // The first file cannot go. The second one replaces its copy and is lost. The copy goes back,
    // and that can be lost too.
    for twice in [false, true] {
        let disk = Memory::new();
        let request = staying(&disk, &["/apps/a/x", "/apps/b/x"]);
        disk.restarts.set(true);
        let (mut names, mut back) = (0, 0);
        disk.before(move |disk, call| {
            if names == 2 {
                names += 1;
                disk.restart(HOME, 1);
            }
            names += usize::from(gives(call));
            // The first step after it, when its record and folder in the Trash are gone too.
            if twice && back == 3 {
                disk.restart(HOME, 3);
            }
            let goes = matches!(call, Call::RenameNew(at, _) if at.as_str() == HELD_LATER);
            back += usize::from(goes || back > 0);
            None
        });
        let outcome = go(&disk, request, &Person::always(Replace));
        let refused = trouble(Trouble::NotAllowed);
        assert_eq!(
            why(&outcome),
            [("/apps/a/x", refused), ("/apps/b/x", Why::Lost)]
        );
        let at = if twice { HELD_LATER } else { X };
        assert_eq!(disk.text(at).unwrap(), "first");
        let both = (!twice).then(|| (place("/apps/a/x"), place(X)));
        assert_eq!(outcome.both, Vec::from_iter(both));
        assert_eq!(
            outcome.elsewhere,
            Vec::from_iter(twice.then(|| place(HELD_LATER)))
        );
    }
}

#[test]
fn what_went_back_in_between_is_looked_for_until_the_end() {
    // There are more items than are kept in mind. Somebody takes the copy that replaced `x` away
    // when the others were made safe, so `x` goes back. That is lost at the end.
    let disk = Memory::new();
    disk.put(X, "old");
    disk.put("/home/me/from/x", "new");
    let from = |n| format!("/home/me/from/{n:04}");
    let mut items: Vec<_> = (1..NAMED).map(from).collect();
    items.push("/home/me/from/x".into());
    items.push(from(NAMED));
    for item in &items {
        disk.put(item, item);
    }
    let items: Vec<_> = items.iter().map(String::as_str).collect();
    let request = moving(&disk, &items, "/home/me");
    disk.restarts.set(true);
    let (mut safe, mut taken, mut lost) = (false, false, false);
    let last = format!("/home/me/{NAMED:04}");
    disk.before(move |disk, call| {
        if safe && !taken {
            taken = true;
            disk.rename(X, "/home/me/theirs");
        }
        safe |= is_sync(call);
        if is_sync(call) && disk.meta(&last).is_some() && !lost {
            lost = true;
            // The name, the record and the folder in the Trash, and that `x` went back.
            disk.restart(HOME, 4);
        }
        None
    });
    let outcome = go(&disk, request, &Person::always(Replace));
    assert_eq!(disk.text(HELD).unwrap(), "old");
    assert_eq!(disk.meta(X), None);
    assert_eq!(outcome.elsewhere, [place(HELD)]);
    assert_eq!(outcome.done, NAMED - 1);
}

/// Moves files called `x` into the home, one after the other. None can go from its old place.
fn staying(disk: &Memory, items: &[&str]) -> Request {
    disk.put("/apps/a/x", "first");
    disk.put("/apps/b/x", "second");
    let request = moving(disk, items, "/home/me");
    for folder in ["/apps/a", "/apps/b"] {
        disk.set_mode(folder, 0o500);
    }
    request
}

#[test]
fn a_copy_that_stays_in_the_trash_is_not_told_in_both() {
    let disk = Memory::new();
    let request = staying(&disk, &["/apps/a/x", "/apps/b/x"]);
    let mut held = false;
    disk.before(move |_, call| {
        // The second one does not get the name, and the first one not its own again.
        let refused = held && matches!(call, Call::RenameNew(..));
        held |= matches!(call, Call::RenameNew(_, to) if place(TRASH).holds(to));
        refused.then_some(Trouble::NotAllowed)
    });
    let outcome = go(&disk, request, &Person::always(Replace));
    assert_eq!(disk.text(HELD_LATER).unwrap(), "first");
    assert_eq!(
        (outcome.both, outcome.elsewhere),
        (vec![], vec![place(HELD_LATER)])
    );
}

#[test]
fn both_has_the_item_whose_copy_it_is() {
    // Somebody takes the first copy away, and the second one gets the free name. That comes at
    // once, or when the first one is no longer kept in mind.
    for between in [0, NAMED] {
        for second_stays in [true, false] {
            let disk = Memory::new();
            let from = |n| format!("/apps/c/{n:04}");
            let others: Vec<_> = (0..between).map(from).collect();
            for other in &others {
                disk.put(other, "text");
            }
            let mut items = vec!["/apps/a/x"];
            items.extend(others.iter().map(String::as_str));
            items.push("/apps/b/x");
            let request = staying(&disk, &items);
            if !second_stays {
                disk.set_mode("/apps/b", 0o700);
            }
            let second = Call::Look(place("/apps/b/x"));
            once(&disk, move |call| *call == second, |disk| disk.take(X));
            let outcome = quietly(&disk, request);
            assert_eq!(disk.text(X).unwrap(), "second");
            let both = second_stays.then(|| (place("/apps/b/x"), place(X)));
            assert_eq!(outcome.both, Vec::from_iter(both), "{between}");
        }
    }
}
