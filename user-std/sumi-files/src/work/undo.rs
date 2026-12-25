//! Taking back what a request did.
//!
//! A [`Step`] says for each thing what was done with it, and not only what was asked for. So the
//! way back can look at each of them first: what changed since stays as it is.
use super::{
    Held, Item, Request, Run, Side, Why, is_folder,
    trash::{self, InTrash, TrashId},
};
use crate::{
    list::{Identity, Trouble},
    place::Place,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// What a step is called for a person.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum What {
    NewFolder,
    Rename,
    Copy,
    Move,
    Trash,
}

impl What {
    /// `None`: this request cannot be undone.
    pub(super) fn of(request: &Request) -> Option<Self> {
        match request {
            Request::NewFolder { .. } => Some(Self::NewFolder),
            Request::Rename { .. } => Some(Self::Rename),
            Request::Copy { .. } => Some(Self::Copy),
            Request::Move { .. } => Some(Self::Move),
            Request::Trash { .. } => Some(Self::Trash),
            Request::Delete { .. }
            | Request::PutBack { .. }
            | Request::DeleteTrashed { .. }
            | Request::Undo { .. } => None,
        }
    }
}

/// One thing that was done.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Done {
    /// This is new. To undo it is to put it into the Trash.
    Made(Side),
    /// This was at `from`, on the same volume.
    Renamed { from: Place, now: Side },
    /// This was at `from`, and is in the Trash.
    Trashed { from: Place, item: InTrash },
}

impl Done {
    fn id(&self) -> Identity {
        match self {
            Self::Made(now) | Self::Renamed { now, .. } => now.item.id,
            Self::Trashed { item, .. } => item.what,
        }
    }

    /// About how much memory it takes.
    fn size(&self) -> usize {
        let paths = match self {
            Self::Made(now) => now.item.place.as_str().len(),
            Self::Renamed { from, now } => from.as_str().len() + now.item.place.as_str().len(),
            Self::Trashed { from, .. } => from.as_str().len(),
        };
        size_of::<Self>() + paths
    }
}

/// Whether what `request` does can be kept, so that [`Outcome::step`](super::Outcome::step) can
/// have it. `false`: nothing of it can be undone, as it is too much or of a kind that has no undo.
///
/// [`run`](super::run) decides in the same way before its first change, and holds to it. So one can
/// ask this first and tell the person. It asks no disk: `true` does not say that there is a Trash.
pub fn has_room(request: &Request) -> bool {
    size(request).is_some_and(|size| size <= ROOM)
}

/// How much memory the notes of `request` can take at most. `None`: it has no undo.
pub(super) fn size(request: &Request) -> Option<usize> {
    let path = |item: &Item| item.place.as_str().len();
    // Each item is noted at most twice: with what it replaced, or with where its source went.
    let two = |items: &[Item], to: &Item| {
        let each = |item: &Item| {
            let name = item.place.name().map_or(0, str::len);
            2 * size_of::<Done>() + path(item) + 2 * (path(to) + 1 + name)
        };
        items.iter().map(each).sum()
    };
    Some(match request {
        Request::NewFolder { .. } | Request::Rename { .. } => 0,
        Request::Copy { items, to } | Request::Move { items, to } => two(items, to),
        Request::Trash { items } => {
            let each = |item: &Item| size_of::<Done>() + path(item);
            items.iter().map(each).sum()
        }
        Request::Delete { .. }
        | Request::PutBack { .. }
        | Request::DeleteTrashed { .. }
        | Request::Undo { .. } => return None,
    })
}

/// What a request did, as far as it can be undone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Step {
    /// A move that took no source away was a copy.
    pub what: What,
    /// In the order in which it happened.
    pub done: Vec<Done>,
}

impl Step {
    pub(super) fn size(&self) -> usize {
        self.done.iter().map(Done::size).sum()
    }
}

/// How many steps are kept.
pub const STEPS: usize = 20;

/// How much memory one step can take, and all of them together. An app has 22 MiB for everything.
/// This is enough for 10,000 files that go anywhere with paths of 60 bytes, and for more than twice
/// as many that go to the Trash.
pub const ROOM: usize = 4 << 20;

/// The steps that can still be undone, for as long as the program runs.
#[derive(Debug, Default)]
pub struct Steps {
    all: VecDeque<Step>,
    size: usize,
}

impl Steps {
    /// Keeps `step`, and forgets the oldest ones that there is no room for any more.
    pub fn push(&mut self, step: Step) {
        self.size += step.size();
        self.all.push_back(step);
        while self.all.len() > STEPS || (self.size > ROOM && self.all.len() > 1) {
            if let Some(old) = self.all.pop_front() {
                self.size -= old.size();
            }
        }
    }

    /// The one that is undone next.
    pub fn last(&self) -> Option<&Step> {
        self.all.back()
    }

    pub fn take(&mut self) -> Option<Step> {
        let step = self.all.pop_back()?;
        self.size -= step.size();
        Some(step)
    }
}

/// What a request has done so far.
#[derive(Default)]
pub(super) struct Notes {
    /// Whether anything is noted in `done`: half of a request would be worse than nothing.
    keeps: bool,
    /// With the number of the item.
    done: Vec<(usize, Done)>,
    /// The source of an item is no longer where it was.
    pub moved: bool,
    /// The items that were done and then not there any more, and what they were.
    lost: BTreeMap<usize, Identity>,
    /// The items that cannot go back, though what they replaced is in the Trash.
    stuck: BTreeSet<usize>,
    /// What went back from the Trash in this request, and what should have.
    back: BTreeSet<u64>,
    stays: BTreeSet<u64>,
}

impl Notes {
    pub fn of(request: &Request) -> Self {
        Self {
            keeps: has_room(request),
            ..Self::default()
        }
    }

    pub fn add(&mut self, number: usize, done: Done) {
        if self.keeps {
            self.done.push((number, done));
        }
    }

    pub fn lost(&mut self, number: usize, id: Identity) {
        self.lost.insert(number, id);
    }

    /// The source of this item is gone for good. So what it replaced cannot have its name again, but
    /// for what has it back already or could not get it.
    pub fn no_way_back(&mut self, number: usize) {
        self.stuck.insert(number);
    }

    pub fn went_back(&mut self, id: Option<TrashId>) {
        self.back.extend(id.map(|id| id.0));
    }

    /// It is in the Trash after all.
    pub fn stays(&mut self, id: Option<TrashId>) {
        if let Some(id) = id {
            self.back.remove(&id.0);
            self.stays.insert(id.0);
        }
    }

    pub fn step(self, what: What) -> Option<Step> {
        let done = self.done.into_iter().filter(|(number, done)| {
            if let Done::Trashed { item, .. } = done {
                let number_there = item.id.0;
                if self.back.contains(&number_there) {
                    return false;
                }
                if self.stays.contains(&number_there) {
                    return true;
                }
            }
            !self.stuck.contains(number) && self.lost.get(number) != Some(&done.id())
        });
        let done: Vec<_> = done.map(|(_, done)| done).collect();
        let what = match what {
            What::Move if !self.moved => What::Copy,
            what => what,
        };
        (!done.is_empty()).then_some(Step { what, done })
    }
}

impl Run<'_> {
    /// Takes back what was done, the last thing first. Where one of them changed since, or cannot
    /// go back, it stays, and the others go back all the same.
    pub(super) fn undo(&mut self, step: Step) {
        let done: Vec<_> = step.done.into_iter().rev().collect();
        let place = |done: &Done| match done {
            Done::Made(now) | Done::Renamed { now, .. } => now.item.place.clone(),
            Done::Trashed { from, .. } => from.clone(),
        };
        self.each(done, place, |run, done| {
            run.asking(done.id().service, |run| match done {
                Done::Made(made) => run.unmake(made),
                Done::Renamed { from, now } => run.name_back(from, now),
                Done::Trashed { from, item } => run.take_out(from, item),
            })
        });
    }

    fn unmake(&mut self, made: &Side) -> Result<(), Why> {
        self.movable(&made.item)?;
        let (now, _) = self.same(&made.item)?;
        // A new folder that is empty again is as it was.
        if !now.is_still(made) && !(is_folder(now.kind) && self.is_empty(&now.item.place)?) {
            return Err(Why::Changed);
        }
        let held = self.put(&made.item)?;
        if !held.is_still(&now) {
            let item = held.item;
            let copy_of = None;
            self.give_back(Held { item, copy_of }, &made.item.place);
            return Err(Why::Changed);
        }
        self.has_new_name(made.item.place.clone(), &held, None);
        Ok(())
    }

    fn is_empty(&self, folder: &Place) -> Result<bool, Trouble> {
        let mut empty = true;
        self.disk.names(folder, &mut |_| {
            empty = false;
            false
        })?;
        Ok(empty)
    }

    fn name_back(&mut self, from: &Place, made: &Side) -> Result<(), Why> {
        self.movable(&made.item)?;
        self.may_be_at(from)?;
        let (mut now, _) = self.same(&made.item)?;
        // A folder takes all that is in it along, so nothing in it is lost from sight.
        if !now.is_still(made) && !is_folder(now.kind) {
            return Err(Why::Changed);
        }
        self.give(&made.item, from)?;
        now.item.place = from.clone();
        self.has_new_name(made.item.place.clone(), &now, None);
        Ok(())
    }

    fn take_out(&mut self, from: &Place, item: &InTrash) -> Result<(), Why> {
        self.may_be_at(from)?;
        let (mut now, _) = trash::find(self.disk, item)?;
        self.bin.back(self.disk, &now.item, from)?;
        now.item.place = from.clone();
        self.has_new_name(from.clone(), &now, None);
        Ok(())
    }

    /// Whether something can have been at `from`, and go there again.
    fn may_be_at(&self, from: &Place) -> Result<(), Why> {
        if trash::protects_item(self.disk.home(), from) {
            return Err(Why::Protected);
        }
        Ok(())
    }
}
