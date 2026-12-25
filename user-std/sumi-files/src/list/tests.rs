use super::*;
use std::collections::{HashMap, HashSet};

fn meta(file: u64, size: u64, mtime_ns: u64) -> Meta {
    Meta {
        size,
        mtime_ns,
        mode: 0o644,
        id: Identity { service: 7, file },
    }
}

fn names(names: &[(&str, Kind)]) -> Change {
    Change::Names(names.iter().map(|&(n, k)| (n.to_owned(), k)).collect())
}

fn files(all: &[&str]) -> Listing {
    let mut list = Listing::new();
    list.apply(names(
        &all.iter().map(|&n| (n, Kind::File)).collect::<Vec<_>>(),
    ));
    list
}

fn told(name: &str, meta: Meta) -> Change {
    Change::Meta(vec![(name.to_owned(), Ok(meta))])
}

fn failed(name: &str, why: Trouble) -> Change {
    Change::Meta(vec![(name.to_owned(), Err(why))])
}

fn added(name: &str) -> Change {
    Change::Added(name.to_owned(), Kind::File)
}

fn gone(name: &str) -> Change {
    Change::Gone(name.to_owned())
}

fn renamed(from: &str, to: &str) -> Change {
    Change::Renamed {
        from: from.to_owned(),
        to: to.to_owned(),
    }
}

fn rows(list: &Listing) -> Vec<&str> {
    (0..list.len()).map(|i| &*list.at(i).name).collect()
}

fn entry<'a>(list: &'a Listing, name: &str) -> &'a Entry {
    (0..list.len())
        .map(|i| list.at(i))
        .find(|e| &*e.name == name)
        .unwrap_or_else(|| panic!("{name:?} is no row"))
}

#[test]
fn odd_names_are_shown_with_marks_and_used_as_they_are() {
    let odd = "a\nb\u{202e}gpj.exe";
    let list = files(&[odd]);
    assert_eq!(&*list.at(0).name, odd);
    assert_eq!(
        crate::name::shown(&list.at(0).name),
        "a\u{fffd}b\u{fffd}gpj.exe"
    );
}

#[test]
fn names_that_look_the_same_are_two_rows() {
    // One letter, or a letter and a mark on it; and two marks for the direction.
    let all = ["\u{e9}", "e\u{301}", "a\u{202e}", "a\u{202d}"];
    let list = files(&all);
    assert_eq!(list.len(), 4);
    for name in all {
        assert_eq!(&*entry(&list, name).name, name);
    }
}

#[test]
fn names_go_by_letters_without_case_then_by_bytes() {
    let mut list = files(&["b", "a10", "B", "a2", "Éa", "éb", "A", "Z", "z\n"]);
    let up = ["A", "a10", "a2", "B", "b", "Z", "z\n", "Éa", "éb"];
    assert_eq!(rows(&list), up);
    list.order(By::Name, true, false);
    assert_eq!(rows(&list), up.into_iter().rev().collect::<Vec<_>>());
}

#[test]
fn hidden_files_are_rows_only_if_wanted() {
    let mut list = files(&[".b", "a", ".A"]);
    assert_eq!((rows(&list), list.len()), (vec!["a"], 1));
    list.order(By::Name, false, true);
    assert_eq!(rows(&list), [".A", ".b", "a"]);
    let key = entry(&list, ".b").key;
    list.order(By::Name, false, false);
    assert_eq!(rows(&list), ["a"]);
    assert_eq!(&*list.find(key).unwrap().name, ".b");
    list.apply(gone("a"));
    assert!(list.is_empty());
}

#[test]
fn a_key_is_never_used_again() {
    let mut list = files(&["a", "b"]);
    let mut keys = HashSet::from([entry(&list, "a").key, entry(&list, "b").key]);
    for _ in 0..3 {
        list.apply(gone("a"));
        list.apply(added("a"));
        assert!(keys.insert(entry(&list, "a").key));
    }
    // Nor in another folder, or in the same one read into a new list.
    for _ in 0..3 {
        assert!(keys.insert(files(&["a"]).at(0).key));
    }
    // A key is for no row after its entry went.
    list.apply(names(&[]));
    assert!(keys.iter().all(|&k| list.find(k).is_none()));
}

#[test]
fn a_rename_keeps_the_key() {
    let mut list = files(&["a", "b", "c"]);
    list.apply(told("a", meta(1, 10, 20)));
    let (a, b) = (entry(&list, "a").key, entry(&list, "b").key);
    list.apply(renamed("a", "x"));
    assert_eq!(rows(&list), ["b", "c", "x"]);
    assert_eq!(entry(&list, "x").key, a);
    assert_eq!(entry(&list, "x").meta, Some(meta(1, 10, 20)));
    // What was under the new name is gone.
    list.apply(renamed("x", "b"));
    assert_eq!(rows(&list), ["b", "c"]);
    assert_eq!(entry(&list, "b").key, a);
    assert!(list.find(b).is_none());
}

#[test]
fn a_rename_that_is_told_twice_or_of_nothing_does_nothing() {
    let mut list = files(&["a", "b"]);
    list.apply(renamed("a", "c"));
    let c = entry(&list, "c").key;
    list.apply(renamed("a", "c"));
    list.apply(renamed("never", "b"));
    list.apply(renamed("never", "new"));
    list.apply(renamed("c", "c"));
    assert_eq!(rows(&list), ["b", "c"]);
    assert_eq!(entry(&list, "c").key, c);
}

#[test]
fn a_rename_of_an_unknown_entry_is_made_whole_by_added() {
    // The names were read after all of this was done, and the changes come once more.
    let mut list = files(&["b"]);
    list.apply(renamed("b", "c"));
    list.apply(gone("c"));
    list.apply(renamed("a", "b"));
    assert!(rows(&list).is_empty());
    list.apply(added("b"));
    list.apply(told("b", meta(1, 2, 3)));
    assert_eq!((rows(&list), list.waiting()), (vec!["b"], 0));
}

#[test]
fn a_folder_becomes_an_app_by_its_name() {
    let mut list = Listing::new();
    list.apply(names(&[("Notes", Kind::Folder), ("a.txt", Kind::File)]));
    list.apply(renamed("Notes", "Notes.app"));
    assert_eq!(entry(&list, "Notes.app").kind, Kind::App);
    list.apply(renamed("Notes.app", "Notes"));
    assert_eq!(entry(&list, "Notes").kind, Kind::Folder);
    list.apply(renamed("a.txt", "a.app"));
    assert_eq!(entry(&list, "a.app").kind, Kind::File);
    assert_eq!(Kind::of_folder(".app"), Kind::Folder);
}

#[test]
fn a_second_list_keeps_the_keys_of_what_is_still_there() {
    let mut list = files(&["a", "b", "gone"]);
    list.apply(told("a", meta(1, 10, 20)));
    let a = entry(&list, "a").clone();
    let (b, gone) = (entry(&list, "b").key, entry(&list, "gone").key);
    list.apply(names(&[
        ("a", Kind::File),
        ("b", Kind::Folder),
        ("c", Kind::File),
        ("c", Kind::File),
    ]));
    assert_eq!(rows(&list), ["b", "a", "c"]);
    // With what is known of it.
    assert_eq!(*entry(&list, "a"), a);
    list.apply(told("a", meta(1, 10, 20)));
    assert_eq!(*entry(&list, "a"), a);
    // A file does not become a folder: it is another thing.
    assert_ne!(entry(&list, "b").key, b);
    // What went and came back is new.
    list.apply(names(&[("gone", Kind::File)]));
    assert_ne!(list.at(0).key, gone);
    assert!(list.find(gone).is_none() && list.find(a.key).is_none());
}

#[test]
fn another_file_under_the_same_name_gets_a_new_key() {
    let mut list = files(&["a"]);
    let first = list.at(0).key;
    // The first answer says nothing against the row. Then it grew, but it is the same one.
    list.apply(told("a", meta(1, 10, 20)));
    assert_eq!(list.at(0).key, first);
    list.apply(told("a", meta(1, 11, 21)));
    assert_eq!(list.at(0).key, first);
    list.apply(names(&[("a", Kind::File)]));
    list.apply(told("a", meta(2, 11, 21)));
    let second = list.at(0).key;
    assert_ne!(second, first);
    assert!(list.find(first).is_none());
    // The roots of two volumes have the same number, each in its own service.
    let mut other = meta(2, 11, 21);
    other.id.service += 1;
    let mut roots = list.clone();
    roots.apply(told("a", other));
    assert_ne!(roots.at(0).key, second);
    // Also if the service said nothing in between.
    list.apply(failed("a", Trouble::NotAnswered));
    assert_eq!((list.at(0).key, list.at(0).meta), (second, None));
    list.apply(told("a", meta(3, 11, 21)));
    assert_ne!(list.at(0).key, second);
    // And if only its kind says so.
    let third = list.at(0).key;
    list.apply(Change::Added("a".into(), Kind::Folder));
    assert_ne!(list.at(0).key, third);
    assert_eq!((list.at(0).kind, list.at(0).meta), (Kind::Folder, None));
}

#[test]
fn an_identity_after_an_answer_without_one_is_another_row() {
    for why in [Trouble::NotAllowed, Trouble::NotAnswered] {
        // It may have been another file all the time, and nobody could tell.
        let mut list = files(&["a", "b"]);
        let (a, b) = (entry(&list, "a").key, entry(&list, "b").key);
        list.apply(failed("a", why));
        assert_eq!(entry(&list, "a").key, a);
        list.apply(renamed("a", "c"));
        list.apply(told("c", meta(1, 1, 1)));
        assert_ne!(entry(&list, "c").key, a);
        assert!(list.find(a).is_none());
        // Also if it had this one before: another can have been there in between.
        let c = entry(&list, "c").key;
        list.apply(failed("c", why));
        assert_eq!(entry(&list, "c").key, c);
        list.apply(names(&[("b", Kind::File), ("c", Kind::File)]));
        list.apply(told("c", meta(1, 1, 1)));
        assert_ne!(entry(&list, "c").key, c);
        assert_eq!(entry(&list, "b").key, b);
    }
}

#[test]
fn an_entry_that_is_told_twice_at_once_is_as_the_last_one_says() {
    let mut list = files(&["a", "b"]);
    list.apply(told("a", meta(1, 1, 1)));
    let twice = |last| {
        let first = ("a".to_owned(), Ok(meta(2, 2, 2)));
        Change::Meta(vec![first, ("a".to_owned(), last)])
    };
    let mut other = list.clone();
    list.apply(twice(Err(Trouble::Gone)));
    assert_eq!(rows(&list), ["b"]);
    other.apply(twice(Ok(meta(3, 3, 3))));
    assert_eq!(rows(&other), ["a", "b"]);
    assert_eq!(entry(&other, "a").meta, Some(meta(3, 3, 3)));
    let key = entry(&other, "a").key;
    other.apply(told("a", meta(3, 3, 3)));
    assert_eq!(entry(&other, "a").key, key);
}

#[test]
fn a_service_that_gives_no_numbers_keeps_its_rows() {
    let nothing = |size| Meta {
        id: Identity {
            service: 0,
            file: size,
        },
        ..meta(0, size, 0)
    };
    let mut list = files(&["a"]);
    let key = list.at(0).key;
    list.apply(told("a", nothing(1)));
    list.apply(told("a", nothing(2)));
    assert_eq!((list.at(0).key, list.at(0).meta), (key, Some(nothing(2))));
}

/// A folder with everything in it, all told.
fn full() -> Listing {
    let mut list = Listing::new();
    list.apply(names(&[
        ("small", Kind::File),
        ("Zoo", Kind::Folder),
        ("big", Kind::File),
        ("Edit.app", Kind::App),
        ("away", Kind::Link),
        ("attic", Kind::Folder),
        ("door", Kind::Other),
        ("secret", Kind::File),
        ("big too", Kind::File),
    ]));
    list.apply(Change::Meta(
        [
            ("Zoo", meta(1, 900, 30)),
            ("attic", meta(2, 5, 40)),
            ("big", meta(3, 100, 10)),
            ("small", meta(4, 1, 50)),
            ("Edit.app", meta(5, 700, 20)),
            ("away", meta(6, 3, 0)),
            ("door", meta(7, 0, 60)),
            ("big too", meta(8, 100, 5)),
        ]
        .into_iter()
        .map(|(n, m)| (n.to_owned(), Ok(m)))
        .collect(),
    ));
    list.apply(failed("secret", Trouble::NotAllowed));
    list
}

#[test]
fn folders_come_first_in_every_order_and_both_ways() {
    let mut list = full();
    for (by, down, is) in [
        (
            By::Name,
            false,
            "attic Zoo away big big_too door Edit.app secret small",
        ),
        (
            By::Name,
            true,
            "Zoo attic small secret Edit.app door big_too big away",
        ),
        // The size of a folder or an app says nothing. What has no value comes last both ways.
        (
            By::Size,
            false,
            "attic Zoo door small away big big_too Edit.app secret",
        ),
        (
            By::Size,
            true,
            "attic Zoo big big_too away small door Edit.app secret",
        ),
        (
            By::Time,
            false,
            "Zoo attic big_too big Edit.app small door away secret",
        ),
        (
            By::Time,
            true,
            "attic Zoo door small Edit.app big big_too away secret",
        ),
        (
            By::Kind,
            false,
            "attic Zoo Edit.app big big_too secret small away door",
        ),
        (
            By::Kind,
            true,
            "attic Zoo door away big big_too secret small Edit.app",
        ),
    ] {
        list.order(by, down, false);
        let rows: Vec<_> = rows(&list).iter().map(|r| r.replace(' ', "_")).collect();
        assert_eq!(rows.join(" "), is, "{by:?} {down}");
    }
}

#[test]
fn sorting_by_size_waits_for_all_sizes() {
    let mut list = files(&["a", "b", "c", "d"]);
    list.order(By::Size, false, false);
    assert_eq!(list.waiting(), 4);
    for (left, name, size) in [(3, "a", 9), (2, "c", 1), (1, "b", 5)] {
        list.apply(told(name, meta(size, size, 0)));
        assert_eq!(list.waiting(), left);
        assert_eq!(rows(&list), ["a", "b", "c", "d"]);
        assert_eq!(entry(&list, name).meta.unwrap().size, size);
    }
    // Asked for once more while it waits, it still waits.
    list.order(By::Size, true, false);
    assert_eq!(rows(&list), ["a", "b", "c", "d"]);
    list.order(By::Size, false, false);
    list.apply(told("d", meta(3, 3, 0)));
    assert_eq!(list.waiting(), 0);
    assert_eq!(rows(&list), ["c", "d", "b", "a"]);
}

#[test]
fn rows_stay_where_they_are_while_a_folder_is_read_again() {
    let mut list = files(&["a", "b", "c"]);
    list.order(By::Size, false, false);
    for (name, size) in [("a", 3), ("b", 2), ("c", 1)] {
        list.apply(told(name, meta(size, size, 0)));
    }
    assert_eq!(rows(&list), ["c", "b", "a"]);
    list.apply(names(&["a", "b", "c", "aa"].map(|n| (n, Kind::File))));
    // The new one has no size yet.
    assert_eq!(list.waiting(), 4);
    assert_eq!(rows(&list), ["c", "b", "a", "aa"]);
    list.apply(told("c", meta(1, 100, 0)));
    list.apply(told("aa", meta(4, 0, 0)));
    // Also if it is another file.
    list.apply(told("a", meta(9, 3, 0)));
    assert_eq!(rows(&list), ["c", "b", "a", "aa"]);
    list.apply(told("b", meta(2, 2, 0)));
    assert_eq!(list.waiting(), 0);
    assert_eq!(rows(&list), ["aa", "b", "a", "c"]);
}

#[test]
fn a_new_file_is_last_until_its_size_is_there() {
    let mut list = files(&["b", "c"]);
    list.order(By::Size, true, false);
    list.apply(told("b", meta(2, 2, 0)));
    list.apply(told("c", meta(3, 3, 0)));
    assert_eq!(rows(&list), ["c", "b"]);
    list.apply(added("a"));
    assert_eq!(rows(&list), ["c", "b", "a"]);
    list.apply(told("a", meta(1, 9, 0)));
    assert_eq!(rows(&list), ["a", "c", "b"]);
}

#[test]
fn an_entry_that_goes_is_not_waited_for() {
    let mut list = files(&["a", "b", "c", "d"]);
    list.order(By::Size, false, false);
    list.apply(told("a", meta(1, 9, 0)));
    list.apply(told("b", meta(2, 8, 0)));
    list.apply(failed("c", Trouble::Gone));
    assert_eq!(list.waiting(), 1);
    assert_eq!(rows(&list), ["a", "b", "d"]);
    list.apply(gone("d"));
    assert_eq!(list.waiting(), 0);
    assert_eq!(rows(&list), ["b", "a"]);
}

#[test]
fn a_file_without_a_size_is_shown_all_the_same() {
    for why in [Trouble::NotAllowed, Trouble::NotAnswered] {
        let mut list = files(&["a", "b"]);
        list.apply(failed("a", why));
        assert_eq!(rows(&list), ["a", "b"]);
        assert_eq!((entry(&list, "a").meta, list.waiting()), (None, 1));
    }
}

#[test]
fn a_change_of_what_is_not_there_does_nothing() {
    let mut list = files(&["a"]);
    list.apply(told("b", meta(1, 1, 1)));
    list.apply(failed("b", Trouble::Gone));
    list.apply(gone("b"));
    assert_eq!((rows(&list), list.waiting()), (vec!["a"], 1));
    list.apply(gone("a"));
    list.apply(gone("a"));
    list.apply(told("a", meta(1, 1, 1)));
    assert!(list.is_empty() && list.waiting() == 0);
    list.order(By::Time, true, true);
    assert!(list.is_empty());
}

#[test]
fn an_entry_that_is_added_twice_is_there_once() {
    let mut list = files(&[]);
    list.apply(added("a"));
    list.apply(told("a", meta(1, 1, 1)));
    let a = list.at(0).clone();
    list.apply(added("a"));
    assert_eq!((list.len(), list.at(0), list.waiting()), (1, &a, 0));
}

#[test]
fn the_example_in_the_documentation_is_so() {
    let mut list = Listing::new();
    list.order(By::Size, false, false);
    let all = |last| {
        names(&[
            ("photos", Kind::Folder),
            ("a.txt", Kind::File),
            ("b.txt", Kind::File),
            (last, Kind::File),
        ])
    };
    let mut chosen = 0;
    for (change, is, waiting) in [
        (all("c.txt"), "photos a.txt b.txt c.txt", 4),
        (
            told("b.txt", meta(7, 900, 0)),
            "photos a.txt b.txt c.txt",
            3,
        ),
        (
            Change::Meta(vec![
                ("a.txt".into(), Ok(meta(1, 300, 0))),
                ("photos".into(), Ok(meta(2, 0, 0))),
                ("c.txt".into(), Err(Trouble::Gone)),
            ]),
            "photos a.txt b.txt",
            0,
        ),
        (added("d.txt"), "photos a.txt b.txt d.txt", 1),
        (
            told("d.txt", meta(4, 100, 0)),
            "photos d.txt a.txt b.txt",
            0,
        ),
        (all("d.txt"), "photos d.txt a.txt b.txt", 4),
        (
            told("b.txt", meta(12, 50, 0)),
            "photos d.txt a.txt b.txt",
            3,
        ),
        (
            Change::Meta(vec![
                ("a.txt".into(), Ok(meta(1, 300, 0))),
                ("d.txt".into(), Ok(meta(4, 100, 0))),
                ("photos".into(), Ok(meta(2, 0, 0))),
            ]),
            "photos b.txt d.txt a.txt",
            0,
        ),
    ] {
        list.apply(change);
        assert_eq!(
            (rows(&list).join(" ").as_str(), list.waiting()),
            (is, waiting)
        );
        if chosen == 0 {
            chosen = entry(&list, "b.txt").key;
        }
        // The new file has the name, and not the choice.
        let old = entry(&list, "b.txt")
            .meta
            .is_none_or(|meta| meta.id.file == 7);
        assert_eq!(list.find(chosen).is_some(), old);
    }
}

/// Numbers that look random and are the same in each run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// What must hold whatever was told, against the names and kinds that a test kept by itself.
fn holds(list: &Listing, is: &HashMap<String, Kind>, by: By, down: bool, hidden: bool) {
    let shown: HashMap<_, _> = (0..list.len())
        .map(|i| (list.at(i).name.to_string(), list.at(i).kind))
        .collect();
    let mut wanted = is.clone();
    wanted.retain(|name, _| hidden || !name.starts_with('.'));
    assert_eq!((list.len(), &shown), (wanted.len(), &wanted));
    let mut keys = HashSet::new();
    let mut files = false;
    for i in 0..list.len() {
        let entry = list.at(i);
        assert!(keys.insert(entry.key));
        assert_eq!(list.find(entry.key), Some(entry));
        assert!(
            !(files && entry.kind == Kind::Folder),
            "a folder after a file"
        );
        files |= entry.kind != Kind::Folder;
    }
    // The order comes from the entries alone, not from the way to it.
    let mut again = list.clone();
    again.order(By::Kind, !down, !hidden);
    again.order(by, down, hidden);
    assert_eq!(rows(list), rows(&again));
}

#[test]
fn any_changes_in_any_order_leave_a_whole_list() {
    const NAMES: [&str; 7] = ["a", "A", ".h", "b.app", "é", "\n", "z"];
    let mut dice = Dice(0x5eed_1e55);
    let mut list = Listing::new();
    let mut is = HashMap::new();
    let (mut by, mut down, mut hidden) = (By::Name, false, false);
    // The keys that are there, and those that can never come back.
    let (mut now, mut dead) = (HashSet::new(), HashSet::new());
    for _ in 0..20_000 {
        let name = NAMES[dice.below(7) as usize].to_owned();
        let kind = match dice.below(3) {
            0 => Kind::of_folder(&name),
            1 => Kind::File,
            _ => Kind::Link,
        };
        let change = match dice.below(12) {
            0 => {
                let some: Vec<_> = NAMES
                    .iter()
                    .filter(|_| dice.below(2) == 0)
                    .map(|n| ((*n).to_owned(), Kind::File))
                    .collect();
                is = some.iter().cloned().collect();
                Change::Names(some)
            }
            1..=3 => {
                is.insert(name.clone(), kind);
                Change::Added(name, kind)
            }
            4 => {
                is.remove(&name);
                Change::Gone(name)
            }
            5 | 6 => {
                let to = NAMES[dice.below(7) as usize].to_owned();
                if let Some(kind) = is.remove(&name) {
                    let kind = match kind {
                        Kind::Folder | Kind::App => Kind::of_folder(&to),
                        kind => kind,
                    };
                    is.insert(to.clone(), kind);
                }
                Change::Renamed { from: name, to }
            }
            7 => {
                by = [By::Name, By::Size, By::Kind, By::Time][dice.below(4) as usize];
                (down, hidden) = (dice.below(2) == 0, dice.below(2) == 0);
                list.order(by, down, hidden);
                continue;
            }
            8 => {
                is.remove(&name);
                failed(&name, Trouble::Gone)
            }
            9 => failed(&name, Trouble::NotAllowed),
            _ => told(&name, meta(dice.below(3), dice.below(4), dice.below(4))),
        };
        list.apply(change.clone());
        holds(&list, &is, by, down, hidden);
        let mut all = list.clone();
        all.order(By::Name, false, true);
        // Once more changes nothing.
        list.apply(change);
        let mut twice = list.clone();
        twice.order(By::Name, false, true);
        assert_eq!(rows(&all), rows(&twice));
        assert!((0..all.len()).all(|i| all.at(i) == twice.at(i)));
        let keys: HashSet<_> = (0..all.len()).map(|i| all.at(i).key).collect();
        assert!(keys.is_disjoint(&dead), "a key came back");
        dead.extend(now.difference(&keys));
        now = keys;
    }
}
