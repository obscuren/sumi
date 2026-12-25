//! Going through a folder with very many files in it, and knowing each of them again later.
//!
//! A project with what was built of it has more than 100,000 files, and an app has little memory. So
//! nothing here keeps a list of them. A file leaves a mark of 8 bytes, and only the folders that
//! are open have their names in memory. Both have a fixed limit that is looked at before memory is
//! taken: [`MARKS`] and [`NAMES`].
use super::{Side, Why, is_folder};
use crate::{disk::Disk, list::Identity, place::Place};
use std::{
    collections::{HashSet, hash_map::RandomState},
    hash::{BuildHasher, Hash},
};

/// How many marks there can be. Each file and link has one, and each folder two. One more would
/// double the memory of the set.
pub const MARKS: usize = (1 << 18) / 8 * 7;

/// How many bytes the names in the open folders can have, with [`EACH`] for each name.
pub const NAMES: usize = 4 << 20;
const EACH: usize = size_of::<(u32, u16)>();

/// The most text in one piece, so that no long text is moved when it grows.
const PIECE: usize = 1 << 16;

/// What was seen in a folder and everything below it.
///
/// It says whether an entry is one of them, but not which there were. Two different ones have the
/// same mark in one of 10^14 cases, and nobody can choose names for which they do.
pub struct Marks {
    key: RandomState,
    all: HashSet<u64>,
    /// Whether the time of a file counts too.
    timed: bool,
}

impl Marks {
    pub fn new(timed: bool) -> Self {
        Self {
            key: RandomState::new(),
            all: HashSet::new(),
            timed,
        }
    }

    /// The mark of `now`, which is in `folder` under `name`. A folder has no size or time that says
    /// something about what is in it.
    fn of(&self, folder: Identity, name: &str, now: &Side) -> u64 {
        let what = if is_folder(now.kind) {
            None
        } else {
            Some((now.size, self.timed.then_some(now.mtime_ns)))
        };
        let parts = |id: Identity| (id.service, id.file);
        self.key
            .hash_one((parts(folder), name, parts(now.item.id), what))
    }

    fn of_all(&self, folder: Identity, all: impl Hash) -> u64 {
        self.key.hash_one((folder.service, folder.file, all))
    }

    /// What stands for the entry `id` with this mode and time. No set has it, so it needs no memory:
    /// it is for a [`Tally`].
    pub fn state(&self, id: Identity, mode: u16, mtime_ns: Option<u64>) -> u64 {
        // The other bits are not kept by every service.
        self.key
            .hash_one((id.service, id.file, mode & 0o777, mtime_ns))
    }

    fn add(&mut self, mark: u64) -> Result<(), Why> {
        self.room()?;
        self.all.insert(mark);
        Ok(())
    }

    pub fn see(&mut self, folder: Identity, name: &str, now: &Side) -> Result<(), Why> {
        self.add(self.of(folder, name, now))
    }

    /// Whether there is room for one more.
    pub fn room(&self) -> Result<(), Why> {
        if self.all.len() >= MARKS {
            return Err(Why::TooMany);
        }
        Ok(())
    }

    /// `all` says something about all entries of `folder` that were seen: how many there are, or a
    /// [`Tally`].
    pub fn see_all(&mut self, folder: Identity, all: impl Hash) -> Result<(), Why> {
        self.add(self.of_all(folder, all))
    }

    /// Whether this was seen, just as it is now. A file without a time can have changed without a
    /// sign.
    pub fn knows(&self, folder: Identity, name: &str, now: &Side) -> bool {
        let sure = !self.timed || is_folder(now.kind) || now.mtime_ns != 0;
        sure && self.all.contains(&self.of(folder, name, now))
    }

    pub fn knows_all(&self, folder: Identity, all: impl Hash) -> bool {
        self.all.contains(&self.of_all(folder, all))
    }
}

/// How many entries of a folder there are, and the [`state`](Marks::state) of all of them in one
/// number, in whatever order they come.
#[derive(Clone, Copy, Default, Hash)]
pub struct Tally {
    pub count: usize,
    states: u64,
}

impl Tally {
    pub fn add(&mut self, state: u64) {
        self.count += 1;
        self.states = self.states.wrapping_add(state);
    }
}

/// The names in one folder, in order.
pub struct Names {
    text: Vec<String>,
    /// Where each name begins, with the number of its text in the upper half, and how long it is.
    index: Vec<(u32, u16)>,
    /// How much of [`NAMES`] this is.
    size: usize,
}

impl Names {
    /// Reads the names in the folder `at`, which can take `room` of [`NAMES`].
    pub fn read(disk: &dyn Disk, at: &Place, room: usize) -> Result<Self, Why> {
        let mut names = Self {
            text: Vec::new(),
            index: Vec::new(),
            size: 0,
        };
        let mut fits = true;
        disk.names(at, &mut |name| {
            fits = names.add(name, room);
            fits
        })?;
        if !fits {
            return Err(Why::TooMany);
        }
        names.text.iter_mut().for_each(String::shrink_to_fit);
        names.index.shrink_to_fit();
        let Self { text, index, .. } = &mut names;
        index.sort_unstable_by(|a, b| read(text, *a).cmp(read(text, *b)));
        Ok(names)
    }

    /// Whether there was room for it.
    fn add(&mut self, name: &str, room: usize) -> bool {
        let size = self.size + name.len() + EACH;
        let Ok(len) = u16::try_from(name.len()) else {
            return false;
        };
        if size > room {
            return false;
        }
        self.size = size;
        if self
            .text
            .last()
            .is_none_or(|t| t.len() + name.len() > PIECE)
        {
            self.text.push(String::new());
        }
        let number = self.text.len() - 1;
        let text = &mut self.text[number];
        // Both are small, as `NAMES` is.
        self.index.push(((number << 16 | text.len()) as u32, len));
        text.push_str(name);
        true
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    fn get(&self, number: usize) -> Option<&str> {
        self.index.get(number).map(|at| read(&self.text, *at))
    }

    pub fn has(&self, name: &str) -> bool {
        let find = |at: &(u32, u16)| read(&self.text, *at).cmp(name);
        self.index.binary_search_by(find).is_ok()
    }
}

fn read(text: &[String], (at, len): (u32, u16)) -> &str {
    let start = at as usize % PIECE;
    &text[at as usize / PIECE][start..start + usize::from(len)]
}

/// A way through a folder and all that is in it, each folder in the order of its names.
///
/// It looks at nothing by itself. Who uses it says which of the entries is a folder to go into.
pub struct Walk<T> {
    /// Where it is now.
    pub at: Place,
    /// Whether it is finished with what is there, and goes back to the folder around it first.
    out: bool,
    open: Vec<Open<T>>,
    room: usize,
}

/// A folder on the way from the first one to here.
pub struct Open<T> {
    pub id: Identity,
    pub names: Names,
    next: usize,
    /// What the user of the walk has to know about this folder.
    pub note: T,
}

pub enum Next<T> {
    /// An entry of the folder. If it is one to go into, [`Walk::enter`] comes next.
    Entry,
    /// An entry with a path that is too long. The walk is still at the folder.
    TooLong,
    /// There is nothing more in this folder, where the walk still is. It is no longer open.
    End(Open<T>),
}

impl<T> Walk<T> {
    pub fn new(at: Place) -> Self {
        Self {
            at,
            out: false,
            open: Vec::new(),
            room: NAMES,
        }
    }

    /// Goes into the folder `id`, which is where the walk is. After an error it is not in it.
    pub fn enter(&mut self, disk: &dyn Disk, id: Identity, note: T) -> Result<(), Why> {
        let names = Names::read(disk, &self.at, self.room)?;
        self.room -= names.size;
        self.out = false;
        self.open.push(Open {
            id,
            names,
            next: 0,
            note,
        });
        Ok(())
    }

    /// `None` when it has been everywhere.
    pub fn next(&mut self) -> Option<Next<T>> {
        let open = self.open.last_mut()?;
        if std::mem::take(&mut self.out)
            && let Some(folder) = self.at.parent()
        {
            self.at = folder;
        }
        if let Some(name) = open.names.get(open.next) {
            open.next += 1;
            return Some(match self.at.join(name) {
                Ok(at) => {
                    self.at = at;
                    self.out = true;
                    Next::Entry
                }
                Err(_) => Next::TooLong,
            });
        }
        let open = self.open.pop()?;
        self.room += open.names.size;
        self.out = true;
        Some(Next::End(open))
    }

    /// The folder that the walk went into last and has not finished.
    pub fn folder(&mut self) -> Option<&mut Open<T>> {
        self.open.last_mut()
    }

    /// The folder around that one.
    pub fn around(&mut self) -> Option<&mut Open<T>> {
        self.open.iter_mut().rev().nth(1)
    }
}
