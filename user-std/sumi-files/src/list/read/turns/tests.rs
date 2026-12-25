use super::*;
use crate::list::Identity;
use std::cell::{Cell, RefCell};

const META: Meta = Meta {
    size: 1,
    mtime_ns: 2,
    mode: 0o755,
    id: Identity {
        service: 1,
        file: 1,
    },
};

/// How long a mount takes that is well.
const WELL_NS: u64 = 1_000_000;

/// Mounts of folders, of which those with a name in `hang` never answer.
fn mounts(names: &[&str], hang: &[&str]) -> (Turns, Vec<(String, Kind)>, Vec<String>, u64) {
    let clock = Cell::new(5);
    let asked = RefCell::default();
    let mut turns = Turns::default();
    let entries = names
        .iter()
        .map(|&n| (n.to_owned(), kind::REMOTE))
        .collect();
    let kinds = turns.kinds(
        entries,
        || clock.get(),
        |name, until| {
            Vec::push(&mut asked.borrow_mut(), name.to_owned());
            assert!(until > clock.get());
            if hang.contains(&name) {
                clock.set(until);
                return None;
            }
            clock.set(clock.get() + WELL_NS);
            Some(kind::DIR)
        },
    );
    (turns, kinds, asked.into_inner(), clock.get() - 5)
}

fn kinds(all: &[(String, Kind)]) -> Vec<Kind> {
    all.iter().map(|(_, kind)| *kind).collect()
}

#[test]
fn a_mount_that_hangs_takes_no_time_from_the_others() {
    let (mut turns, all, _, took) = mounts(&["bad", "etc", "home"], &["bad"]);
    assert_eq!(kinds(&all), [Kind::Other, Kind::Folder, Kind::Folder]);
    assert_eq!(all[0].0, "bad");
    assert_eq!(took, MOUNT_NS + 2 * WELL_NS);
    // The same with size and time: it is told as not answered, and the others are still asked.
    let late = turns.look("bad", 7, |until| {
        assert_eq!(until, 7 + MOUNT_ANSWER_NS);
        Err(Failed::Late)
    });
    assert_eq!(late, Err(Trouble::NotAnswered));
    assert!(!turns.silent());
    let home = turns.look("home", 7, |_| Ok((kind::DIR, META)));
    assert_eq!(home, Ok((Kind::Folder, META)));
}

#[test]
fn all_mounts_together_have_a_limit_and_a_second_turn() {
    let names = ["a", "b", "c", "d", "e", "home"];
    let (mut turns, all, asked, took) = mounts(&names, &names[1..5]);
    // The last one that is asked has only what is left.
    assert_eq!(took, MOUNTS_NS);
    // Nobody had time to ask this one, but it is there.
    assert_eq!(asked, names[..5]);
    assert_eq!(all[5], ("home".to_owned(), Kind::Other));
    let home = turns.look("home", 0, |_| Ok((kind::DIR, META)));
    assert_eq!(home, Ok((Kind::Folder, META)));
}

#[test]
fn a_service_that_has_the_whole_folder_is_silent_after_one_answer_that_is_late() {
    let mut turns = Turns::default();
    let entries = vec![("a".into(), kind::FILE), ("b.app".into(), kind::DIR)];
    let all = turns.kinds(entries, || 0, |_, _| panic!("it is no mount"));
    assert_eq!(kinds(&all), [Kind::File, Kind::App]);
    let refused = turns.look("a", 0, |until| {
        assert_eq!(until, ANSWER_NS);
        Err(Failed::Said(Trouble::NotAllowed))
    });
    assert_eq!((refused, turns.silent()), (Err(Trouble::NotAllowed), false));
    let late = turns.look("a", 0, |_| Err(Failed::Late));
    assert_eq!((late, turns.silent()), (Err(Trouble::NotAnswered), true));
}
