//! What is in the Trash that Files did not put there, and a service that does not answer.
use super::*;
use crate::{
    disk::{
        Volumes,
        memory::{HOME, TMP},
    },
    work::trash::{Listed, list, record, sweep},
};
use std::{cell::Cell, fs, os::unix::fs::symlink, path::PathBuf, rc::Rc};

/// A home on the disk of the Mac, as only that has links that lead somewhere.
struct Real(PathBuf);

impl Real {
    fn new(name: &str) -> Self {
        let name = format!("sumi-files-{name}-{}", std::process::id());
        let home = fs::canonicalize(std::env::temp_dir()).unwrap().join(name);
        fs::create_dir(&home).unwrap();
        Self(home)
    }

    fn disk(&self) -> Volumes {
        Volumes::new(self.at(""))
    }

    fn at(&self, path: &str) -> Place {
        place(self.0.join(path).to_str().unwrap().trim_end_matches('/'))
    }

    fn put(&self, path: &str, text: &str) -> Item {
        let to = self.0.join(path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(to, text).unwrap();
        self.item(path)
    }

    fn item(&self, path: &str) -> Item {
        let place = self.at(path);
        let id = self.disk().look(&place).unwrap().1.id;
        Item { place, id }
    }

    fn text(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.0.join(path)).ok()
    }

    fn go(&self, request: Request) -> Outcome {
        let person = Person::nobody();
        run(&self.disk(), request, &person, &never(), &mut |_| {})
    }
}

impl Drop for Real {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put_back(items: Vec<InTrash>) -> Request {
    Request::PutBack { items }
}

#[test]
fn a_link_in_the_trash_leads_nowhere() {
    let real = Real::new("link");
    let thesis = real.put("docs/thesis", "thesis");
    let x = real.put("x", "x");
    assert_eq!(real.go(Request::Trash { items: vec![x] }).done, 1);
    symlink(real.0.join("docs"), real.0.join(".trash/ab")).unwrap();
    let all = list(&real.disk(), &never()).unwrap().items;
    let names: Vec<_> = all.iter().map(|one| &*one.name).collect();
    assert_eq!(names, ["x"]);
    // Also if the link came after the list was made.
    let through = InTrash {
        id: TrashId(0xab),
        what: thesis.id,
    };
    for request in [
        put_back(vec![through]),
        delete_trashed(vec![through]),
        delete_trashed(vec![all[0].item()]),
    ] {
        real.go(request);
        assert_eq!(real.text("docs/thesis").as_deref(), Some("thesis"));
    }
    assert!(real.0.join(".trash/ab").is_symlink());
    assert_eq!(list(&real.disk(), &never()), Ok(Listed::default()));
}

#[test]
fn another_volume_in_the_trash_is_no_item() {
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    quietly(&disk, to_trash(&disk, &["/home/me/x"]));
    disk.put("/tmp/docs/thesis", "thesis");
    disk.folder(&format!("{TRASH}/ab"));
    let shown = (place(&format!("{TRASH}/ab")), place("/tmp/docs"));
    *disk.alias.borrow_mut() = Some(shown);
    assert_eq!(held(&disk).len(), 1);
    let through = InTrash {
        id: TrashId(0xab),
        what: disk.item("/tmp/docs/thesis").id,
    };
    quietly(&disk, delete_trashed(vec![through]));
    quietly(&disk, delete_trashed(all_held(&disk)));
    assert_eq!(disk.text("/tmp/docs/thesis").as_deref(), Some("thesis"));
}

#[test]
fn what_a_person_put_into_the_trash_folder_is_not_deleted_unasked() {
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    disk.put("/home/me/y", "y");
    quietly(&disk, to_trash(&disk, &["/home/me/x", "/home/me/y"]));
    let good = record::write(&place("/home/me/z"), 0);
    let own = [
        ("note", "a note"),
        ("add.from", "my own notes"),
        ("bad.from", ""),
        // One byte is missing, so it is not one of ours any more.
        ("cafe.from", &good[..good.len() - 1]),
        ("beef.from", &"x".repeat(record::MOST + 1)),
        ("0a.from", &good),
        ("zz.from", &good),
        // A file with the name of a number, and beside it a record. Nobody knows what they are.
        ("dead", "a file"),
        ("dead.from", &good),
    ];
    for (name, text) in own {
        disk.put(&format!("{TRASH}/{name}"), text);
    }
    disk.folder(&format!("{TRASH}/face"));
    assert_eq!(held(&disk).len(), 2);
    let all = all_held(&disk);
    quietly(&disk, put_back(vec![all[0]]));
    quietly(&disk, delete_trashed(vec![all[1]]));
    for (name, text) in own {
        let there = disk.text(&format!("{TRASH}/{name}"));
        assert_eq!(there.as_deref(), Some(text), "{name}");
    }
    assert_eq!(below(&disk, TRASH).len(), own.len() + 2);
    // The same if there is an item beside such a file.
    disk.put(&format!("{TRASH}/add/w"), "w");
    quietly(&disk, delete_trashed(all_held(&disk)));
    assert_eq!(held(&disk), []);
    let there = disk.text(&format!("{TRASH}/add.from"));
    assert_eq!(there.as_deref(), Some("my own notes"));
}

#[test]
fn a_record_stays_as_long_as_its_item() {
    let requests: [fn(Vec<InTrash>) -> Request; 2] = [put_back, delete_trashed];
    for request in requests {
        let disk = Memory::new();
        disk.put("/home/me/a/x", "x");
        quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
        let x = held(&disk).remove(0);
        // Somebody puts a second thing beside it.
        disk.put(&format!("{TRASH}/{:x}/y", x.id.0), "y");
        let mut all = held(&disk);
        let y = all.iter().position(|one| one.name == "y").unwrap();
        let y = all.remove(y);
        assert_eq!(quietly(&disk, request(vec![y.item()])).done, 1);
        let left = held(&disk);
        assert_eq!((left.len(), &left[0].name), (1, &x.name));
        assert_eq!(left[0].from, Some(place("/home/me/a/x")));
        assert_eq!(quietly(&disk, put_back(all_held(&disk))).done, 1);
        assert_eq!(disk.text("/home/me/a/x").as_deref(), Some("x"));
        assert_eq!(below(&disk, TRASH).len(), 1);
    }
}

/// A disk with 60 items for one of the requests that go through the Trash, and that request.
fn many(kind: usize) -> (Memory, Request) {
    let disk = Memory::new();
    let paths: Vec<_> = (0..60).map(|n| format!("/home/me/a/{n}")).collect();
    for path in &paths {
        disk.put(path, "text");
    }
    let paths: Vec<_> = paths.iter().map(String::as_str).collect();
    let request = match kind {
        0 => to_trash(&disk, &paths),
        1 => delete(&disk, &paths),
        2 => {
            let copied = quietly(&disk, copy(&disk, &paths, HOME));
            let step = copied.step.unwrap();
            Request::Undo { step }
        }
        _ => {
            let step = quietly(&disk, to_trash(&disk, &paths)).step.unwrap();
            match kind {
                3 => Request::Undo { step },
                4 => put_back(all_held(&disk)),
                _ => delete_trashed(all_held(&disk)),
            }
        }
    };
    (disk, request)
}

/// Does `request` while `does` is called before each step with the number of the step.
fn step_by_step(
    disk: &Memory,
    request: Request,
    cancel: &AtomicBool,
    mut does: impl FnMut(usize) -> Option<Trouble> + 'static,
) -> (Outcome, usize) {
    let steps = Rc::new(Cell::new(0));
    let count = steps.clone();
    disk.before(move |_, _| {
        count.set(count.get() + 1);
        does(count.get())
    });
    let outcome = run(disk, request, &Person::nobody(), cancel, &mut |_| {});
    disk.quiet();
    (outcome, steps.get())
}

#[test]
fn a_silent_service_is_not_asked_again_for_each_item() {
    // Each question without an answer takes 10 seconds.
    for kind in 0..6 {
        let (disk, request) = many(kind);
        let (_, all) = step_by_step(&disk, request, &never(), |_| None);
        for from in (1..=all).step_by(all / 97 + 1) {
            let (disk, request) = many(kind);
            let silent = move |step| (step >= from).then_some(Trouble::NotAnswered);
            let (outcome, asked) = step_by_step(&disk, request, &never(), silent);
            let waited = asked + 1 - from;
            assert!(waited <= 12, "{kind} {from} of {all}: {waited}");
            // Everything is told, and nothing is gone but what a person said may go.
            assert!(!outcome.cancelled);
            if kind != 1 && kind != 5 {
                let texts = disk.all().into_values().filter(|text| text == "text");
                assert!(texts.count() >= 60, "{kind} {from}");
            }
        }
    }
}

#[test]
fn an_undo_goes_on_where_another_service_answers() {
    // The copy is on a volume that is silent, the source on one that is not.
    let disk = Memory::new();
    disk.put("/home/me/x", "x");
    disk.put("/home/me/y", "y");
    let moved = quietly(&disk, moving(&disk, &["/home/me/x", "/home/me/y"], TMP));
    let silent = |call: &Call| matches!(call, Call::Look(at) if place(TMP).holds(at));
    disk.before(move |_, call| silent(call).then_some(Trouble::NotAnswered));
    let step = moved.step.unwrap();
    let back = quietly(&disk, Request::Undo { step });
    disk.quiet();
    assert_eq!((back.done, back.left.len()), (2, 2));
    assert_eq!(disk.text("/home/me/x").as_deref(), Some("x"));
    assert_eq!(disk.text("/home/me/y").as_deref(), Some("y"));
}

#[test]
fn a_cancel_is_heard_before_the_next_item() {
    for kind in 0..6 {
        let (disk, request) = many(kind);
        let (_, all) = step_by_step(&disk, request, &never(), |_| None);
        for from in (1..=all).step_by(all / 97 + 1) {
            let (disk, request) = many(kind);
            let cancel = Rc::new(never());
            let person = cancel.clone();
            let stop = move |step| {
                if step == from {
                    person.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                None
            };
            let (outcome, asked) = step_by_step(&disk, request, &cancel, stop);
            let done = outcome.done;
            // One item to its end, and one look at each that was done.
            assert!(
                asked - from <= 16 + 2 * done,
                "{kind} {from} of {all}: {asked}"
            );
        }
    }
}

#[test]
fn a_list_that_nobody_wants_ends() {
    let (disk, _) = many(4);
    let steps = Rc::new(Cell::new(0));
    let count = steps.clone();
    disk.before(move |_, _| {
        count.set(count.get() + 1);
        None
    });
    assert_eq!(list(&disk, &never()).unwrap().items.len(), 60);
    let all = steps.get();
    for from in 1..all {
        let count = steps.clone();
        count.set(0);
        let silent = Trouble::NotAnswered;
        disk.before(move |_, _| {
            count.set(count.get() + 1);
            (count.get() >= from).then_some(silent)
        });
        assert_eq!(list(&disk, &never()), Err(silent), "{from}");
        assert_eq!(steps.get(), from);
        // The same with a person who does not wait.
        let count = steps.clone();
        count.set(0);
        let cancel = Rc::new(never());
        let person = cancel.clone();
        disk.before(move |_, _| {
            count.set(count.get() + 1);
            if count.get() == from {
                person.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            None
        });
        let listed = list(&disk, &cancel);
        assert!(steps.get() <= from + 4, "{from}");
        if steps.get() < all {
            assert_eq!(listed, Err(Trouble::Cancelled), "{from}");
        }
    }
}

#[test]
fn emptying_ends_with_a_cancel_and_with_a_silent_service() {
    // What a machine left that stopped, often: records alone, and with an empty folder.
    let left = || {
        let disk = Memory::new();
        for n in 0x10..0x40 {
            let record = record::write(&place("/home/me/x"), 0);
            disk.put(&format!("{TRASH}/{n:x}.from"), &record);
            if n % 2 == 0 {
                disk.folder(&format!("{TRASH}/{n:x}"));
            }
        }
        disk.set_mode(TRASH, 0o700);
        disk
    };
    for silent in [false, true] {
        for from in 1.. {
            let disk = left();
            let steps = Rc::new(Cell::new(0));
            let count = steps.clone();
            let cancel = Rc::new(never());
            let person = cancel.clone();
            disk.before(move |_, _| {
                count.set(count.get() + 1);
                if count.get() == from && !silent {
                    person.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                (count.get() >= from && silent).then_some(Trouble::NotAnswered)
            });
            let swept = sweep(&disk, &cancel);
            disk.quiet();
            if steps.get() < from {
                assert_eq!(swept, Ok(()));
                assert_eq!(below(&disk, TRASH).len(), 1);
                break;
            }
            // The record that it is at is brought to its end.
            let more = steps.get() - from;
            assert!(more <= if silent { 0 } else { 4 }, "{from}: {more}");
        }
    }
}

#[test]
fn a_record_that_nobody_reads_out_sends_nothing_home() {
    // It is read for the order, and then for the way.
    for number in [1, 2] {
        let disk = Memory::new();
        disk.put("/home/me/a/x", "x");
        quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
        let request = put_back(all_held(&disk));
        let before = disk.all();
        let mut reads = 0;
        disk.before(move |_, call| {
            let read = matches!(call, Call::Read(_));
            reads += usize::from(read);
            (read && reads == number).then_some(Trouble::NotAnswered)
        });
        let back = quietly(&disk, request);
        disk.quiet();
        let why: Vec<_> = back.left.iter().map(|(_, why)| *why).collect();
        assert_eq!((back.done, why), (0, vec![trouble(Trouble::NotAnswered)]));
        assert_eq!(disk.all(), before);
        // Nor does the list say that the place is unknown.
        disk.before(|_, call| matches!(call, Call::Read(_)).then_some(Trouble::NotAnswered));
        assert_eq!(list(&disk, &never()), Err(Trouble::NotAnswered));
    }
}

#[test]
fn one_folder_that_cannot_be_read_does_not_hide_the_others() {
    let disk = Memory::new();
    let paths = ["/home/me/x", "/home/me/y", "/home/me/z"];
    paths.iter().for_each(|path| disk.put(path, "text"));
    quietly(&disk, to_trash(&disk, &paths));
    let bad = format!("{TRASH}/{:x}", held(&disk)[0].id.0);
    let damaged = place(&bad);
    let names = |all: &Listed| {
        let mut names: Vec<_> = all.items.iter().map(|item| item.name.clone()).collect();
        names.sort_unstable();
        names
    };
    let other = held(&disk)[1..].iter().map(Trashed::item).collect();
    // The look at it, or the reading of its names.
    for of_names in [false, true] {
        let damaged = damaged.clone();
        disk.before(move |_, call| {
            let hit = match call {
                Call::Look(at) => !of_names && *at == damaged,
                Call::Names(at) => of_names && *at == damaged,
                _ => false,
            };
            hit.then_some(Trouble::Damaged)
        });
        let all = list(&disk, &never()).unwrap();
        assert_eq!((names(&all).len(), all.unread), (2, 1));
    }
    // What else was left goes when the others go. Of this one everything stays.
    let left = record::write(&place("/home/me/old"), 0);
    disk.put(&format!("{TRASH}/abc.from"), &left);
    assert_eq!(quietly(&disk, delete_trashed(other)).done, 2);
    disk.quiet();
    assert!(!below(&disk, TRASH).contains_key("abc.from"));
    assert_eq!(held(&disk).len(), 1);
    assert!(held(&disk)[0].from.is_some());
    // The same if somebody closed it.
    disk.set_mode(&bad, 0);
    let all = list(&disk, &never()).unwrap();
    assert_eq!((names(&all).len(), all.unread), (0, 1));
}

#[test]
fn an_old_folder_that_nobody_tells_of_is_not_gone() {
    let disk = Memory::new();
    disk.put("/home/me/a/x", "x");
    quietly(&disk, to_trash(&disk, &["/home/me/a/x"]));
    let request = put_back(all_held(&disk));
    let before = disk.all();
    disk.before(|_, call| {
        (*call == Call::Look(place("/home/me/a"))).then_some(Trouble::NotAnswered)
    });
    let back = quietly(&disk, request);
    disk.quiet();
    let why: Vec<_> = back.left.iter().map(|(_, why)| *why).collect();
    assert_eq!((back.done, why), (0, vec![trouble(Trouble::NotAnswered)]));
    assert_eq!(disk.all(), before);
}
