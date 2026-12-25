//! What is in a folder: its entries, their order, and how both follow the disk.
//!
//! [`read`] asks the disk, and tells what it finds as [`Change`]s. [`Listing`] takes them and has
//! the rows. So the disk can be asked on another thread than the one that shows the rows.
mod read;

use crate::name::letters;
#[cfg(target_os = "sumi")]
pub(crate) use read::Connection;
pub use read::read;
pub(crate) use read::{look, trouble};
use std::{
    cmp::Ordering,
    sync::atomic::{self, AtomicU64},
};

/// What an entry is.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    Folder,
    /// A folder whose name ends in `.app`. Nobody has looked inside.
    App,
    File,
    Link,
    /// A service, or something that did not say what it is.
    Other,
}

/// Which file it is, whatever its name. Another file under the same name has another one.
///
/// `service` 0: this service cannot tell its files apart.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Identity {
    pub service: u64,
    pub file: u64,
}

/// What a file service tells about an entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Meta {
    /// In bytes. For a folder it says nothing.
    pub size: u64,
    /// The last change, in nanoseconds since 1970. 0: not known.
    pub mtime_ns: u64,
    pub mode: u16,
    pub id: Identity,
}

/// One entry of a folder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// Stands for this entry as long as it is there, also under a new name. No other entry of any
    /// folder ever has it, in this process.
    pub key: u64,
    /// As it is on the disk. [`name::shown`](crate::name::shown) makes a text for the eyes of it.
    pub name: Box<str>,
    pub kind: Kind,
    /// `None`: not asked yet, or the service did not tell.
    pub meta: Option<Meta>,
}

/// What the rows are sorted by.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum By {
    #[default]
    Name,
    Size,
    Kind,
    Time,
}

/// Why a file service did not do what it was asked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Trouble {
    NotAllowed,
    /// It is not there, or no longer. Also a folder with a file in its place.
    Gone,
    /// No answer in time, or none that says more: the service ended. If something was to be changed,
    /// nobody knows whether it was.
    NotAnswered,
    /// The disk has an error, or what is on it is damaged. Something else on it can still be good. If
    /// something was to be changed, nobody knows whether it was.
    Damaged,
    /// Something has this name, or is in the folder that is to go.
    Exists,
    /// The disk has no room, or this user's share of it is used up.
    Full,
    /// The two places are on different volumes, so that one step cannot do it.
    OtherVolume,
    /// This service cannot do it, or not to this kind of thing.
    NotPossible,
    /// The person stopped it.
    Cancelled,
}

/// Something about the folder that is so now.
///
/// They hold in the order in which they are told. Telling one twice does no harm, and one about a
/// name that is not there does nothing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Change {
    /// These are all entries. A [`Change::Meta`] follows for each.
    Names(Vec<(String, Kind)>),
    /// What the service told about these entries, or why it did not. [`Trouble::Gone`] takes the
    /// entry away.
    Meta(Vec<(String, Result<Meta, Trouble>)>),
    /// This entry is there. A [`Change::Meta`] follows.
    Added(String, Kind),
    Gone(String),
    /// The entry `from` is now `to`, and what was `to` is no longer there.
    ///
    /// Always tell [`Change::Added`] for `to` and its [`Change::Meta`] after this: the list may not
    /// know `from`, and then this does nothing.
    Renamed {
        from: String,
        to: String,
    },
}

/// The entries of one folder, and the rows made of them.
///
/// Somebody can be about to click a row, so rows move as little as can be. By size or time they are
/// sorted by the values of the last moment at which every entry had its answer. Until then an entry
/// without such a value stands after the others, and if none has one, all go by name.
///
/// To follow a selection, look its keys up with [`find`](Listing::find) after each change. A key
/// that finds nothing is that of a file that went, also if another one has its name now.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    /// By key, which is also the order in which they came.
    slots: Vec<Slot>,
    /// Places in `slots`, by name.
    names: Vec<usize>,
    /// The rows: places in `slots`.
    rows: Vec<usize>,
    by: By,
    down: bool,
    hidden: bool,
}

#[derive(Clone, Debug)]
struct Slot {
    entry: Entry,
    /// The last answer. `None`: there was none yet. Within it: which file it is, or that nobody
    /// could tell.
    told: Option<Option<Identity>>,
    /// Size and time that this is sorted by.
    values: Option<(u64, u64)>,
    /// Whether an answer about size and time is still to come.
    waits: bool,
}

impl Kind {
    /// The kind of a folder with this name.
    pub fn of_folder(name: &str) -> Self {
        match name.strip_suffix(".app") {
            Some(app) if !app.is_empty() => Self::App,
            _ => Self::Folder,
        }
    }
}

impl Slot {
    fn new(name: String, kind: Kind) -> Self {
        Self {
            entry: Entry {
                key: new_key(),
                name: name.into(),
                kind,
                meta: None,
            },
            told: None,
            values: None,
            waits: true,
        }
    }
}

/// Counted up for the whole process, so that a key kept from one folder is for nothing in another.
pub(crate) fn new_key() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, atomic::Ordering::Relaxed)
}

impl Listing {
    /// An empty folder, by name and without hidden files.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, change: Change) {
        // Whether the rows can be others now, and not only what they show.
        let moved = match change {
            Change::Names(all) => {
                self.replace(all);
                true
            }
            Change::Meta(all) => self.tell(all),
            Change::Added(name, kind) => self.add(name, kind),
            Change::Gone(name) => self.remove(&name),
            Change::Renamed { from, to } => self.rename(&from, to),
        };
        let settled = self.settle() && matches!(self.by, By::Size | By::Time);
        if moved {
            self.index();
        }
        if moved || settled {
            self.sort();
        }
    }

    /// Sorts the rows. Folders come first either way. With `hidden` there is also a row for each
    /// name that begins with a dot.
    pub fn order(&mut self, by: By, down: bool, hidden: bool) {
        (self.by, self.down, self.hidden) = (by, down, hidden);
        self.sort();
    }

    /// How many rows there are.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many entries still wait for size and time. The rows are not sorted anew by these until it
    /// is 0.
    pub fn waiting(&self) -> usize {
        self.slots.iter().filter(|slot| slot.waits).count()
    }

    /// The entry in a row.
    ///
    /// # Panics
    ///
    /// If `row` is not below [`len`](Listing::len).
    pub fn at(&self, row: usize) -> &Entry {
        &self.slots[self.rows[row]].entry
    }

    /// The entry with this key, also a hidden one that has no row.
    pub fn find(&self, key: u64) -> Option<&Entry> {
        self.place(key).map(|at| &self.slots[at].entry)
    }

    fn place(&self, key: u64) -> Option<usize> {
        self.slots.binary_search_by_key(&key, |s| s.entry.key).ok()
    }

    fn named(&self, name: &str) -> Option<usize> {
        self.names
            .binary_search_by(|&at| (*self.slots[at].entry.name).cmp(name))
            .ok()
            .map(|row| self.names[row])
    }

    // Each of these changes only `slots` and says whether `names` and the rows have to follow.

    fn replace(&mut self, mut all: Vec<(String, Kind)>) {
        all.sort_unstable();
        all.dedup_by(|a, b| a.0 == b.0);
        let mut stay = vec![false; self.slots.len()];
        all.retain(|(name, kind)| match self.named(name) {
            Some(at) if self.slots[at].entry.kind == *kind => {
                self.slots[at].waits = true;
                stay[at] = true;
                false
            }
            _ => true,
        });
        self.keep(&stay);
        self.slots.reserve_exact(all.len());
        let new = all.into_iter().map(|(name, kind)| Slot::new(name, kind));
        self.slots.extend(new);
    }

    /// Takes away the slots that do not `stay`.
    fn keep(&mut self, stay: &[bool]) {
        let mut stay = stay.iter();
        self.slots.retain(|_| stay.next() == Some(&true));
    }

    fn tell(&mut self, all: Vec<(String, Result<Meta, Trouble>)>) -> bool {
        let mut stay = vec![true; self.slots.len()];
        let mut others = false;
        for (name, told) in all {
            let Some(at) = self.named(&name) else {
                continue;
            };
            if told == Err(Trouble::Gone) {
                stay[at] = false;
                continue;
            }
            let slot = &mut self.slots[at];
            slot.waits = false;
            slot.entry.meta = told.ok();
            let id = slot.entry.meta.map(|meta| meta.id);
            let id = id.filter(|id| id.service != 0);
            let before = slot.told.replace(id);
            if id.is_some() && before.is_some_and(|before| before != id) {
                // The row stays where it is, but what was chosen in it is not this file. If nobody
                // could tell which file it was, it may have been another one.
                slot.entry.key = new_key();
                others = true;
            }
        }
        let gone = stay.contains(&false);
        if gone {
            self.keep(&stay);
        }
        gone || others
    }

    fn add(&mut self, name: String, kind: Kind) -> bool {
        match self.named(&name) {
            Some(at) if self.slots[at].entry.kind == kind => return false,
            Some(at) => self.slots[at] = Slot::new(name, kind),
            None => self.slots.push(Slot::new(name, kind)),
        }
        true
    }

    fn remove(&mut self, name: &str) -> bool {
        let at = self.named(name);
        at.map(|at| self.slots.remove(at)).is_some()
    }

    fn rename(&mut self, from: &str, to: String) -> bool {
        let Some(at) = self.named(from).filter(|_| from != to) else {
            return false;
        };
        let before = self.named(&to);
        let entry = &mut self.slots[at].entry;
        if matches!(entry.kind, Kind::Folder | Kind::App) {
            entry.kind = Kind::of_folder(&to);
        }
        entry.name = to.into();
        if let Some(before) = before {
            self.slots.remove(before);
        }
        true
    }

    /// Makes `slots` and `names` as they have to be after a change.
    fn index(&mut self) {
        self.slots.sort_unstable_by_key(|slot| slot.entry.key);
        self.names.clear();
        self.names.extend(0..self.slots.len());
        let name = |at: usize| &self.slots[at].entry.name;
        self.names.sort_unstable_by(|&a, &b| name(a).cmp(name(b)));
    }

    /// If every entry has its answer, takes over the values to sort by.
    fn settle(&mut self) -> bool {
        let done = !self.slots.iter().any(|slot| slot.waits);
        if done {
            for slot in &mut self.slots {
                slot.values = slot.entry.meta.map(|meta| (meta.size, meta.mtime_ns));
            }
        }
        done
    }

    fn sort(&mut self) {
        let mut rows: Vec<_> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| self.hidden || !slot.entry.name.starts_with('.'))
            .map(|(at, slot)| (Rank::new(slot, self.by), at))
            .collect();
        rows.sort_unstable_by(|(a, _), (b, _)| a.cmp(b, self.by, self.down));
        self.rows.clear();
        self.rows.extend(rows.into_iter().map(|(_, at)| at));
    }
}

/// What decides where a row stands.
struct Rank<'a> {
    folder: bool,
    /// What it is sorted by before its name. Without it, it stands after the others both ways.
    value: Option<u64>,
    letters: String,
    name: &'a str,
}

impl<'a> Rank<'a> {
    fn new(slot: &'a Slot, by: By) -> Self {
        let Entry { name, kind, .. } = &slot.entry;
        let size = matches!(kind, Kind::File | Kind::Link | Kind::Other);
        Self {
            folder: *kind == Kind::Folder,
            value: match by {
                By::Name => None,
                By::Kind => Some(*kind as u64),
                By::Size => slot.values.filter(|_| size).map(|(size, _)| size),
                By::Time => slot.values.map(|(_, time)| time).filter(|&time| time != 0),
            },
            letters: letters(name),
            name,
        }
    }

    fn cmp(&self, other: &Self, by: By, down: bool) -> Ordering {
        let turned = |order: Ordering, down| if down { order.reverse() } else { order };
        let names = self
            .letters
            .cmp(&other.letters)
            .then_with(|| self.name.cmp(other.name));
        let values = match (self.value, other.value) {
            (Some(a), Some(b)) => turned(a.cmp(&b), down),
            (a, b) => b.is_some().cmp(&a.is_some()),
        };
        // Rows of one value go by name from the first to the last, both ways.
        let names = turned(names, down && by == By::Name);
        other.folder.cmp(&self.folder).then(values).then(names)
    }
}

#[cfg(test)]
mod tests;
