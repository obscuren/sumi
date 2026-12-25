//! The Trash: what goes in, what comes out, and what goes for good.
use super::*;
use crate::{
    disk::memory::{HOME, TMP},
    work::{
        Bin,
        trash::{
            HomeTrash, Listed, State, TrashId, can_hold, protects_item, protects_target, record,
            state,
        },
    },
};

fn put_back(items: Vec<InTrash>) -> Request {
    Request::PutBack { items }
}

/// What the Trash has at its first level.
fn top(disk: &Memory) -> Vec<String> {
    let names = below(disk, TRASH).into_keys();
    names
        .filter(|path| !path.is_empty() && path.trim_end_matches('/').matches('/').count() == 0)
        .collect()
}

fn into_trash(call: &Call) -> bool {
    matches!(call, Call::RenameNew(_, to) if place(TRASH).holds(to))
}

/// The text of a record beside the thing `at` in the Trash.
fn record_of(at: &str) -> String {
    let (folder, _) = at.rsplit_once('/').unwrap();
    format!("{folder}.from")
}

#[test]
fn what_goes_to_the_trash_comes_back_as_it_was() {
    let disk = Memory::new();
    tree(&disk, "/home/me/a/t");
    disk.put("/home/me/a/x", "text");
    disk.link("/home/me/a/link", "/home/me/a/t");
    disk.set_mode("/home/me/a/t", 0o555);
    let before = disk.all();
    let ids = ["link", "t", "x"].map(|name| disk.item(&format!("/home/me/a/{name}")).id);
    let paths = ["/home/me/a/t", "/home/me/a/x", "/home/me/a/link"];
    let outcome = quietly(&disk, to_trash(&disk, &paths));
    assert_eq!((outcome.done, outcome.left), (3, vec![]));
    assert_eq!(below(&disk, "/home/me/a").len(), 1);
    // Nobody else can look into it.
    assert_eq!(disk.meta(TRASH).unwrap().1.mode, 0o700);
    let all = held(&disk);
    let names: Vec<_> = all.iter().map(|one| &*one.name).collect();
    assert_eq!(names, ["link", "t", "x"]);
    for (one, id) in all.iter().zip(ids) {
        let from = format!("/home/me/a/{}", one.name);
        assert_eq!(one.from, Some(place(&from)));
        assert_eq!((one.meta.id, one.item().what), (id, id));
        // Not before this test was written.
        assert!(one.when_ns.unwrap() > 1_700_000_000_000_000_000);
    }
    assert_eq!(all[1].kind, Kind::Folder);
    let keys: BTreeSet<_> = all.iter().map(|one| one.key).collect();
    assert_eq!(keys.len(), 3);
    let outcome = quietly(&disk, put_back(all_held(&disk)));
    assert_eq!((outcome.done, outcome.left), (3, vec![]));
    assert_eq!((outcome.elsewhere, outcome.step), (vec![], None));
    let mut now = disk.all();
    assert_eq!(now.remove(&format!("{TRASH}/")), Some(String::new()));
    assert_eq!(now, before);
}

#[test]
fn what_cannot_go_to_the_trash_is_never_deleted_without_a_question() {
    let spoils: [(&str, Does); 7] = [
        ("/tmp/x", |_| {}),
        ("/apps/x", |_| {}),
        ("/home/me/x", |disk| disk.put(TRASH, "a file")),
        ("/home/me/x", |disk| disk.link(TRASH, "/tmp")),
        ("/home/me/x", |disk| {
            disk.folder(TRASH);
            disk.set_mode(TRASH, 0o755);
        }),
        ("/home/me/x", |disk| disk.set_mode(HOME, 0o555)),
        ("/home/me/x", |disk| {
            disk.folder(TRASH);
            disk.set_mode(TRASH, 0o700);
            disk.give_away(TRASH);
        }),
    ];
    for (n, (path, spoil)) in spoils.into_iter().enumerate() {
        for folder in [false, true] {
            let disk = Memory::new();
            if folder {
                tree(&disk, path);
            } else {
                disk.put(path, "text");
            }
            spoil(&disk);
            let before = disk.all();
            let item = disk.item(path);
            assert!(!can_hold(&disk, &item), "{n}");
            let outcome = quietly(&disk, to_trash(&disk, &[path]));
            assert_eq!((outcome.done, outcome.left.len()), (0, 1), "{n}");
            assert_eq!(outcome.left[0].0, item.place);
            assert!(matches!(
                outcome.left[0].1,
                Why::Trouble(Trouble::NotPossible | Trouble::NotAllowed)
            ));
            assert_eq!(outcome.step, None);
            assert_eq!(disk.all(), before, "{n}");
            assert!(!disk.calls.borrow().iter().any(is_removal));
        }
    }
}

#[test]
fn a_trash_that_is_a_file_or_another_users_is_no_trash() {
    let spoils: [(State, Does); 10] = [
        (State::NoFolder, |disk| disk.put(TRASH, "a file")),
        (State::NoFolder, |disk| disk.link(TRASH, "/tmp")),
        // Open to all, it could be anybody's.
        (State::WrongMode, |disk| {
            disk.folder(TRASH);
            disk.set_mode(TRASH, 0o777);
            disk.give_away(TRASH);
        }),
        (State::Closed, |disk| {
            disk.folder(TRASH);
            disk.set_mode(TRASH, 0o700);
            disk.give_away(TRASH);
        }),
        // Its own mode shuts out this user. No service tells that from the one before.
        (State::Closed, |disk| {
            disk.folder(TRASH);
            disk.set_mode(TRASH, 0);
        }),
        // It is on another volume.
        (State::NotInHome, |disk| {
            disk.folder("/tmp/t");
            disk.set_mode("/tmp/t", 0o700);
            *disk.alias.borrow_mut() = Some((place(TRASH), place("/tmp/t")));
        }),
        // This user's own, but not as Files makes it.
        (State::WrongMode, |disk| {
            disk.folder(TRASH);
            disk.set_mode(TRASH, 0o755);
        }),
        // Somebody of its group can read in it, or write.
        (State::WrongMode, |disk| {
            disk.folder(TRASH);
            disk.set_mode(TRASH, 0o750);
        }),
        (State::WrongMode, |disk| {
            disk.folder(TRASH);
            disk.set_mode(TRASH, 0o770);
        }),
        (State::HomeClosed, |disk| disk.set_mode(HOME, 0o500)),
    ];
    for (n, (what, spoil)) in spoils.into_iter().enumerate() {
        let disk = Memory::new();
        disk.put("/home/me/x", "old");
        disk.put("/apps/x", "new");
        assert!(can_hold(&disk, &disk.item("/home/me/x")));
        assert_eq!(state(&disk), Ok(State::NotYet));
        spoil(&disk);
        assert_eq!(state(&disk), Ok(what), "{n}");
        let now = disk.all();
        assert!(!can_hold(&disk, &disk.item("/home/me/x")), "{n}");
        // One that is there is not shown as empty.
        assert!(list(&disk, &never()).is_err(), "{n}");
        // Nor does anybody make it right, or delete instead.
        let outcome = quietly(&disk, to_trash(&disk, &["/home/me/x"]));
        let why = match what {
            State::Closed | State::HomeClosed => Trouble::NotAllowed,
            _ => Trouble::NotPossible,
        };
        assert_eq!(outcome.left, [(place("/home/me/x"), why.into())], "{n}");
        assert_eq!(disk.all(), now, "{n}");
        assert_eq!(state(&disk), Ok(what), "{n}");
        // So nothing can be replaced.
        let person = Person::always(Skip);
        go(&disk, copy(&disk, &["/apps/x"], HOME), &person);
        assert!(!person.asked.borrow()[0].replace, "{n}");
    }
    // Nobody can say whether one is there.
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    quietly(&disk, to_trash(&disk, &["/home/me/x"]));
    disk.set_mode(HOME, 0o600);
    assert_eq!(state(&disk), Ok(State::HomeClosed));
    assert_eq!(list(&disk, &never()), Err(Trouble::NotAllowed));
    // One that is not there yet has nothing in it.
    assert_eq!(list(&Memory::new(), &never()), Ok(Listed::default()));
    // And one that is right.
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    quietly(&disk, to_trash(&disk, &["/home/me/x"]));
    assert_eq!(state(&disk), Ok(State::Ready));
    // Its mode is all that has to be put right.
    disk.set_mode(TRASH, 0o755);
    assert_eq!(state(&disk), Ok(State::WrongMode));
    disk.set_mode(TRASH, 0o700);
    assert_eq!(held(&disk).len(), 1);
}

#[test]
fn an_item_without_a_record_is_still_shown() {
    let disk = Memory::new();
    disk.put("/home/me/a/x", "text");
    quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
    disk.take(&record_of(&held_at(&disk, "x")));
    let all = held(&disk);
    assert_eq!(
        (&*all[0].name, &all[0].from, all[0].when_ns),
        ("x", &None, None)
    );
    let outcome = quietly(&disk, put_back(all_held(&disk)));
    assert_eq!((outcome.done, outcome.left), (1, vec![]));
    assert_eq!(outcome.elsewhere, [place("/home/me/x")]);
    assert_eq!(disk.text("/home/me/x").unwrap(), "text");
    assert_eq!(top(&disk), Vec::<String>::new());
}

#[test]
fn an_item_that_says_nothing_of_itself_is_shown_and_left_alone() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    quietly(&disk, to_trash(&disk, &["/home/me/x"]));
    let at = held_at(&disk, "x");
    let look = Call::Look(place(&at));
    disk.before(move |_, call| (*call == look).then_some(Trouble::NotAllowed));
    let all = held(&disk);
    assert_eq!((all.len(), &*all[0].name), (1, "x"));
    for request in [put_back(all_held(&disk)), delete_trashed(all_held(&disk))] {
        let outcome = quietly(&disk, request);
        assert_eq!((outcome.done, outcome.left.len()), (0, 1));
        assert_eq!(disk.text(&at).unwrap(), "text");
    }
}

#[test]
fn a_record_without_an_item_is_not_shown() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    quietly(&disk, to_trash(&disk, &["/home/me/x"]));
    let at = held_at(&disk, "x");
    disk.take(&at);
    assert_eq!(held(&disk), []);
    let (folder, _) = at.rsplit_once('/').unwrap();
    disk.take(folder);
    assert_eq!(held(&disk), []);
    // Nor is anything that the Trash did not make.
    disk.put(&format!("{TRASH}/note"), "text");
    disk.put(&format!("{TRASH}/00a/x"), "text");
    disk.put(&format!("{TRASH}/A/x"), "text");
    disk.put(&format!("{TRASH}/12345678123456781/x"), "text");
    disk.put(&format!("{TRASH}/b"), "a file");
    assert_eq!(held(&disk), []);
}

#[test]
fn an_old_record_is_never_used_for_another_item() {
    // It stops after each step of a way out, and then something else gets the same number, if that
    // is free.
    for request in [put_back as fn(_) -> _, delete_trashed] {
        for stop in 0.. {
            let disk = Memory::new();
            disk.put("/home/me/a/x", "old");
            disk.put("/home/me/b/x", "new");
            disk.random.set(Some(7));
            quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
            assert_eq!(held(&disk)[0].id, TrashId(7));
            let steps = disk.calls.borrow().len();
            let request = request(all_held(&disk));
            let steps = steps + disk.calls.borrow().len() - steps;
            disk.stop.set(Some(steps + stop));
            quietly(&disk, request);
            let ended = disk.calls.borrow().len() < steps + stop;
            disk.quiet();
            disk.random.set(Some(7));
            let outcome = quietly(&disk, to_trash(&disk, &["/home/me/b/x"]));
            assert_eq!((outcome.done, outcome.left), (1, vec![]), "{stop}");
            let new: Vec<_> = held(&disk);
            let new: Vec<_> = new.iter().filter(|one| one.meta.size == 3).collect();
            for one in new {
                let at = format!("{TRASH}/{:x}/x", one.id.0);
                let own = match &*disk.text(&at).unwrap() {
                    "new" => "/home/me/b/x",
                    _ => "/home/me/a/x",
                };
                // The other one can have lost its record. That is another thing.
                let from = one.from.as_ref().map(Place::as_str);
                assert!(from == Some(own) || from.is_none() && own != "/home/me/b/x");
            }
            assert!(disk.meta("/home/me/b/x").is_none());
            if ended {
                assert!(stop > 4, "{stop}");
                break;
            }
        }
    }
}

#[test]
fn a_number_whose_record_is_there_already_is_left_as_it_was() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    disk.folder(TRASH);
    disk.set_mode(TRASH, 0o700);
    disk.random.set(Some(7));
    for number in [7, 8] {
        disk.put(&format!("{TRASH}/{number}.from"), "an old record");
    }
    disk.folder(&format!("{TRASH}/9"));
    assert_eq!(quietly(&disk, to_trash(&disk, &["/home/me/x"])).done, 1);
    // No empty folder is left of the numbers that it tried.
    assert_eq!(top(&disk), ["7.from", "8.from", "9/", "a.from", "a/"]);
    assert_eq!(disk.text(&format!("{TRASH}/a/x")).unwrap(), "text");
}

#[test]
fn two_files_of_one_name_both_come_back() {
    let disk = Memory::new();
    disk.put("/home/me/a/x", "a");
    disk.put("/home/me/b/x", "b");
    let before = below(&disk, HOME);
    let request = to_trash(&disk, &["/home/me/a/x", "/home/me/b/x"]);
    assert_eq!(quietly(&disk, request).done, 2);
    // One after the other from the same place, too.
    disk.put("/home/me/a/x", "c");
    assert_eq!(quietly(&disk, to_trash(&disk, &["/home/me/a/x"])).done, 1);
    let all = held(&disk);
    assert_eq!(all.len(), 3);
    let first_two = all
        .iter()
        .filter(|one| disk.text(&format!("{TRASH}/{:x}/x", one.id.0)).unwrap() != "c");
    let first_two = first_two.map(Trashed::item).collect();
    assert_eq!(quietly(&disk, put_back(first_two)).done, 2);
    let mut now = below(&disk, HOME);
    now.retain(|path, _| !path.starts_with(".trash"));
    assert_eq!(now, before);
    assert_eq!(held(&disk).len(), 1);
}

#[test]
fn put_back_does_not_replace_what_came_since() {
    for folder in [false, true] {
        let disk = Memory::new();
        disk.put("/home/me/a/x", "mine");
        quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
        if folder {
            disk.folder("/home/me/a/x");
        } else {
            disk.put("/home/me/a/x", "theirs");
        }
        let before = disk.all();
        let number = held(&disk)[0].id.0;
        let outcome = quietly(&disk, put_back(all_held(&disk)));
        let left = format!("{TRASH}/{number:x}");
        assert_eq!(why(&outcome), [(&*left, trouble(Trouble::Exists))]);
        assert_eq!(
            TrashId::of(&place(HOME), &outcome.left[0].0),
            Some(TrashId(number))
        );
        assert_eq!(disk.all(), before);
        // Nor in the home, if the folder is gone.
        disk.take("/home/me/a");
        disk.put("/home/me/x", "theirs");
        let before = disk.all();
        let outcome = quietly(&disk, put_back(all_held(&disk)));
        assert_eq!(why(&outcome), [(&*left, trouble(Trouble::Exists))]);
        assert_eq!((outcome.elsewhere, disk.all()), (vec![], before));
    }
}

#[test]
fn put_back_goes_to_the_home_when_the_folder_is_gone_and_says_so() {
    let gone: [Does; 3] = [
        |disk| disk.take("/home/me/a"),
        |disk| {
            disk.take("/home/me/a");
            disk.put("/home/me/a", "a file now");
        },
        // Something else is there now, on another volume.
        |disk| *disk.alias.borrow_mut() = Some((place("/home/me/a"), place("/tmp"))),
    ];
    for gone in gone {
        let disk = Memory::new();
        disk.put("/home/me/a/x", "text");
        quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
        gone(&disk);
        let outcome = quietly(&disk, put_back(all_held(&disk)));
        assert_eq!((outcome.done, outcome.left), (1, vec![]));
        assert_eq!(outcome.elsewhere, [place("/home/me/x")]);
        assert_eq!(disk.text("/home/me/x").unwrap(), "text");
        assert_eq!(top(&disk), Vec::<String>::new());
    }
    // If nobody can say whether it is there, it stays.
    let disk = Memory::new();
    disk.put("/home/me/a/x", "text");
    quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
    let request = put_back(all_held(&disk));
    let folder = Call::Look(place("/home/me/a"));
    disk.before(move |_, call| (*call == folder).then_some(Trouble::Damaged));
    let outcome = quietly(&disk, request);
    assert_eq!(
        (outcome.done, outcome.left[0].1),
        (0, trouble(Trouble::Damaged))
    );
    assert_eq!(held(&disk).len(), 1);
}

#[test]
fn a_folder_and_what_was_in_it_come_back_in_any_order() {
    for turned in [false, true] {
        let disk = Memory::new();
        disk.put("/home/me/a/b/x", "x");
        disk.put("/home/me/a/y", "y");
        let before = below(&disk, HOME);
        for path in ["/home/me/a/b/x", "/home/me/a/b", "/home/me/a"] {
            quietly(&disk, to_trash(&disk, &[path]));
        }
        let mut items = all_held(&disk);
        if turned {
            items.reverse();
        }
        let outcome = quietly(&disk, put_back(items));
        assert_eq!((outcome.done, outcome.elsewhere), (3, vec![]));
        let mut now = below(&disk, HOME);
        now.remove(".trash/");
        assert_eq!(now, before);
    }
}

#[test]
fn a_path_with_a_line_break_comes_back() {
    let long = "\n".repeat(255);
    let names = ["a\nb", "a\\nb", "\r\n\\", "\\", "ü \u{202e}", "n", &long];
    for folder in names {
        let disk = Memory::new();
        let at = format!("/home/me/{folder}/{folder}");
        disk.put(&at, "text");
        assert_eq!(quietly(&disk, to_trash(&disk, &[&at])).done, 1);
        let text = disk.text(&record_of(&held_at(&disk, folder))).unwrap();
        assert_eq!(text.lines().count(), 3, "{text:?}");
        assert_eq!(held(&disk)[0].from, Some(place(&at)));
        let outcome = quietly(&disk, put_back(all_held(&disk)));
        assert_eq!((outcome.done, outcome.elsewhere), (1, vec![]));
        assert_eq!(disk.text(&at).unwrap(), "text");
    }
}

#[test]
fn a_damaged_record_ends_nothing() {
    let scene = |spoil: &dyn Fn(&mut Vec<u8>)| {
        let disk = Memory::new();
        disk.put("/home/me/a/x", "text");
        disk.put("/home/me/b", "another");
        quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
        let record = record_of(&held_at(&disk, "x"));
        let mut bytes = disk.text(&record).unwrap().into_bytes();
        let len = bytes.len();
        spoil(&mut bytes);
        disk.put_bytes(&record, &bytes);
        let all = held(&disk);
        assert_eq!((all.len(), &*all[0].name), (1, "x"));
        if let Some(from) = &all[0].from {
            assert!(!protects_item(&place(HOME), from), "{from:?}");
            assert_eq!(from.name(), Some("x"));
        }
        let outcome = quietly(&disk, put_back(all_held(&disk)));
        assert_eq!((outcome.done, outcome.left), (1, vec![]), "{bytes:?}");
        // It is there, and if that is not its old place, one hears of it.
        let old = disk.text("/home/me/a/x").as_deref() == Some("text");
        let home = disk.text("/home/me/x").as_deref() == Some("text");
        assert!(old || home, "{bytes:?}");
        assert_eq!(outcome.elsewhere.is_empty(), old);
        assert_eq!(disk.text("/home/me/b").unwrap(), "another");
        len
    };
    let len = scene(&|_| {});
    for at in 0..len {
        for new in [0, b'\n', b'\\', b'/', b'0', b'.', 0x80, 0xff] {
            scene(&|bytes| bytes[at] = new);
        }
        for bit in 0..8 {
            scene(&|bytes| bytes[at] ^= 1 << bit);
        }
        scene(&|bytes| bytes.truncate(at));
        scene(&|bytes| bytes.insert(at, b'\n'));
    }
    scene(&|bytes| bytes.extend(b"more"));
    // Nobody reads all of it, and nobody waits for that.
    scene(&|bytes| bytes.resize(1 << 20, b'x'));
}

#[test]
fn a_record_that_leads_to_a_protected_place_is_not_good() {
    let lead = |path: &str| {
        let disk = Memory::new();
        disk.put("/home/me/a/me", "text");
        quietly(&disk, to_trash(&disk, &["/home/me/a/me"]));
        let text = record::write(&place(path), 1_800_000_000_000_000_000);
        disk.put(&record_of(&held_at(&disk, "me")), &text);
        let one = held(&disk).remove(0);
        // Then nothing of it is believed.
        assert_eq!(one.when_ns.is_some(), one.from.is_some());
        one.from
    };
    assert_eq!(lead("/home/me/b/me"), Some(place("/home/me/b/me")));
    for path in ["/home/me", "/home/me/.trash/me", "/home/me/.trash/2/me"] {
        assert_eq!(lead(path), None, "{path}");
    }
    // And one that has the name of something else is of something else.
    assert_eq!(lead("/home/me/a/other"), None);
}

#[test]
fn the_format_is_as_the_page_says() {
    // docs/reference/files/trash-format.md
    let disk = Memory::new();
    disk.put("/home/me/notes/to do.txt", "text");
    disk.random.set(Some(0x5d0c_2f19_a7e3_b846));
    quietly(&disk, to_trash(&disk, &["/home/me/notes/to do.txt"]));
    assert_eq!(top(&disk), ["5d0c2f19a7e3b846.from", "5d0c2f19a7e3b846/"]);
    for own in [TRASH.to_owned(), format!("{TRASH}/5d0c2f19a7e3b846")] {
        assert_eq!(disk.meta(&own).unwrap().1.mode & 0o777, 0o700);
    }
    let text = disk
        .text(&format!("{TRASH}/5d0c2f19a7e3b846.from"))
        .unwrap();
    let lines: Vec<_> = text.split('\n').collect();
    let [first, time, path, end] = lines[..] else {
        panic!("{text:?}")
    };
    assert_eq!(
        (first, path, end),
        ("sumi-trash 1", "/home/me/notes/to do.txt", "")
    );
    assert_eq!(time.parse().ok(), held(&disk)[0].when_ns);
    let path = place("/home/me/a\nb\\c\rd");
    let text = "sumi-trash 1\n1798156800000000000\n/home/me/a\\nb\\\\c\\rd\n";
    assert_eq!(record::write(&path, 1_798_156_800_000_000_000), text);
    let read = record::read(text.as_bytes());
    assert_eq!(read, Some((path.clone(), Some(1_798_156_800_000_000_000))));
    // A machine that did not know the date when it was thrown away.
    let text = record::write(&path, 90_000_000_000);
    assert!(text.contains("\n0\n"));
    assert_eq!(record::read(text.as_bytes()), Some((path, None)));
    for bad in [
        "sumi-trash 2\n1\n/x\n",
        "sumi-trash 1\n01\n/x\n",
        "sumi-trash 1\n+1\n/x\n",
        "sumi-trash 1\n\n/x\n",
        "sumi-trash 1\n1\nx\n",
        "sumi-trash 1\n1\n/x/\n",
        "sumi-trash 1\n1\n/x/../y\n",
        "sumi-trash 1\n1\n/x\\t\n",
        "sumi-trash 1\n1\n/x\\\n",
        "sumi-trash 1\n1\n/x\r\n",
        "sumi-trash 1\n1\n/x",
        "sumi-trash 1\n1\n/x\n\n",
        "sumi-trash 1\n1\n",
        "",
    ] {
        assert_eq!(record::read(bad.as_bytes()), None, "{bad:?}");
    }
    // The longest one there can be.
    let name = "\n".repeat(255);
    let longest = place(&format!("/{name}/{name}/{name}/{name}"));
    assert_eq!(longest.as_str().len(), 1024);
    let text = record::write(&longest, u64::MAX);
    assert!(text.len() <= record::MOST);
    assert_eq!(
        record::read(text.as_bytes()),
        Some((longest, Some(u64::MAX)))
    );
}

#[test]
fn nothing_changes_the_trash_as_a_folder() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    disk.put("/home/me/t/y", "y");
    disk.put("/tmp/.trash/z", "z");
    disk.folder("/home/me/to");
    quietly(&disk, to_trash(&disk, &["/home/me/x"]));
    let x = held_at(&disk, "x");
    let (folder, _) = x.rsplit_once('/').unwrap();
    let record = record_of(&x);
    let before = disk.all();
    let inside = [TRASH, folder, &x, &record];
    let mut requests = Vec::new();
    for at in inside {
        requests.push(rename(&disk, at, "y"));
        requests.push(moving(&disk, &[at], "/home/me/to"));
        requests.push(moving(&disk, &[at], "/tmp"));
        requests.push(to_trash(&disk, &[at]));
        requests.push(delete(&disk, &[at]));
    }
    for at in [TRASH, folder] {
        requests.push(new_folder(&disk, at, "new"));
        requests.push(copy(&disk, &["/home/me/t"], at));
        requests.push(moving(&disk, &["/home/me/t"], at));
        requests.push(copy(&disk, &["/tmp/.trash"], at));
    }
    for request in requests {
        let outcome = quietly(&disk, request.clone());
        assert_eq!(outcome.done, 0, "{request:?}");
        assert_eq!(outcome.left[0].1, Why::Protected, "{request:?}");
        assert_eq!(disk.all(), before, "{request:?}");
    }
    // To copy out of it changes nothing.
    assert_eq!(quietly(&disk, copy(&disk, &[&x], "/home/me/to")).done, 1);
    // And nothing becomes the Trash by its name.
    let disk = Memory::new();
    disk.put("/home/me/t/y", "y");
    disk.put("/tmp/.trash/z", "z");
    let before = disk.all();
    for request in [
        new_folder(&disk, HOME, ".trash"),
        rename(&disk, "/home/me/t", ".trash"),
        copy(&disk, &["/tmp/.trash"], HOME),
        moving(&disk, &["/tmp/.trash"], HOME),
    ] {
        let outcome = quietly(&disk, request.clone());
        assert_eq!(outcome.left[0].1, Why::Protected, "{request:?}");
        assert_eq!(disk.all(), before);
    }
    // Elsewhere it is a name like any other.
    assert_eq!(
        quietly(&disk, new_folder(&disk, "/home/me/t", ".trash")).done,
        1
    );
}

#[test]
fn the_home_cannot_be_moved_or_deleted() {
    let disk = Memory::with_home("/home/me/users/me");
    disk.put("/home/me/users/me/file", "text");
    disk.put("/home/me/users/you", "text");
    *disk.alias.borrow_mut() = Some((place("/second"), place("/home/me/users")));
    let before = disk.all();
    let mut requests = Vec::new();
    for at in ["/home/me/users/me", "/home/me/users", "/home/me"] {
        requests.push(rename(&disk, at, "other"));
        requests.push(moving(&disk, &[at], "/tmp"));
        requests.push(to_trash(&disk, &[at]));
        requests.push(delete(&disk, &[at]));
    }
    // It is the same folder, whatever way leads there.
    requests.push(delete(&disk, &["/second"]));
    requests.push(delete(&disk, &["/second/me"]));
    for request in requests {
        let outcome = quietly(&disk, request.clone());
        assert_eq!(outcome.left[0].1, Why::Protected, "{request:?}");
        assert_eq!(disk.all(), before);
    }
    assert!(!can_hold(&disk, &disk.item("/home/me/users")));
    let (home, at) = (place("/home/me/users/me"), |path| place(path));
    assert!(protects_item(&home, &at("/")));
    assert!(!protects_item(&home, &at("/home/me/users/me2")));
    assert!(!protects_target(&home, &home));
    assert!(!protects_target(&home, &at("/home/me/users/me/.trash2")));
    assert!(protects_target(&home, &at("/home/me/users/me/.trash/1")));
}

#[test]
fn new_folder_and_paste_work_in_the_home() {
    let disk = Memory::new();
    disk.put("/apps/x", "x");
    disk.put("/apps/y", "y");
    quietly(&disk, copy(&disk, &["/apps/x"], HOME));
    quietly(&disk, to_trash(&disk, &["/home/me/x"]));
    let requests: [fn(&Memory) -> Request; 5] = [
        |disk| new_folder(disk, HOME, "new"),
        |disk| copy(disk, &["/apps/x"], HOME),
        |disk| moving(disk, &["/apps/y"], HOME),
        |disk| moving(disk, &["/home/me/x"], "/home/me/new"),
        |disk| moving(disk, &["/home/me/new/x"], HOME),
    ];
    for request in requests {
        let outcome = quietly(&disk, request(&disk));
        assert_eq!((outcome.done, outcome.left), (1, vec![]));
    }
}

#[test]
fn a_full_disk_says_so_and_moves_nothing() {
    let mut full = 0;
    for room in 0.. {
        let disk = Memory::new();
        disk.put("/home/me/x", "x");
        tree(&disk, "/home/me/y");
        let before = disk.all();
        disk.room.set(room);
        let outcome = quietly(&disk, to_trash(&disk, &["/home/me/x", "/home/me/y"]));
        if outcome.done == 2 {
            break;
        }
        full += 1;
        let no = trouble(Trouble::Full);
        let left = [("/home/me/x", no), ("/home/me/y", no)];
        assert_eq!(why(&outcome), left[outcome.done..], "{room}");
        assert!(!outcome.cancelled);
        let mut now = disk.all();
        now.retain(|path, _| !path.starts_with(TRASH));
        let there = before
            .iter()
            .filter(|(path, _)| outcome.done == 0 || *path != "/home/me/x");
        assert!(now.iter().eq(there), "{room}");
        // Nothing half is shown.
        disk.room.set(1 << 20);
        assert_eq!(held(&disk).len(), outcome.done);
        // The answer to that is a question, and then this.
        disk.room.set(1);
        assert_eq!(quietly(&disk, delete(&disk, &["/home/me/y"])).done, 1);
    }
    assert!(full > 50, "{full}");
}

#[test]
fn empty_leaves_what_came_after_the_question() {
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    tree(&disk, "/home/me/t");
    disk.put("/home/me/late", "late");
    quietly(&disk, to_trash(&disk, &["/home/me/x", "/home/me/t"]));
    let question = all_held(&disk);
    quietly(&disk, to_trash(&disk, &["/home/me/late"]));
    let outcome = quietly(&disk, delete_trashed(question.clone()));
    assert_eq!(
        (outcome.done, outcome.left, outcome.step),
        (2, vec![], None)
    );
    assert_eq!(disk.text(&held_at(&disk, "late")).unwrap(), "late");
    assert_eq!(top(&disk).len(), 2);
    // A second answer to the same question does nothing.
    let outcome = quietly(&disk, delete_trashed(question));
    assert_eq!(outcome.done, 0);
    assert!(
        outcome
            .left
            .iter()
            .all(|(_, why)| *why == trouble(Trouble::Gone))
    );
    // Another file with the number and the name of one that was asked about is another file.
    let item = all_held(&disk);
    let at = held_at(&disk, "late");
    disk.take(&at);
    disk.put(&at, "LATE");
    for request in [delete_trashed(item.clone()), put_back(item)] {
        assert_eq!(quietly(&disk, request).done, 0);
        assert_eq!(disk.text(&at).unwrap(), "LATE");
    }
}

#[test]
fn an_empty_trash_has_nothing_left_in_it() {
    let disk = Memory::new();
    for name in ["x", "y"] {
        disk.put(&format!("/home/me/{name}"), name);
    }
    quietly(&disk, to_trash(&disk, &["/home/me/x", "/home/me/y"]));
    // What a machine left that stopped.
    let old = record::write(&place("/home/me/old"), 0);
    disk.put(&format!("{TRASH}/aa.from"), &old);
    disk.put(&format!("{TRASH}/cc.from"), &old);
    disk.folder(&format!("{TRASH}/cc"));
    let all = all_held(&disk);
    quietly(&disk, delete_trashed(vec![all[0]]));
    assert_eq!(top(&disk).len(), 5);
    quietly(&disk, delete_trashed(vec![all[1]]));
    assert_eq!(top(&disk), Vec::<String>::new());
}

/// The folder of one old number cannot go. Then its record stays with it, or a new thing could come
/// to that number without one, and the others go all the same.
#[test]
fn a_closed_number_stays_whole_while_the_trash_is_emptied() {
    for trouble in [Trouble::NotAllowed, Trouble::Damaged, Trouble::Exists] {
        let disk = Memory::new();
        disk.put("/home/me/x", "x");
        quietly(&disk, to_trash(&disk, &["/home/me/x"]));
        let old = record::write(&place("/home/me/old"), 0);
        for number in ["aa", "bb", "cc"] {
            disk.folder(&format!("{TRASH}/{number}"));
            disk.put(&format!("{TRASH}/{number}.from"), &old);
        }
        disk.set_mode(&format!("{TRASH}/bb"), 0);
        let closed = Call::RemoveFolder(place(&format!("{TRASH}/bb")));
        disk.before(move |_, call| (*call == closed).then_some(trouble));
        let outcome = quietly(&disk, delete_trashed(all_held(&disk)));
        disk.quiet();
        assert_eq!((outcome.done, outcome.left), (1, vec![]), "{trouble:?}");
        assert_eq!(top(&disk), ["bb.from", "bb/"], "{trouble:?}");
        assert_eq!(disk.text(&format!("{TRASH}/bb.from")), Some(old));
    }
}

#[test]
fn a_trash_that_somebody_empties_meanwhile_takes_it_all_the_same() {
    // An empty number can be of somebody who is putting something in just now.
    for step in 1.. {
        let disk = Memory::new();
        disk.put("/home/me/x", "x");
        disk.folder(TRASH);
        disk.set_mode(TRASH, 0o700);
        let request = to_trash(&disk, &["/home/me/x"]);
        let begin = disk.calls.borrow().len();
        disk.before(move |disk, _| {
            if disk.calls.borrow().len() == begin + step {
                let _ = crate::work::trash::sweep(disk, &never());
            }
            None
        });
        let outcome = quietly(&disk, request);
        let steps = disk.calls.borrow().len();
        disk.quiet();
        assert_eq!((outcome.done, outcome.left), (1, vec![]), "{step}");
        let all = held(&disk);
        assert_eq!(all[0].from, Some(place("/home/me/x")), "{step}");
        if steps < begin + step {
            assert!(step > 5);
            break;
        }
    }
}

#[test]
fn what_could_not_go_leaves_nothing_in_the_trash() {
    for why in [Trouble::NotAllowed, Trouble::Full, Trouble::NotPossible] {
        let disk = Memory::new();
        disk.put("/home/me/x", "x");
        disk.before(move |_, call| into_trash(call).then_some(why));
        let outcome = quietly(&disk, to_trash(&disk, &["/home/me/x"]));
        disk.quiet();
        assert_eq!(outcome.left, [(place("/home/me/x"), why.into())]);
        assert_eq!((outcome.done, outcome.step), (0, None));
        assert_eq!(disk.text("/home/me/x").as_deref(), Some("x"));
        assert_eq!(top(&disk), Vec::<String>::new());
    }
}

#[test]
fn what_comes_while_the_trash_is_emptied_keeps_its_record() {
    let from = "/home/me/x";
    let (folder, there) = (format!("{TRASH}/aa"), format!("{TRASH}/aa/x"));
    let (mut came, mut late) = (0, 0);
    for step in 0.. {
        let disk = Memory::new();
        disk.put(from, "x");
        // Another program has a number, and needs one more step.
        disk.folder(&folder);
        disk.set_mode(TRASH, 0o700);
        disk.put(&format!("{folder}.from"), &record::write(&place(from), 0));
        let begin = disk.calls.borrow().len();
        let (gone, to) = (folder.clone(), there.clone());
        disk.before(move |disk, _| {
            if disk.calls.borrow().len() == begin + step && disk.meta(&gone).is_some() {
                disk.rename(from, &to);
            }
            None
        });
        let _ = crate::work::trash::sweep(&disk, &never());
        let steps = disk.calls.borrow().len();
        disk.quiet();
        if disk.meta(&there).is_some() {
            assert_eq!(held(&disk)[0].from, Some(place(from)), "{step}");
            came += 1;
        } else {
            assert_eq!(top(&disk), Vec::<String>::new(), "{step}");
            late += 1;
        }
        if steps < begin + step {
            break;
        }
    }
    assert!(came > 2 && late > 0, "{came} {late}");
}

#[test]
fn another_file_that_went_instead_goes_back() {
    let requests: [With; 2] = [
        |disk, at| to_trash(disk, &[at]),
        |disk, at| moving(disk, &[at], TMP),
    ];
    for request in requests {
        for answers in [true, false] {
            // Right before the step nobody can look.
            let disk = Memory::new();
            disk.put("/home/me/x", "mine");
            let request = request(&disk, "/home/me/x");
            let mut done = false;
            disk.before(move |disk, call| {
                if into_trash(call) && !std::mem::replace(&mut done, true) {
                    disk.rename("/home/me/x", "/home/me/y");
                    disk.put("/home/me/x", "theirs");
                    disk.deaf.set(!answers);
                }
                None
            });
            let outcome = quietly(&disk, request);
            assert_eq!(why(&outcome), [("/home/me/x", Why::Changed)]);
            assert_eq!(disk.text("/home/me/x").unwrap(), "theirs");
            assert_eq!(disk.text("/home/me/y").unwrap(), "mine");
            assert_eq!((outcome.elsewhere, top(&disk)), (vec![], vec![]));
        }
        // Its name is taken before it can go back. Then one hears where it is.
        let disk = Memory::new();
        disk.put("/home/me/x", "mine");
        let request = request(&disk, "/home/me/x");
        let mut names = 0;
        disk.before(move |disk, call| {
            names +=
                usize::from(matches!(call, Call::RenameNew(from, _) if !is_part(from.as_str())));
            match names {
                1 if into_trash(call) => {
                    disk.take("/home/me/x");
                    disk.put("/home/me/x", "theirs");
                }
                2 if disk.meta("/home/me/x").is_none() => disk.put("/home/me/x", "a third one"),
                _ => {}
            }
            None
        });
        let outcome = quietly(&disk, request);
        assert_eq!(why(&outcome), [("/home/me/x", Why::Changed)]);
        assert_eq!(disk.text("/home/me/x").unwrap(), "a third one");
        let at = held_at(&disk, "x");
        assert_eq!(outcome.elsewhere, [place(&at)]);
        assert_eq!(disk.text(&at).unwrap(), "theirs");
        assert_eq!(held(&disk)[0].from, Some(place("/home/me/x")));
    }
}

#[test]
fn only_what_went_there_comes_back_out() {
    let disk = Memory::new();
    disk.put("/home/me/x", "text");
    let put = HomeTrash.put(&disk, &disk.item("/home/me/x"));
    let held = put.ok().unwrap().item;
    // Somebody takes it out, and something else has its place in the Trash.
    disk.rename(held.place.as_str(), "/home/me/own");
    disk.put(held.place.as_str(), "another");
    let before = disk.all();
    let back = HomeTrash.back(&disk, &held, &place("/home/me/x"));
    assert_eq!(back, Err(Why::Changed));
    assert_eq!(disk.all(), before);
    // Now it is not there at all.
    disk.take(held.place.as_str());
    let back = HomeTrash.back(&disk, &held, &place("/home/me/x"));
    assert_eq!(back, Err(Why::Lost));
}

#[test]
fn a_target_that_changed_on_its_way_to_the_trash_is_asked_about_again() {
    for from in ["/apps/x", "/home/me/a/x"] {
        let disk = Memory::new();
        disk.put(from, "new");
        disk.put("/home/me/x", "old");
        let request = moving(&disk, &[from], HOME);
        once(&disk, into_trash, |disk| disk.put("/home/me/x", "OLD+"));
        let mut answers = [Replace, Skip].into_iter();
        let person = Person::new(|_| Some((answers.next().unwrap(), false)));
        let outcome = go(&disk, request, &person);
        assert_eq!(why(&outcome), [(from, Why::Skipped)]);
        assert_eq!(person.asked.borrow()[1].target.size, 4);
        assert_eq!(disk.text("/home/me/x").unwrap(), "OLD+");
        assert_eq!((outcome.elsewhere, outcome.step), (vec![], None));
        assert_eq!(top(&disk), Vec::<String>::new());
    }
}

#[test]
fn what_comes_into_the_source_at_the_last_look_brings_it_back() {
    // At each step somebody puts a new file into a folder that was looked at, or not yet.
    let mut back = 0;
    for step in 1.. {
        let disk = Memory::new();
        tree(&disk, "/home/me/t");
        let request = moving(&disk, &["/home/me/t"], TMP);
        let begin = disk.calls.borrow().len();
        disk.before(move |disk, _| {
            if disk.calls.borrow().len() == begin + step && disk.meta("/home/me/t/b").is_some() {
                disk.put("/home/me/t/b/new", "new");
            }
            None
        });
        let outcome = quietly(&disk, request);
        let calls = disk.calls.borrow();
        if calls.len() < begin + step {
            break;
        }
        let home = disk.text("/home/me/t/b/new").is_some();
        let copied = disk.text("/tmp/t/b/new").is_some();
        let came = disk.all().values().any(|text| text == "new");
        // It is never in the Trash alone.
        assert!(home || copied || !came, "{step}: {outcome:?}");
        if home {
            assert_eq!(
                why(&outcome),
                [("/home/me/t/b/new", Why::Changed)],
                "{step}"
            );
            assert_eq!(outcome.both, [(place("/home/me/t"), place("/tmp/t"))]);
            assert_eq!((outcome.done, outcome.elsewhere), (0, vec![]));
            assert_eq!(below(&disk, "/home/me/t").len(), 10);
            back += usize::from(calls.iter().any(into_trash));
        } else {
            assert_eq!((outcome.done, outcome.left), (1, vec![]), "{step}");
        }
    }
    assert!(back > 5, "{back}");
}

#[test]
fn a_source_that_cannot_come_back_is_told_where_it_is() {
    let disk = Memory::new();
    tree(&disk, "/home/me/t");
    let request = moving(&disk, &["/home/me/t"], TMP);
    disk.before(|disk, call| {
        if into_trash(call) {
            disk.put("/home/me/t/b/new", "new");
        } else if matches!(call, Call::RenameNew(from, _) if place(TRASH).holds(from)) {
            disk.put("/home/me/t", "theirs");
        }
        None
    });
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/home/me/t/b/new", Why::Changed)]);
    let at = held_at(&disk, "t");
    assert_eq!(
        (outcome.elsewhere, outcome.both),
        (vec![place(&at)], vec![])
    );
    assert_eq!(disk.text(&format!("{at}/b/new")).unwrap(), "new");
    assert_eq!(below(&disk, "/tmp/t").len(), 9);
}

#[test]
fn a_source_whose_path_gets_too_long_in_the_trash_stays() {
    let disk = Memory::new();
    let name = "n".repeat(200);
    // 1019 bytes in all, below the home, and more below `/home/me/.trash/2`.
    let deep = format!("/home/me/t/{name}/{name}/{name}/{name}/{}", "m".repeat(204));
    disk.put(&deep, "deep");
    let before = below(&disk, "/home/me/t");
    let outcome = quietly(&disk, moving(&disk, &["/home/me/t"], TMP));
    // The folder is named, as the path to the file itself has no room there.
    let (folder, _) = deep.rsplit_once('/').unwrap();
    assert_eq!(why(&outcome), [(folder, Why::Bad(Bad::TooLong))]);
    assert_eq!(below(&disk, "/home/me/t"), before);
    // To the Trash and back it can go all the same. Only to delete it there is not possible.
    assert_eq!(quietly(&disk, to_trash(&disk, &["/home/me/t"])).done, 1);
    let deleted = quietly(&disk, delete_trashed(all_held(&disk)));
    assert_eq!(
        (deleted.done, deleted.left[0].1),
        (0, Why::Bad(Bad::TooLong))
    );
    assert_eq!(held(&disk)[0].from, Some(place("/home/me/t")));
    assert_eq!(quietly(&disk, put_back(all_held(&disk))).done, 1);
    assert_eq!(below(&disk, "/home/me/t"), before);
}

#[test]
fn what_was_replaced_is_safe_also_if_nothing_else_can_be() {
    // Folders that move within the home, and files whose `sync` always fails. When the service ends
    // or the power goes after the outcome, the name must not be empty and the old thing in the
    // Trash.
    let ready = |folder: bool| {
        let disk = Memory::new();
        if folder {
            disk.folder("/home/me/a/x/new");
            disk.folder("/home/me/x/old");
        } else {
            disk.put("/home/me/a/x", "new");
            disk.put("/home/me/x", "old");
        }
        disk.keep();
        disk.restarts.set(true);
        disk
    };
    for folder in [false, true] {
        for back in 0..9 {
            let disk = ready(folder);
            if !folder {
                let own = Call::Sync(place("/home/me/x"));
                disk.before(move |_, call| (*call == own).then_some(Trouble::Damaged));
            }
            let request = moving(&disk, &["/home/me/a/x"], HOME);
            let outcome = go(&disk, request, &Person::always(Replace));
            assert_eq!((outcome.done, outcome.elsewhere), (1, vec![]));
            disk.quiet();
            let after = disk.all_after(&[HOME]);
            assert!(after.contains_key(if folder { "/home/me/x/" } else { "/home/me/x" }));
            disk.restart(HOME, back);
            assert!(disk.meta("/home/me/x").is_some(), "{folder}, {back}");
            assert_eq!(held(&disk).len(), 1);
        }
    }
}

#[test]
fn it_is_in_its_place_or_in_the_trash_whenever_its_service_ends() {
    // The service loses some changes before any step, or an answer is lost.
    let mut lost = 0;
    for out in [false, true] {
        for back in 0..8 {
            for step in 1.. {
                let disk = Memory::new();
                disk.put("/home/me/a/x", "x");
                if out {
                    quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
                }
                let request = if out {
                    put_back(all_held(&disk))
                } else {
                    to_trash(&disk, &["/home/me/a/x"])
                };
                disk.keep();
                disk.restarts.set(true);
                let begin = disk.calls.borrow().len();
                disk.before(move |disk, _| {
                    if disk.calls.borrow().len() == begin + step {
                        if back == 0 {
                            disk.deaf.set(true);
                        } else {
                            disk.restart(HOME, back);
                        }
                    }
                    None
                });
                let outcome = quietly(&disk, request);
                let end = disk.calls.borrow().len();
                disk.quiet();
                disk.deaf.set(false);
                let at = format!("{out}, {back} at {step}: {outcome:?}\n{:#?}", disk.all());
                let place_ = disk.text("/home/me/a/x").is_some();
                let trash = held(&disk);
                assert_eq!(usize::from(place_) + trash.len(), 1, "{at}");
                if outcome.done == 1 {
                    assert_eq!(place_, out, "{at}");
                    assert_eq!(outcome.left, [], "{at}");
                    if let Some(one) = trash.first() {
                        assert_eq!(one.from, Some(place("/home/me/a/x")), "{at}");
                    }
                } else {
                    assert_eq!(outcome.left.len(), 1, "{at}");
                    lost += usize::from(outcome.left[0].1 == Why::Lost);
                    assert_eq!(outcome.step, None, "{at}");
                }
                if end < begin + step {
                    break;
                }
            }
        }
    }
    assert!(lost > 5, "{lost}");
}

#[test]
fn a_thing_that_goes_from_the_trash_at_once_is_not_told_as_there() {
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    let request = to_trash(&disk, &["/home/me/x"]);
    disk.before(|disk, _| {
        // The person has two windows.
        if disk.meta("/home/me/x").is_none() && disk.meta("/home/me/y").is_none() {
            let mut inside = below(disk, TRASH).into_keys();
            let at = inside.find(|path| path.ends_with("/x")).unwrap();
            disk.rename(&format!("{TRASH}/{at}"), "/home/me/y");
        }
        None
    });
    let outcome = quietly(&disk, request);
    assert_eq!(why(&outcome), [("/home/me/x", Why::Lost)]);
    assert_eq!((outcome.done, outcome.step), (0, None));
}

#[test]
fn a_trash_with_many_things_is_asked_for_each_a_few_times() {
    let disk = Memory::new();
    let paths: Vec<_> = (0..1500).map(|n| format!("/home/me/{n}")).collect();
    for path in &paths {
        disk.put(path, "text");
    }
    let paths: Vec<_> = paths.iter().map(String::as_str).collect();
    let request = to_trash(&disk, &paths);
    let begin = disk.calls.borrow().len();
    let outcome = quietly(&disk, request);
    assert_eq!((outcome.done, outcome.left), (1500, vec![]));
    let calls = disk.calls.borrow().len() - begin;
    assert!(calls < 1500 * 11, "{calls}");
    let begin = disk.calls.borrow().len();
    let all = all_held(&disk);
    let calls = disk.calls.borrow().len() - begin;
    assert!(calls < 1500 * 5, "{calls}");
    let begin = disk.calls.borrow().len();
    assert_eq!(quietly(&disk, delete_trashed(all)).done, 1500);
    let calls = disk.calls.borrow().len() - begin;
    assert!(calls < 1500 * 12, "{calls}");
    assert_eq!(top(&disk), Vec::<String>::new());
}

#[test]
fn a_way_back_without_an_answer_keeps_the_record() {
    let disk = Memory::new();
    disk.put("/home/me/a/x", "x");
    quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
    let items = all_held(&disk);
    disk.before(|_, call| matches!(call, Call::RenameNew(..)).then_some(Trouble::NotAnswered));
    let back = quietly(&disk, put_back(items));
    disk.quiet();
    let left = (place(&number_of(&disk)), trouble(Trouble::NotAnswered));
    assert_eq!((back.done, back.left), (0, vec![left]));
    assert_eq!(held(&disk)[0].from, Some(place("/home/me/a/x")));
}

/// The folder of the only number in the Trash.
fn number_of(disk: &Memory) -> String {
    format!("{TRASH}/{:x}", held(disk)[0].id.0)
}

#[test]
fn what_cannot_have_a_record_goes_back() {
    let disk = Memory::new();
    disk.put("/home/me/a/x", "x");
    let request = to_trash(&disk, &["/home/me/a/x"]);
    // A service that ends right before the last step takes the record along, and then it is full.
    let mut went = false;
    disk.before(move |disk, call| {
        if into_trash(call) {
            went = true;
            let record = below(disk, TRASH)
                .into_keys()
                .find(|name| name.ends_with(".from"));
            disk.take(&format!("{TRASH}/{}", record.unwrap()));
        }
        (went && matches!(call, Call::WriteNew(_))).then_some(Trouble::Full)
    });
    let outcome = quietly(&disk, request);
    disk.quiet();
    assert_eq!(why(&outcome), [("/home/me/a/x", trouble(Trouble::Full))]);
    assert_eq!(disk.text("/home/me/a/x").unwrap(), "x");
    assert_eq!((outcome.elsewhere, outcome.step), (vec![], None));
    assert_eq!(top(&disk), Vec::<String>::new());
}
