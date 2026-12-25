//! Every change to files: a [`Request`] goes in, and an [`Outcome`] comes out.
//!
//! Three rules hold for each of them:
//!
//! - **Nothing is replaced** but what a person was asked about and said yes to, and that goes to
//!   the Trash.
//! - **What was chosen is what is changed.** An [`Item`] says which file it is and not only where. If
//!   another one is there by now, nothing happens to it.
//! - **Each file is whole somewhere at every moment**, under a name that a person can find. So a
//!   source goes only when its copy is complete, has its name and is safe on its disk.
pub mod copy;
pub mod trash;
mod tree;
pub mod undo;

use crate::{
    disk::Disk,
    list::{Identity, Kind, Trouble},
    name::{self, Bad, beside},
    place::{BadPlace, Place},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};
use tree::{NAMES, Names};

/// A file or folder that a person chose: this one, and not whatever is at that place later.
///
/// A service that cannot tell its files apart gives no identity to make one of.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Item {
    pub place: Place,
    pub id: Identity,
}

/// One of the two things that want the same name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Side {
    pub item: Item,
    pub kind: Kind,
    pub size: u64,
    pub mtime_ns: u64,
}

/// `source` should get the name that `target` has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Clash {
    pub source: Side,
    pub target: Side,
    /// Whether [`Answer::Replace`] is possible.
    pub replace: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Answer {
    /// The target goes to the Trash. A folder goes as a whole: the two are not joined.
    Replace,
    /// The source gets another name.
    KeepBoth,
    Skip,
}

/// Who answers for the person.
pub trait Asker {
    /// With `true` the answer is for all clashes that are still to come. `None` cancels.
    ///
    /// The same clash comes again if the target changed before the answer was there. `Replace` for
    /// all is not an answer to one where `replace` is `false`, so that one is asked about too.
    fn ask(&self, clash: &Clash) -> Option<(Answer, bool)>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    /// A new folder in the folder `at`.
    NewFolder {
        at: Item,
        name: String,
    },
    Rename {
        item: Item,
        name: String,
    },
    /// Into the folder `to`.
    Copy {
        items: Vec<Item>,
        to: Item,
    },
    /// Into the folder `to`.
    Move {
        items: Vec<Item>,
        to: Item,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Progress {
    /// How many of the items are finished with, also those that were left.
    pub done: usize,
    pub items: usize,
    /// How many bytes were copied so far.
    pub bytes: u64,
}

/// Why something was left as it was.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Why {
    Trouble(Trouble),
    /// It is not the one that was chosen, or it changed while it was moved.
    Changed,
    Skipped,
    /// The home, or a folder that holds it.
    Protected,
    /// A folder cannot go into itself.
    IntoItself,
    /// This name cannot be given.
    Bad(Bad),
    /// It was done, and before the request ended it was not there any more, or some of it. Its
    /// service ended and began again without its last changes, or somebody renamed, moved or removed
    /// it. It does not say that the file is lost.
    Lost,
    /// There are more files in it than one step can keep in mind. Nothing of it was changed.
    TooMany,
}

/// What [`undo`] needs to take a change back. There is none yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Step {}

/// What became of a [`Request`].
///
/// Each item is either `done`, or `left` names it or something in it. If it is something in it, the
/// copy has its name all the same, without that or with a doubt about it.
///
/// If `left` names the item itself, it can have a copy under a real name too, and then it is in
/// `both`. If it is not, there is none, but for [`Trouble::NotAnswered`] and [`Trouble::Damaged`]:
/// then one has to look.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Outcome {
    /// How many items are as it was asked for, with all that is in them.
    pub done: usize,
    pub left: Vec<(Place, Why)>,
    /// How many more there are like those in `left`, which has no end otherwise.
    pub more: usize,
    /// Where something was, and where its copy is. It was to move and stayed, or its copy was not
    /// all there any more when it was looked at. What is missing in one of the two is in `left`.
    /// Sorted by the copies.
    pub both: Vec<(Place, Place)>,
    /// Copies that are not whole, have no real name, and could not be taken away.
    pub unfinished: Vec<Place>,
    /// Where something is now that was replaced and could not go back to its place. Or nobody can say
    /// whether what replaced it has the name.
    pub elsewhere: Vec<Place>,
    /// The person stopped it. What was not done yet is in `left`.
    pub cancelled: bool,
    pub step: Option<Step>,
}

/// Where things go that a person can have back: the Trash.
trait Bin {
    /// Whether `item` can go there. It says yes only for something on the volume of the home.
    fn can_hold(&self, disk: &dyn Disk, item: &Item) -> bool;
    /// Puts `item` there and says where it is now. If it fails, also because the Trash cannot hold
    /// it, `item` is where it was.
    fn put(&self, disk: &dyn Disk, item: &Item) -> Result<Item, Why>;
    /// Gives back what [`put`](Bin::put) put there, and nothing else that is at that place by now.
    /// It fails if `to` is taken.
    fn back(&self, disk: &dyn Disk, held: &Item, to: &Place) -> Result<(), Why>;
}

/// There is no Trash yet, so nothing is replaced, and nothing leaves the volume of the home.
struct NoBin;

impl Bin for NoBin {
    fn can_hold(&self, _: &dyn Disk, _: &Item) -> bool {
        false
    }

    fn put(&self, _: &dyn Disk, _: &Item) -> Result<Item, Why> {
        Err(Trouble::NotPossible.into())
    }

    fn back(&self, _: &dyn Disk, _: &Item, _: &Place) -> Result<(), Why> {
        Err(Trouble::NotPossible.into())
    }
}

const CANCELLED: Why = Why::Trouble(Trouble::Cancelled);
const FULL: Why = Why::Trouble(Trouble::Full);

/// How often another name is tried if somebody else has it, or takes it just before.
const TRIES: usize = 100;

/// How many items that got their names are kept in mind before they are looked for.
const NAMED: usize = 1000;

/// How many files are tried, if the disk does not keep what it has, before that is given up.
const SYNCS: usize = 3;

/// How many places `left` can have before only the first one in each item is added.
const TOLD: usize = 1000;

/// The mode of a new folder: others may look and not change, as with `mkdir`.
const NEW_FOLDER: u16 = 0o755;

impl From<Trouble> for Why {
    fn from(trouble: Trouble) -> Self {
        Self::Trouble(trouble)
    }
}

impl From<Bad> for Why {
    fn from(bad: Bad) -> Self {
        Self::Bad(bad)
    }
}

impl From<BadPlace> for Why {
    fn from(bad: BadPlace) -> Self {
        Self::Bad(match bad {
            BadPlace::Empty => Bad::Empty,
            BadPlace::Name(bad) => bad,
            BadPlace::TooLong => Bad::TooLong,
        })
    }
}

/// Whether a look says that the thing is not there, and not only that nobody knows.
fn is_gone(looked: Result<(), Why>) -> bool {
    matches!(looked, Err(Why::Changed | Why::Trouble(Trouble::Gone)))
}

fn is_folder(kind: Kind) -> bool {
    matches!(kind, Kind::Folder | Kind::App)
}

/// Does what `request` says and tells how far it is.
///
/// When `cancel` gets `true`, the copy that is not finished is taken away and the rest is left. What
/// is finished stays, and the outcome says so. A move to another volume whose copy has its name is
/// brought to its end.
pub fn run(
    disk: &dyn Disk,
    request: Request,
    asker: &dyn Asker,
    cancel: &AtomicBool,
    tell: &mut dyn FnMut(Progress),
) -> Outcome {
    run_with(disk, &NoBin, request, asker, cancel, tell)
}

fn run_with(
    disk: &dyn Disk,
    bin: &dyn Bin,
    request: Request,
    asker: &dyn Asker,
    cancel: &AtomicBool,
    tell: &mut dyn FnMut(Progress),
) -> Outcome {
    let mut run = Run {
        disk,
        bin,
        asker,
        cancel,
        tell,
        progress: Progress::default(),
        outcome: Outcome::default(),
        for_all: None,
        for_others: None,
        named: Vec::new(),
        first: 0,
        both: BTreeMap::new(),
        elsewhere: Vec::new(),
        number: None,
    };
    match request {
        Request::NewFolder { at, name } => run.each(vec![at], |run, at| run.new_folder(at, &name)),
        Request::Rename { item, name } => run.each(vec![item], |run, item| run.rename(item, &name)),
        Request::Copy { items, to } => run.each_numbered(items, |run, item| run.copy(item, &to)),
        Request::Move { items, to } => run.each_numbered(items, |run, item| run.move_to(item, &to)),
    }
    run.tell_elsewhere();
    run.outcome.both = run
        .both
        .into_iter()
        .map(|(copy, item)| (item, copy))
        .collect();
    run.outcome
}

/// A request while it is carried out.
struct Run<'a> {
    disk: &'a dyn Disk,
    bin: &'a dyn Bin,
    asker: &'a dyn Asker,
    cancel: &'a AtomicBool,
    tell: &'a mut dyn FnMut(Progress),
    progress: Progress,
    outcome: Outcome,
    /// The answer for all clashes.
    for_all: Option<Answer>,
    /// The answer for all clashes in which nothing can be replaced, if the one for all is
    /// [`Answer::Replace`].
    for_others: Option<Answer>,
    /// What got its name in this request, in this order, and could be lost again.
    named: Vec<Named>,
    /// Where in `left` the item begins that is being done.
    first: usize,
    /// [`Outcome::both`] the other way round, so that a copy that goes is found at once.
    both: BTreeMap<Place, Place>,
    /// What is in the Trash and should not be, or perhaps not. It can still go back.
    elsewhere: Vec<Item>,
    /// The random number for the next copy, if there is one already.
    number: Option<u64>,
}

/// Something that has its new name: an item, or what was replaced and went back.
struct Named {
    /// Where the source is or was. `None`: it is no item, and got its own name back.
    item: Option<Place>,
    now: Item,
    /// The name that the copy had for the time being.
    before: Option<Place>,
    /// A file in it, if it has one.
    file: Option<Place>,
    /// What had the name before. For what went back, it is that itself.
    held: Option<Held>,
    /// Where it went in the Trash when a later item replaced it.
    replaced: Option<Item>,
    /// Whether it counts as done.
    done: bool,
}

/// What is in the Trash to make room for an item.
struct Held {
    item: Item,
    /// It is the copy of an earlier item, which stayed here in its old place.
    copy_of: Option<Place>,
}

/// The name that an item is to get in its new folder.
struct Name {
    text: String,
    /// What has the name, and goes to the Trash.
    replaces: Option<Side>,
    /// It is not the item's own name, and another one will do as well.
    other: bool,
}

impl Run<'_> {
    /// Does `one` with each item, if there are random numbers for the copies. Without them nothing
    /// is begun, also if a rename would do.
    fn each_numbered(
        &mut self,
        items: Vec<Item>,
        mut one: impl FnMut(&mut Self, &Item) -> Result<(), Why>,
    ) {
        let number = self.disk.random();
        self.number = number.ok();
        self.each(items, |run, item| {
            number?;
            one(run, item)
        });
    }

    fn each(&mut self, items: Vec<Item>, mut one: impl FnMut(&mut Self, &Item) -> Result<(), Why>) {
        self.progress.items = items.len();
        // The rest is not tried after these two: a full disk would be filled again for each.
        let mut end = None;
        for item in items {
            if self.cancelled() {
                end.get_or_insert(CANCELLED);
            }
            let (left, more) = (self.outcome.left.len(), self.outcome.more);
            self.first = left;
            match end.map_or_else(|| one(self, &item), Err) {
                Ok(()) if self.outcome.left.len() == left => self.outcome.done += 1,
                Ok(()) => {
                    if let Some(named) = self.named.last_mut()
                        && named.item.as_ref() == Some(&item.place)
                    {
                        named.done = false;
                    }
                }
                Err(why) => {
                    // Nothing was made, so what is missing in it is of no interest.
                    self.outcome.left.truncate(left);
                    self.outcome.more = more;
                    self.outcome.left.push((item.place, why));
                    if why == CANCELLED || why == FULL {
                        end = Some(why);
                    }
                }
            }
            self.progress.done += 1;
            (self.tell)(self.progress);
            if self.named.len() >= NAMED {
                self.settle();
                debug_assert!(self.named.len() < NAMED);
            }
        }
        self.outcome.cancelled = end == Some(CANCELLED);
        // A new name that is lost after the end would leave what it replaced in the Trash, untold.
        if self.named.iter().any(|one| one.held.is_some()) {
            self.sync_named();
        }
        self.still_there();
    }

    /// Makes safe what has its name so far, so that it can be looked for now and then forgotten: the
    /// person can choose more items than there is memory for.
    fn settle(&mut self) {
        let safe = self.sync_named();
        let all_there = self.still_there();
        // A service can still take back its last changes, but not that many.
        let keep = if safe && all_there { 0 } else { NAMED / 2 };
        let old = self.named.len().saturating_sub(keep);
        self.named.drain(..old);
    }

    /// Brings everything that got its name to the disk. All of it is on one volume, so one file is
    /// enough. The last one has the best chance to be where it was.
    fn sync_named(&self) -> bool {
        let mut failed = 0;
        for file in self.named.iter().rev().filter_map(|one| one.file.as_ref()) {
            match self.disk.sync(file) {
                Ok(()) => return true,
                // Somebody took this one away, or closed it.
                Err(Trouble::Gone | Trouble::NotAllowed) => {}
                Err(_) => failed += 1,
            }
            // It is not this one file, and each next one can take long.
            if failed == SYNCS {
                break;
            }
        }
        false
    }

    /// Looks whether everything that got its name still has it, and says whether that is so. A
    /// service that ends loses its last changes and no earlier ones. So if one is lost, those that
    /// were looked at before it can be gone too by now, and all are looked at again.
    fn still_there(&mut self) -> bool {
        self.given_again();
        let mut all_there = true;
        loop {
            let mut named = std::mem::take(&mut self.named);
            let count = named.len();
            let mut silent = false;
            named.retain_mut(|one| {
                // After one that got no answer, each other one would wait for it too.
                let now = match silent {
                    true => Err(Trouble::NotAnswered.into()),
                    false => self.look_for(one),
                };
                let Err(why) = now else {
                    return true;
                };
                silent |= why == Trouble::NotAnswered.into();
                self.not_there(one, why);
                false
            });
            let same = named.len() == count;
            // What went back meanwhile was the last change, and can be lost too.
            named.append(&mut self.named);
            self.named = named;
            if same {
                return all_there;
            }
            all_there = false;
        }
    }

    /// Takes out each copy whose identity a later one has: it was lost as a whole, and then its
    /// identity was given again. This can be with folders alone, which nothing can make safe.
    fn given_again(&mut self) {
        let mut later = BTreeSet::new();
        let copies = self.named.iter().enumerate().rev();
        let copies = copies.filter(|(_, one)| one.before.is_some());
        let lost = copies.filter(|(_, one)| !later.insert(one.now.id.file));
        let lost: Vec<_> = lost.map(|(at, _)| at).collect();
        for at in lost {
            let mut one = self.named.remove(at);
            // What it replaced went to the Trash after it was made, so that was taken back too.
            one.held = None;
            self.not_there(&mut one, Why::Lost);
        }
    }

    /// Looks whether `one` has its name. If a later item replaced it, it can be in the Trash too. That
    /// comes first: a service that ends can bring it from there to its name, and not the other way.
    fn look_for(&self, one: &Named) -> Result<(), Why> {
        let looked = one.replaced.as_ref().map(|held| self.same(held));
        let looked = match looked.map(|now| now.map_err(copy::lost)) {
            None | Some(Err(Why::Lost)) => self.same(&one.now).map_err(copy::lost),
            Some(looked) => looked,
        };
        looked.map(drop)
    }

    /// Tells that `one` is not where it got its name, or that nobody can say.
    fn not_there(&mut self, one: &mut Named, why: Why) {
        if why != Trouble::NotAnswered.into()
            && let Some(before) = &one.before
        {
            self.unfinished(before.clone(), Some(one.now.id));
        }
        let copy_of = one.held.as_ref().and_then(|held| held.copy_of.as_ref());
        // Another item can have a copy of that name by now.
        if why == Why::Lost && self.both.get(&one.now.place) == one.item.as_ref().or(copy_of) {
            self.both.remove(&one.now.place);
        }
        if let Some(held) = one.held.take() {
            // It goes back once. If that is lost again, or nobody knows, one hears where it is.
            if why == Why::Lost && one.item.is_some() {
                self.give_back(held, &one.now.place);
            } else {
                self.elsewhere.push(held.item);
            }
        }
        if let Some(item) = &one.item {
            self.outcome.done -= usize::from(one.done);
            self.outcome.left.push((item.clone(), why));
        }
    }

    /// Gives `held`, which made room for something that does not have the name `at` now, that name
    /// back. If it cannot be, also because something else has the name, one hears where it is.
    fn give_back(&mut self, held: Held, at: &Place) {
        if self.bin.back(self.disk, &held.item, at).is_ok() {
            // What had this name since is not there.
            self.both.remove(at);
            if let Some(item) = &held.copy_of {
                self.both.insert(at.clone(), item.clone());
            }
            self.named.push(Named {
                item: None,
                now: Item {
                    place: at.clone(),
                    id: held.item.id,
                },
                before: None,
                file: None,
                held: Some(held),
                replaced: None,
                done: false,
            });
        } else {
            self.elsewhere.push(held.item);
        }
    }

    /// Tells where the things are that could not go back. That is looked at last: a service that
    /// ends can bring one back to its name after all.
    fn tell_elsewhere(&mut self) {
        let mut silent = false;
        for held in std::mem::take(&mut self.elsewhere) {
            // After one that got no answer, each other one would wait for it too.
            let now = match silent {
                true => Err(Trouble::NotAnswered.into()),
                false => self.same(&held).map(drop),
            };
            silent |= now == Err(Trouble::NotAnswered.into());
            if !is_gone(now) {
                self.outcome.elsewhere.push(held.place);
            }
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn leave(&mut self, place: Place, why: impl Into<Why>) {
        let left = &mut self.outcome.left;
        if left.len() < TOLD || left.len() == self.first {
            left.push((place, why.into()));
        } else {
            self.outcome.more += 1;
        }
    }

    /// How many things were told so far.
    fn told(&self) -> usize {
        self.outcome.left.len() + self.outcome.more
    }

    /// Whether `item` is still there, or nobody can say.
    fn perhaps(&self, item: &Item) -> bool {
        !is_gone(self.same(item).map(drop))
    }

    /// Gives `from` the free name `to`. If the answer is lost, one look says whether it has it.
    fn give(&self, from: &Item, to: &Place) -> Result<(), Why> {
        match self.disk.rename_new(&from.place, to) {
            Err(Trouble::NotAnswered | Trouble::Damaged)
                if self.side(to).is_ok_and(|(now, _)| now.item.id == from.id) =>
            {
                Ok(())
            }
            named => Ok(named?),
        }
    }

    /// What is at `at` now, and its mode.
    fn side(&self, at: &Place) -> Result<(Side, u16), Trouble> {
        let (kind, meta) = self.disk.look(at)?;
        let side = Side {
            item: Item {
                place: at.clone(),
                id: meta.id,
            },
            kind,
            size: meta.size,
            mtime_ns: meta.mtime_ns,
        };
        Ok((side, meta.mode))
    }

    /// Looks whether `item` is still the one that was chosen.
    fn same(&self, item: &Item) -> Result<(Side, u16), Why> {
        if item.id.service == 0 {
            return Err(Trouble::NotPossible.into());
        }
        let now = self.side(&item.place)?;
        if now.0.item.id != item.id {
            return Err(Why::Changed);
        }
        Ok(now)
    }

    /// Looks whether `to` is still the folder that was chosen.
    fn same_folder(&self, to: &Item) -> Result<(), Why> {
        let (now, _) = self.same(to)?;
        if !is_folder(now.kind) {
            return Err(Trouble::NotPossible.into());
        }
        Ok(())
    }

    /// Whether `at` is the thing `id` or somewhere below it. A folder can have two places, so its
    /// identity counts and not only its path.
    fn within(&self, at: &Place, id: Identity) -> Result<bool, Trouble> {
        let mut next = Some(at.clone());
        while let Some(at) = next {
            match self.disk.look(&at) {
                Ok((_, meta)) if meta.id == id => return Ok(true),
                // One can go through a folder that one cannot look at.
                Ok(_) | Err(Trouble::NotAllowed) => {}
                Err(trouble) => return Err(trouble),
            }
            next = at.parent();
        }
        Ok(false)
    }

    fn new_folder(&mut self, at: &Item, name: &str) -> Result<(), Why> {
        name::check(name)?;
        self.same_folder(at)?;
        Ok(self.disk.make_folder(&at.place.join(name)?, NEW_FOLDER)?)
    }

    fn rename(&mut self, item: &Item, name: &str) -> Result<(), Why> {
        name::check(name)?;
        self.movable(item)?;
        self.same(item)?;
        if item.place.name() == Some(name) {
            return Ok(());
        }
        let folder = item.place.parent().ok_or(Trouble::NotPossible)?;
        self.give(item, &folder.join(name)?)
    }

    /// The home and what holds it stay where they are.
    fn movable(&self, item: &Item) -> Result<(), Why> {
        if item.place.holds(self.disk.home()) {
            return Err(Why::Protected);
        }
        Ok(())
    }

    /// Whether `target` can go to the Trash to make room for `source`. Not if it is the source, or
    /// would take the source along.
    fn can_replace(&self, source: &Side, target: &Side) -> bool {
        let target = &target.item;
        !target.place.holds(self.disk.home())
            && self.within(&source.item.place, target.id) == Ok(false)
            && self.bin.can_hold(self.disk, target)
    }

    /// Finds the name for `source` in the folder `to`. If its own is taken, the person is asked.
    fn name_in(&mut self, source: &Side, to: &Place) -> Result<Name, Why> {
        let own = source.item.place.name().ok_or(Trouble::NotPossible)?;
        name::check(own)?;
        let at = to.join(own)?;
        let free = || Name {
            text: own.to_owned(),
            replaces: None,
            other: false,
        };
        loop {
            let target = match self.side(&at) {
                Ok((target, _)) => target,
                Err(Trouble::Gone) => return Ok(free()),
                Err(trouble) => return Err(trouble.into()),
            };
            let clash = Clash {
                replace: self.can_replace(source, &target),
                source: source.clone(),
                target,
            };
            let answer = match self.known(clash.replace) {
                Some(answer) => answer,
                None => {
                    let (answer, all) = self.asker.ask(&clash).ok_or(CANCELLED)?;
                    if self.cancelled() {
                        return Err(CANCELLED);
                    }
                    // It was not offered, so it is no answer for the others either.
                    if answer == Answer::Replace && !clash.replace {
                        return Err(Trouble::NotPossible.into());
                    }
                    // Minutes can have gone by.
                    let now = self.side(&at).map(|(now, _)| now);
                    match now {
                        Ok(now) if now == clash.target => {}
                        Err(Trouble::Gone) if answer != Answer::Skip => return Ok(free()),
                        Err(Trouble::Gone) => {}
                        // For all is for all, and these two do nothing to the target.
                        _ if all && answer != Answer::Replace => {}
                        _ => continue,
                    }
                    if all {
                        self.remember(answer, clash.replace);
                    }
                    answer
                }
            };
            return match answer {
                Answer::Skip => Err(Why::Skipped),
                Answer::KeepBoth => self.name_beside(own, to, &[]),
                Answer::Replace => Ok(Name {
                    replaces: Some(clash.target),
                    ..free()
                }),
            };
        }
    }

    /// The answer that the person gave for all, if it is one for a clash like this.
    fn known(&self, replace: bool) -> Option<Answer> {
        match self.for_all {
            Some(Answer::Replace) if !replace => self.for_others,
            answer => answer,
        }
    }

    fn remember(&mut self, answer: Answer, replace: bool) {
        if self.for_all == Some(Answer::Replace) && !replace {
            self.for_others = Some(answer);
        } else {
            self.for_all = Some(answer);
        }
    }

    /// The next free name beside `own` that is not among those that were `refused`.
    fn name_beside(&self, own: &str, to: &Place, refused: &[String]) -> Result<Name, Why> {
        let names = Names::read(self.disk, to, NAMES)?;
        let taken = |name: &str| names.has(name) || refused.iter().any(|no| no == name);
        Ok(Name {
            text: beside(own, taken),
            replaces: None,
            other: true,
        })
    }

    /// Gives `from`, which is `source` or its finished copy, the name `name` in the folder `to`,
    /// and says where it is and what is in the Trash for it. If somebody took the name meanwhile, the
    /// person is asked again.
    fn give_name(
        &mut self,
        source: &Side,
        from: &Item,
        to: &Item,
        mut name: Name,
    ) -> Result<(Place, Option<Held>), Why> {
        let mut refused = Vec::new();
        for _ in 0..TRIES {
            let at = to.place.join(&name.text)?;
            let mut held = None;
            if let Some(target) = &name.replaces {
                self.same_folder(to)?;
                self.same(from)?;
                // The answer was about this file as it was then.
                if self.side(&at).map(|(now, _)| now).as_ref() != Ok(target) {
                    name = self.name_in(source, &to.place)?;
                    continue;
                }
                let put = self.bin.put(self.disk, &target.item)?;
                // It can be an item of this same request.
                for one in &mut self.named {
                    if one.now.id == put.id {
                        one.replaced = Some(put.clone());
                    }
                }
                held = Some(Held {
                    item: put,
                    copy_of: self.both.remove(&at),
                });
            }
            let named = self
                .same_folder(to)
                .and_then(|()| self.same(from))
                .and_then(|_| self.give(from, &at));
            let Err(why) = named else {
                // Somebody took the copy away that had this name.
                self.both.remove(&at);
                return Ok((at, held));
            };
            if let Some(held) = held {
                self.give_back(held, &at);
            }
            if why != Trouble::Exists.into() {
                return Err(why);
            }
            name = if name.other {
                refused.push(name.text);
                let own = source.item.place.name().unwrap_or_default();
                self.name_beside(own, &to.place, &refused)?
            } else {
                self.name_in(source, &to.place)?
            };
        }
        Err(Trouble::Exists.into())
    }
}

#[cfg(test)]
mod tests;
