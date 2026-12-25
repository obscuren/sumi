//! Two requests one after the other, for two files of one name and one size. The service of the
//! copies loses changes, and the first copy can be under its other name again.
use super::*;
use crate::disk::memory::HOME;

type Make = fn(&Memory, &[&str], &str) -> Request;

#[test]
fn a_copy_that_comes_back_is_not_taken_for_the_next_one() {
    for first in [copy as Make, moving] {
        for second in [copy as Make, moving] {
            for answer in [KeepBoth, Replace] {
                for back in 1..14 {
                    for step in 1.. {
                        let disk = Memory::new();
                        disk.put("/apps/a/x", "text 1");
                        disk.put("/apps/b/x", "text 2");
                        disk.keep();
                        disk.restarts.set(true);
                        let request = first(&disk, &["/apps/a/x"], "/home/me");
                        assert_eq!(quietly(&disk, request).done, 1);
                        let request = second(&disk, &["/apps/b/x"], "/home/me");
                        let before = disk.calls.borrow().len();
                        disk.before(move |disk, _| {
                            if disk.calls.borrow().len() == before + step {
                                disk.restart(HOME, back);
                            }
                            None
                        });
                        let outcome = go(&disk, request, &Person::always(answer));
                        let at = format!("{back} back at {step}: {outcome:?}\n{:#?}", disk.all());
                        let there = disk.all().into_iter().filter(|(path, _)| !is_part(path));
                        let there: Vec<_> = there.collect();
                        let has = |text| there.iter().any(|(_, now)| now == text);
                        assert!(has("text 1") && has("text 2"), "{at}");
                        let copied = |(path, now): &(String, String)| {
                            path.starts_with(HOME) && !path.starts_with(TRASH) && now == "text 2"
                        };
                        assert_eq!(there.iter().any(copied), outcome.done == 1, "{at}");
                        if disk.calls.borrow().len() < before + step {
                            break;
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_copy_whose_identity_is_given_again_is_told() {
    // Nothing can make folders alone safe. So the first copy can be lost as a whole, and the second
    // one gets its identity, and its name.
    let items = ["/apps/a/t", "/apps/b/t"];
    let mut told = 0;
    for make in [copy as Make, moving] {
        for answer in [KeepBoth, Replace] {
            for old in [false, true] {
                for (back, step) in (1..14).flat_map(|back| (1..70).map(move |step| (back, step))) {
                    let disk = Memory::new();
                    disk.folder("/apps/a/t/one");
                    disk.folder("/apps/b/t/two");
                    if old {
                        disk.put("/home/me/t", "old");
                    }
                    let request = make(&disk, &items, "/home/me");
                    disk.restarts.set(true);
                    disk.before(move |disk, _| {
                        if disk.calls.borrow().len() == step {
                            disk.restart(HOME, back);
                        }
                        None
                    });
                    let outcome = go(&disk, request, &Person::always(answer));
                    let all = disk.all();
                    let at = format!("{back} back at {step}: {outcome:?}\n{all:#?}");
                    let mut left_out = 0;
                    for (item, end) in items.iter().zip(["/one/", "/two/"]) {
                        let copied = |path: &String| path.starts_with(HOME) && path.ends_with(end);
                        let there = all.keys().any(|path| copied(path) && !is_part(path));
                        let item = place(item);
                        let left = outcome.left.iter().any(|(at, _)| item.holds(at));
                        assert!(there || left, "{item:?}, {at}");
                        left_out += usize::from(left);
                    }
                    if old {
                        assert!(all.values().any(|text| text == "old"), "{at}");
                    }
                    for held in &outcome.elsewhere {
                        assert!(disk.meta(held.as_str()).is_some(), "{at}");
                    }
                    assert_eq!(outcome.done + left_out, 2, "{at}");
                    told += left_out;
                }
            }
        }
    }
    assert!(told > 0);
}

#[test]
fn what_the_second_copy_replaced_is_not_told_for_the_first_one() {
    for make in [copy as Make, moving] {
        let disk = Memory::new();
        disk.folder("/apps/a/t/one");
        disk.folder("/apps/b/t/two");
        disk.put("/home/me/t", "old");
        disk.keep();
        let request = make(&disk, &["/apps/a/t", "/apps/b/t"], "/home/me");
        disk.restarts.set(true);
        let mut copies = 0;
        disk.before(move |disk, call| {
            let begins = |at: &Place| at.name().is_some_and(is_part);
            copies += usize::from(matches!(call, Call::MakeFolder(at) if begins(at)));
            if copies == 2 {
                copies += 1;
                // Of the first one nothing is left, and `old` is back.
                disk.restart(HOME, 100);
            }
            None
        });
        let outcome = go(&disk, request, &Person::always(Replace));
        assert_eq!(why(&outcome), [("/apps/a/t", Why::Lost)]);
        assert_eq!((outcome.done, outcome.elsewhere), (1, vec![]));
        assert!(disk.meta("/home/me/t/two").is_some());
        assert_eq!(disk.text("/home/me/.trash/1/t").unwrap(), "old");
    }
}
