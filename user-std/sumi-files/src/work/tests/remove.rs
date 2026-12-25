//! Deleting for good: only what a person was asked about, and only if it is still that.
use super::*;

#[test]
fn delete_takes_away_what_was_named_and_nothing_else() {
    let disk = Memory::new();
    tree(&disk, "/apps/t");
    disk.link("/apps/t/link", "/apps/u");
    disk.put("/apps/u/file", "text");
    disk.put("/apps/x", "x");
    disk.put("/home/me/x", "x");
    // A folder that cannot be changed, as it is.
    disk.set_mode("/apps/t/b/deep", 0o500);
    disk.set_mode("/apps/t", 0);
    let request = delete(&disk, &["/apps/x", "/home/me/x"]);
    let outcome = quietly(&disk, request);
    assert_eq!((outcome.done, outcome.step), (2, None));
    disk.set_mode("/apps/t", 0o500);
    let outcome = quietly(&disk, delete(&disk, &["/apps/t"]));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    let left: Vec<_> = disk.all().into_keys().collect();
    assert_eq!(
        left,
        ["/apps/", "/apps/u/", "/apps/u/file", "/home/me/", "/tmp/"]
    );
}

#[test]
fn delete_leaves_what_another_volume_shows_and_what_comes_meanwhile() {
    let disk = Memory::new();
    disk.put("/apps/t/a", "a");
    disk.folder("/apps/t/mount");
    disk.put("/tmp/m/file", "on the third volume");
    *disk.alias.borrow_mut() = Some((place("/apps/t/mount"), place("/tmp/m")));
    let outcome = quietly(&disk, delete(&disk, &["/apps/t"]));
    assert_eq!(
        why(&outcome),
        [("/apps/t/mount", trouble(Trouble::NotPossible))]
    );
    assert_eq!(disk.text("/tmp/m/file").unwrap(), "on the third volume");

    let disk = Memory::new();
    disk.put("/apps/t/a", "a");
    disk.put("/apps/t/b", "b");
    let request = delete(&disk, &["/apps/t"]);
    once(&disk, is_removal, |disk| disk.put("/apps/t/new", "new"));
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/apps/t", Why::Changed)]);
    assert_eq!(below(&disk, "/apps/t").len(), 2);
    assert_eq!(disk.text("/apps/t/new").unwrap(), "new");
    // In the Trash the thing stays with its record.
    let disk = Memory::new();
    disk.put("/home/me/t/a", "a");
    quietly(&disk, to_trash(&disk, &["/home/me/t"]));
    let late = format!("{}/new", held_at(&disk, "t"));
    let request = delete_trashed(all_held(&disk));
    once(&disk, is_removal, move |disk| disk.put(&late, "new"));
    assert_eq!(quietly(&disk, request).done, 0);
    assert_eq!(held(&disk)[0].from, Some(place("/home/me/t")));
}

#[test]
fn another_file_is_not_deleted() {
    for folder in [false, true] {
        let disk = Memory::new();
        let put = |disk: &Memory| match folder {
            true => tree(disk, "/apps/x"),
            false => disk.put("/apps/x", "text"),
        };
        put(&disk);
        let request = delete(&disk, &["/apps/x"]);
        disk.take("/apps/x");
        put(&disk);
        let before = disk.all();
        let outcome = quietly(&disk, request.clone());
        assert_eq!(why(&outcome), [("/apps/x", Why::Changed)]);
        assert_eq!(disk.all(), before);
        // Between the first look and the one right before the removal.
        let request = delete(&disk, &["/apps/x"]);
        let mut looks = 0;
        disk.before(move |disk, call| {
            looks += usize::from(*call == Call::Look(place("/apps/x")));
            if looks == 2 {
                looks += 1;
                disk.take("/apps/x");
                disk.put("/apps/x", "theirs");
            }
            None
        });
        assert_eq!(why(&quietly(&disk, request)), [("/apps/x", Why::Changed)]);
        assert_eq!(disk.text("/apps/x").unwrap(), "theirs");
    }
}

#[test]
fn a_deletion_can_be_stopped() {
    let mut kinds = BTreeSet::new();
    for step in 1.. {
        let disk = Memory::new();
        tree(&disk, "/apps/t");
        disk.put("/apps/x", "x");
        let request = delete(&disk, &["/apps/t", "/apps/x"]);
        let cancel = Rc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        disk.before(move |disk, _| {
            stop.fetch_or(disk.calls.borrow().len() == step, Ordering::Relaxed);
            None
        });
        let outcome = run(&disk, request, &Person::nobody(), &cancel, &mut |_| {});
        if disk.calls.borrow().len() < step {
            break;
        }
        let no = trouble(Trouble::Cancelled);
        let left = [("/apps/t", no), ("/apps/x", no)];
        assert_eq!(why(&outcome), left[outcome.done..], "{step}");
        assert_eq!(outcome.cancelled, outcome.done < 2, "{step}");
        for (n, path) in ["/apps/t", "/apps/x"].into_iter().enumerate() {
            assert_eq!(disk.meta(path).is_none(), n < outcome.done, "{step}");
        }
        kinds.insert(outcome.done);
    }
    assert!(kinds.contains(&0) && kinds.contains(&1), "{kinds:?}");
}

#[test]
fn a_deletion_without_an_answer_goes_no_further() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    quietly(&disk, to_trash(&disk, &["/home/me/t"]));
    let request = delete_trashed(all_held(&disk));
    let count = disk.calls.borrow().iter().filter(|c| is_removal(c)).count();
    disk.before(|_, call| is_removal(call).then_some(Trouble::NotAnswered));
    let outcome = quietly(&disk, request);
    assert_eq!((outcome.done, outcome.left.len()), (0, 1));
    let after = disk.calls.borrow().iter().filter(|c| is_removal(c)).count();
    assert_eq!(after, count + 1);
    disk.quiet();
    assert_eq!(held(&disk)[0].from, Some(place("/home/me/t")));
}

#[test]
fn only_what_was_named_goes_for_good() {
    // No other request takes away a file that it did not make, whatever goes wrong.
    for (scene, prepare, answer) in scenes() {
        let disk = Memory::new();
        let request = prepare(&disk);
        let moves_out = matches!(&request, Request::Move { to, items }
            if items.iter().any(|item| item.id.service != to.id.service));
        if moves_out {
            continue;
        }
        let begin = disk.calls.borrow().len();
        go(&disk, request, &Person::always(answer));
        for call in &disk.calls.borrow()[begin..] {
            if let Call::RemoveFile(at) = call {
                assert!(
                    is_record(at.as_str()) || is_part(at.as_str()),
                    "{scene}: {at:?}"
                );
            }
        }
    }
}
