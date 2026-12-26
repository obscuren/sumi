//! Under which name a file is saved in `documents`, and whether it may replace one.
//! [`crate::picker`] looks at the folder and asks the person.
use sumi_proto::{ACCESS_DENIED, DAMAGED, NOT_FOUND, Status};

/// What happens if there is something with the proposed name already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// The person is asked whether to replace that file.
    Replace,
    /// The new file gets a number. It never replaces anything.
    Number,
}
/// The last number that is tried.
const LAST: u32 = 99;
/// How long a name may be, in bytes, for the box of Sumi to show all of it.
const LONGEST: usize = 56;
/// How long the search for a free name may take in all. The person sees nothing until it is over.
pub const SEARCH_NS: u64 = 10_000_000_000;

/// The first of "a.csv", "a 2.csv" to "a 99.csv" that is free, and `None` if none is. The ending
/// stays: a name that gets too long with its number loses letters before that.
///
/// An error of `taken` ends the search, as what cannot be told is not free.
pub fn free_name<E>(
    name: &str,
    mut taken: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Option<String>, E> {
    if !taken(name)? {
        return Ok(Some(name.into()));
    }
    let end = name.rfind('.').unwrap_or(name.len());
    let (stem, ending) = name.split_at(end);
    for number in 2..=LAST {
        let number = format!(" {number}");
        let room = LONGEST.saturating_sub(number.len() + ending.len());
        let stem = stem[..stem.floor_char_boundary(room)].trim_end();
        if stem.is_empty() {
            return Ok(None);
        }
        let next = format!("{stem}{number}{ending}");
        if !taken(&next)? {
            return Ok(Some(next));
        }
    }
    Ok(None)
}
/// `look` with a limit, for [`free_name`]: [`SEARCH_NS`] from now on for all looks together, or
/// `deadline` if that is sooner. Each look gets the end, and must not take longer. After it there is
/// no other look, but the error `late`.
pub fn within<E>(
    deadline: u64,
    clock: impl Fn() -> u64,
    late: impl Fn() -> E,
    mut look: impl FnMut(&str, u64) -> Result<bool, E>,
) -> impl FnMut(&str) -> Result<bool, E> {
    let end = clock().saturating_add(SEARCH_NS).min(deadline);
    move |name| {
        if clock() >= end {
            return Err(late());
        }
        look(name, end)
    }
}
/// The name to ask the person about, and what it replaces. `prior` reads the file that has the name,
/// and `taken` only looks whether there is anything. With [`Taken::Number`] nothing is ever replaced,
/// as `prior` is not called.
pub fn target<P, E>(
    name: &str,
    how: Taken,
    prior: impl FnOnce(&str) -> Result<Option<P>, E>,
    taken: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Option<(String, Option<P>)>, E> {
    match how {
        Taken::Replace => Ok(Some((name.into(), prior(name)?))),
        Taken::Number => Ok(free_name(name, taken)?.map(|name| (name, None))),
    }
}
/// Whether something has the name, from how it opened. Whatever opens counts, a folder too, and so do
/// the two answers that say that something is there: it may not be opened, or it is damaged. KuraFS
/// answers `IO` for damage that keeps a file from opening, and after that, as after any other error,
/// nobody knows.
pub fn exists(opened: Result<(), Status>) -> Result<bool, Status> {
    match opened {
        Ok(()) | Err(ACCESS_DENIED | DAMAGED) => Ok(true),
        Err(NOT_FOUND) => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::{body, plain};
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeSet,
        convert::Infallible,
    };
    use sumi_proto::{
        BUSY, IO, UNAVAILABLE,
        app::consent::picker::label,
        dir::publish::{MAX_REQUEST, Publish},
        from_error,
    };

    /// The name that it gets in a folder with these.
    fn named(name: &str, folder: &[&str]) -> Option<String> {
        let taken = |n: &str| Ok::<_, Infallible>(folder.contains(&n));
        free_name(name, taken).unwrap()
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        for (name, folder, expected) in [
            ("a.csv", &[][..], "a.csv"),
            ("a.csv", &["b.csv", "a", "a 2.csv"], "a.csv"),
            ("a.csv", &["a.csv"], "a 2.csv"),
            ("a.csv", &["a.csv", "a 2.csv", "a 4.csv"], "a 3.csv"),
            ("notes", &["notes"], "notes 2"),
            ("a.tar.gz", &["a.tar.gz"], "a.tar 2.gz"),
            ("a 2.csv", &["a 2.csv"], "a 2 2.csv"),
            (
                "Spending by customer.csv",
                &["Spending by customer.csv"],
                "Spending by customer 2.csv",
            ),
        ] {
            assert_eq!(named(name, folder).as_deref(), Some(expected), "{folder:?}");
        }
    }
    #[test]
    fn ninety_nine_taken_is_a_no() {
        let mut folder: Vec<_> = (2..100).map(|n| format!("a {n}.csv")).collect();
        folder.push("a.csv".into());
        let all: Vec<_> = folder.iter().map(String::as_str).collect();
        assert_eq!(named("a.csv", &all), None);
        let all: Vec<_> = all.into_iter().filter(|n| *n != "a 99.csv").collect();
        assert_eq!(named("a.csv", &all).as_deref(), Some("a 99.csv"));
        // It looks 99 times and not once more.
        let mut looks = 0;
        let found = free_name("a.csv", |_| {
            looks += 1;
            Ok::<_, Infallible>(true)
        });
        assert_eq!((found, looks), (Ok(None), 99));
    }
    #[test]
    fn a_long_name_keeps_its_ending() {
        let stem = "n".repeat(52);
        let long = format!("{stem}.csv");
        assert!(label(&long) && long.len() == 56);
        assert_eq!(named(&long, &[]), Some(long.clone()));
        let second = format!("{}.csv", "n".repeat(50) + " 2");
        assert_eq!(named(&long, &[&long]), Some(second));
        // Every number fits, one with two digits too.
        let seen = RefCell::new(BTreeSet::new());
        let none = free_name(&long, |n| {
            assert!(label(n) && n.ends_with(".csv"), "{n}");
            assert!(seen.borrow_mut().insert(n.to_owned()), "{n}");
            Ok::<_, Infallible>(true)
        });
        assert_eq!((none, seen.borrow().len()), (Ok(None), 99));
        // A space where it is cut goes too, and an ending that leaves no room is a no.
        let spaced = format!("{} {}.csv", "n".repeat(49), "nn");
        assert_eq!(
            named(&spaced, &[&spaced]),
            Some(format!("{} 2.csv", "n".repeat(49)))
        );
        let ending = format!("a.{}", "e".repeat(54));
        assert!(label(&ending));
        assert_eq!(named(&ending, &[&ending]), None);
        // The box takes no other letters, but nothing here falls over them.
        let other = format!("{}.csv", "é".repeat(26));
        assert!(named(&other, &[&other]).unwrap().ends_with(" 2.csv"));
    }
    /// A trouble is never taken for a free name, nor passed over for the next number.
    #[test]
    fn only_not_found_is_free() {
        assert_eq!(exists(Err(NOT_FOUND)), Ok(false));
        for there in [Ok(()), Err(ACCESS_DENIED), Err(DAMAGED)] {
            assert_eq!(exists(there), Ok(true), "{there:?}");
        }
        for trouble in [IO, BUSY, UNAVAILABLE, from_error(sumi_abi::Error::TimedOut)] {
            assert_eq!(exists(Err(trouble)), Err(trouble));
            let mut looks = 0;
            let found = free_name("a.csv", |_| {
                looks += 1;
                exists(if looks == 1 { Ok(()) } else { Err(trouble) })
            });
            assert_eq!((found, looks), (Err(trouble), 2));
        }
        // What opens is there, whatever it is: a folder, or a file that is too large.
        let look = body(&picker(), "fnlook(").to_owned();
        assert!(look.contains("ns::open(parent,name,0,until().min(deadline))"));
        assert!(look.contains("Ok((h,_))=>{drop(own(h));Ok(())}"));
        assert!(!look.contains("kind") && !look.contains("stat"));
        let stop = "ifcancelled.load(Ordering::Acquire){returnErr(Failure::Unavailable);}";
        assert!(look.find(stop).unwrap() < look.find("ns::open(").unwrap());
    }
    /// A slow folder costs the person no more than that, and then there is no box.
    #[test]
    fn the_search_has_a_time_of_its_own() {
        const SECOND: u64 = 1_000_000_000;
        assert_eq!(SEARCH_NS, 10 * SECOND);
        let start = 1000 * SECOND;
        // The time for the whole request, how long each look takes, and how many there are.
        for (time, each, expected) in [(120, 3, 4), (120, 10, 1), (5, 3, 2), (0, 1, 0)] {
            let clock = Cell::new(start);
            let end = start + SECOND * time.min(10);
            let mut looks = 0;
            let look = |_: &str, until| {
                assert_eq!(until, end);
                looks += 1;
                clock.set(clock.get() + each * SECOND);
                Ok(true)
            };
            let taken = within(start + time * SECOND, || clock.get(), || "late", look);
            let found = target("a.csv", Taken::Number, |_| Ok(Some(())), taken);
            assert_eq!((found, looks), (Err("late"), expected), "{time} {each}");
        }
        // One that is quick enough finds its name.
        let clock = Cell::new(start);
        let look = |n: &str, _| {
            clock.set(clock.get() + SECOND);
            Ok(n != "a 9.csv")
        };
        let taken = within(u64::MAX, || clock.get(), || "late", look);
        assert_eq!(free_name("a.csv", taken), Ok(Some("a 9.csv".into())));
        // The box after it has what is left of the request's own time.
        let picker = picker();
        let begin = body(&picker, "pubfnbegin_until(");
        let search = "within(deadline,sumi_rt::clock_get,||Failure::Unavailable,|name,end|look(folder,name,end,cancelled))";
        assert_eq!(begin.matches(search).count(), 1);
        assert_eq!(begin.matches("deadline").count(), 2);
        assert_eq!(picker.matches("look(").count(), 2);
    }
    #[test]
    fn a_number_never_replaces() {
        let taken = |n: &str| Ok::<_, Infallible>(n == "a.csv");
        let prior = |_: &str| Ok::<_, Infallible>(Some(7));
        let new = target(
            "a.csv",
            Taken::Number,
            |_| panic!("it looks at the file"),
            taken,
        );
        assert_eq!(new, Ok(Some(("a 2.csv".into(), None::<i32>))));
        let old = target("a.csv", Taken::Replace, prior, |_| panic!("it counts"));
        assert_eq!(old, Ok(Some(("a.csv".into(), Some(7)))));
        let full = target("a.csv", Taken::Number, prior, |_| Ok(true));
        assert_eq!(full, Ok(None));
    }
    /// The person agreed to the name in the box. If something has it by then, the volume refuses, as
    /// the message says that nothing is to be there, and no other name is tried. The volume's side is
    /// tested in `sumi-kurafs-serve`. What builds only for Sumi is read as text here and below.
    #[test]
    fn a_name_taken_meanwhile_is_not_written() {
        let (name, prior) = target(
            "a.csv",
            Taken::Number,
            |_| Ok(Some(())),
            |_| Ok::<_, Infallible>(false),
        )
        .unwrap()
        .unwrap();
        assert_eq!(prior, None);
        let new = Publish {
            name: &name,
            prior: None,
            bytes: b"1,2",
        };
        let mut b = vec![0; MAX_REQUEST];
        let n = new.encode(&mut b).unwrap();
        assert!(Publish::decode(&b[..n]).unwrap().prior.is_none());

        let picker = picker();
        // The name is found once, before the box, which shows that one.
        let begin = body(&picker, "pubfnbegin_until(");
        assert_eq!(begin.matches("target(").count(), 1);
        assert!(begin.find("target(").unwrap() < begin.find("choose_until(").unwrap());
        assert!(begin.contains("choose_until(view,app,&name,purpose,deadline,cancelled)"));
        assert!(
            begin.contains("letpurpose=ifprior.is_some(){Purpose::Replace}else{Purpose::Create}")
        );
        assert_eq!(picker.matches("Purpose::Replace").count(), 1);
        assert_eq!(picker.matches("target(").count(), 1);
        assert!(
            body(&picker, "fncheck(")
                .contains("sumi_proto::EXISTS|sumi_proto::BUSY|NOT_FOUND=>Err(Failure::Changed)")
        );
        // The app hears of a success only.
        let driver = plain(include_str!("driver/picker.rs"));
        assert!(driver.contains("Err(_)=>()"));
        assert_eq!(driver.matches("sumi_exchange::picker::SAVE").count(), 1);
        assert_eq!(driver.matches(".submit()").count(), 1);
    }
    /// With the name goes what the person agreed to replace: without it the volume could not tell that
    /// the file has changed.
    #[test]
    fn what_the_box_showed_is_what_is_written() {
        let picker = picker();
        let begin = body(&picker, "pubfnbegin_until(");
        let (_, after) = begin.split_once("choose_until(").unwrap();
        let agreed = "view,app,&name,purpose,deadline,cancelled)?!=Selection::First{returnOk(None);}\
            Ok(Some(Self{parent,name,prior,expected,bytes:Vec::with_capacity(expected)}))";
        assert_eq!(after, agreed);
        let stage = body(&picker, "pubfnstage(");
        let message = "letprior=self.prior.as_ref().map(|(s,bytes)|Prior{service:s.service_id,\
            file:s.file_id,mtime_ns:s.mtime_ns,bytes});\
            letq=Publish{name:&self.name,prior,bytes:&self.bytes};";
        assert_eq!(stage.matches(message).count(), 1);
        assert_eq!(stage.matches("q.encode(&mutb)").count(), 1);
        assert_eq!(picker.matches("Publish{").count(), 1);
        for change in ["self.name=", "self.prior=", "letq="] {
            let expected = usize::from(change == "letq=");
            assert_eq!(picker.matches(change).count(), expected, "{change}");
        }
    }
    /// The worker can be done just as the screen locks, the app ends or the time is over.
    #[test]
    fn nothing_is_written_after_a_lock_or_a_cancel() {
        let driver = plain(include_str!("driver/picker.rs"));
        let settle = body(&driver, "fnsettle_pick(");
        let ended = "ifletSome(reply)=&pending.reply&&(clock_get()>=pending.until\
            ||!self.still_asks(pending.instance,&pending.asker)\
            ||!matches!(wait_one(raw(reply),SIG_PEER_CLOSED,0),Err(Error::TimedOut)))\
            {pending.cancelled.store(true,Ordering::Release);pending.reply=None;}";
        let write = "ifpending.reply.is_some()&&clock_get()<pending.until\
            &&letOk(publication)=staged.submit(){";
        for part in [ended, write] {
            assert_eq!(settle.matches(part).count(), 1, "{part}");
        }
        assert!(settle.find(ended).unwrap() < settle.find(write).unwrap());
    }
    fn picker() -> String {
        plain(include_str!("picker.rs"))
    }
}
