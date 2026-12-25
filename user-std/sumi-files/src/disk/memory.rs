//! A disk in memory, for tests: with several volumes, full when a test wants it, and with somebody
//! who does something before any chosen step.
//!
//! It is as strict as the file services are: a file that cannot be read cannot be looked at
//! either, a folder without the right to write takes nothing, and a folder takes no time.
use super::Disk;
use crate::{
    list::{Identity, Kind, Meta, Trouble},
    place::Place,
    work::Item,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
};

/// The volumes. Each keeps what is on it for itself, so any of them can be behind the others.
pub const HOME: &str = "/home/me";
pub const APPS: &str = "/apps";
pub const TMP: &str = "/tmp";

const READ: u16 = 0o400;
const WRITE: u16 = 0o200;
const SEARCH: u16 = 0o100;

/// One step of the disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Call {
    Look(Place),
    Names(Place),
    MakeFolder(Place),
    CopyFile(Place, Place),
    /// Half of the bytes of a [`Call::CopyFile`] to this place.
    Piece(Place),
    CopyLink(Place, Place),
    RenameNew(Place, Place),
    Set(Place),
    WriteNew(Place),
    Read(Place),
    Sync(Place),
    RemoveFile(Place),
    RemoveFolder(Place),
}

/// Called before each step. What it gives is the answer, and the step is not taken.
type Before = Box<dyn FnMut(&Memory, &Call) -> Option<Trouble>>;

pub struct Memory {
    home: Place,
    volumes: RefCell<Vec<Volume>>,
    clock: Cell<u64>,
    /// The clock is so slow that some changes that follow each other have the same time.
    pub slow: Cell<bool>,
    /// How many bytes still fit. A new thing takes one. Every other change needs one, a removal too,
    /// as the services write everything anew.
    pub room: Cell<u64>,
    pub calls: RefCell<Vec<Call>>,
    /// After how many steps the machine stops: nothing answers any more.
    pub stop: Cell<Option<usize>>,
    before: RefCell<Option<Before>>,
    /// The step that comes now is done, but its answer is lost.
    pub deaf: Cell<bool>,
    /// The next number that it gives, or none. They go up, so that a test can know them, and they do
    /// not go back with a volume.
    pub random: Cell<Option<u64>>,
    /// Whether each volume can go back to how it was before its last changes.
    pub restarts: Cell<bool>,
    /// The first place shows what is at the second, as a mount can.
    pub alias: RefCell<Option<(Place, Place)>>,
}

#[derive(Clone)]
struct Volume {
    at: Place,
    root: u64,
    now: State,
    /// What would be there after a loss of power.
    kept: State,
    /// How it was before each change since then, the last one at the end.
    old: Vec<State>,
    /// How often its service began. Open files do not live longer than that.
    began: usize,
}

#[derive(Clone)]
struct State {
    nodes: Nodes,
    /// The number for the next new thing. It goes back too, so a number can be given twice.
    next: u64,
}

type Nodes = BTreeMap<u64, Node>;

#[derive(Clone)]
struct Node {
    what: What,
    mode: u16,
    mtime: u64,
    /// Somebody else's, so the last three bits of the mode are for this user.
    theirs: bool,
}

#[derive(Clone)]
enum What {
    Folder(BTreeMap<String, u64>),
    File(Vec<u8>),
    Link(String),
    Other,
}

impl Node {
    fn entries(&mut self) -> Result<&mut BTreeMap<String, u64>, Trouble> {
        match &mut self.what {
            What::Folder(entries) => Ok(entries),
            _ => Err(Trouble::Gone),
        }
    }

    fn may(&self, rights: u16) -> Result<(), Trouble> {
        let mode = if self.theirs {
            self.mode << 6
        } else {
            self.mode
        };
        if mode & rights == rights {
            Ok(())
        } else {
            Err(Trouble::NotAllowed)
        }
    }

    fn kind(&self, name: &str) -> Kind {
        match self.what {
            What::Folder(_) => Kind::of_folder(name),
            What::File(_) => Kind::File,
            What::Link(_) => Kind::Link,
            What::Other => Kind::Other,
        }
    }

    fn size(&self) -> u64 {
        match &self.what {
            What::File(bytes) => bytes.len() as u64,
            _ => 0,
        }
    }
}

pub fn place(path: &str) -> Place {
    Place::parse(path, &Place::root(), &Place::root()).unwrap()
}

impl Memory {
    pub fn new() -> Self {
        let disk = Self {
            home: place(HOME),
            volumes: RefCell::default(),
            clock: Cell::new(1_000),
            slow: Cell::default(),
            room: Cell::new(u64::MAX / 2),
            calls: RefCell::default(),
            stop: Cell::default(),
            before: RefCell::default(),
            deaf: Cell::default(),
            random: Cell::new(Some(1)),
            restarts: Cell::default(),
            alias: RefCell::default(),
        };
        for at in [HOME, APPS, TMP] {
            let root = 1;
            let now = State {
                nodes: [(root, disk.node(What::Folder(BTreeMap::new()), 0o755))].into(),
                next: root + 1,
            };
            disk.volumes.borrow_mut().push(Volume {
                at: place(at),
                root,
                kept: now.clone(),
                now,
                old: Vec::new(),
                began: 0,
            });
        }
        disk
    }

    /// The same with another home.
    pub fn with_home(home: &str) -> Self {
        Self {
            home: place(home),
            ..Self::new()
        }
    }

    /// The time. No two changes have the same, unless the clock is slow.
    fn now(&self) -> u64 {
        self.clock.set(self.clock.get() + 1);
        if self.slow.get() {
            self.clock.get() / 4
        } else {
            self.clock.get()
        }
    }

    /// Comes before each change of the volume.
    fn changes(&self, volume: usize) {
        if self.restarts.get() {
            let volume = &mut self.volumes.borrow_mut()[volume];
            volume.old.push(volume.now.clone());
        }
    }

    /// The service of the volume `at` ended and began again: its last `changes` are gone, but
    /// nothing that it was told to keep.
    pub fn restart(&self, at: &str, changes: usize) {
        let mut volumes = self.volumes.borrow_mut();
        let volume = volumes.iter_mut().find(|v| v.at.as_str() == at).unwrap();
        for _ in 0..changes {
            let Some(old) = volume.old.pop() else { break };
            volume.now = old;
        }
        // It began with what is on the disk.
        volume.kept = volume.now.clone();
        volume.old.clear();
        volume.began += 1;
    }

    /// Something new on the volume.
    fn number(&self, volume: usize, node: Node) -> u64 {
        let state = &mut self.volumes.borrow_mut()[volume].now;
        let id = state.next;
        state.next += 1;
        state.nodes.insert(id, node);
        id
    }

    fn node(&self, what: What, mode: u16) -> Node {
        Node {
            what,
            mode,
            mtime: self.now(),
            theirs: false,
        }
    }

    pub fn before(&self, does: impl FnMut(&Memory, &Call) -> Option<Trouble> + 'static) {
        *self.before.borrow_mut() = Some(Box::new(does));
    }

    /// Nobody does anything between the steps any more, and the machine goes on.
    pub fn quiet(&self) {
        *self.before.borrow_mut() = None;
        self.stop.set(None);
    }

    /// Does something as another program. Nothing comes between its steps.
    pub fn alone<T>(&self, does: impl FnOnce(&Memory) -> T) -> T {
        let before = self.before.borrow_mut().take();
        let done = does(self);
        *self.before.borrow_mut() = before;
        done
    }

    fn step(&self, call: Call) -> Result<(), Trouble> {
        if self
            .stop
            .get()
            .is_some_and(|n| self.calls.borrow().len() >= n)
        {
            return Err(Trouble::NotAnswered);
        }
        self.calls.borrow_mut().push(call.clone());
        // What it does itself is no step.
        let before = self.before.borrow_mut().take();
        let mut answer = None;
        if let Some(mut before) = before {
            answer = before(self, &call);
            self.before.borrow_mut().get_or_insert(before);
        }
        answer.map_or(Ok(()), Err)
    }

    fn real(&self, at: &Place) -> Place {
        match &*self.alias.borrow() {
            Some((alias, real)) if alias.holds(at) => {
                place(&(real.as_str().to_owned() + &at.as_str()[alias.as_str().len()..]))
            }
            _ => at.clone(),
        }
    }

    /// The volume that `at` is on, and its number, which is the number of the service.
    fn volume(&self, at: &Place) -> Option<usize> {
        let at = &self.real(at);
        self.volumes.borrow().iter().position(|v| v.at.holds(at))
    }

    /// The volume and the number of what is at `at`. With `rights`, each folder on the way must
    /// let one through.
    fn find(&self, at: &Place, rights: bool) -> Result<(usize, u64), Trouble> {
        let volume = self.volume(at).ok_or(Trouble::Gone)?;
        let at = self.real(at);
        let mut volumes = self.volumes.borrow_mut();
        let Volume {
            at: from,
            root,
            now: State { nodes, .. },
            ..
        } = &mut volumes[volume];
        let rest = &at.as_str()[from.as_str().len()..];
        let mut id = *root;
        for name in rest.split('/').filter(|name| !name.is_empty()) {
            let node = nodes.get_mut(&id).ok_or(Trouble::Gone)?;
            if rights && matches!(node.what, What::Folder(_)) {
                node.may(SEARCH)?;
            }
            id = *node.entries()?.get(name).ok_or(Trouble::Gone)?;
        }
        Ok((volume, id))
    }

    fn with<T>(&self, (volume, id): (usize, u64), then: impl FnOnce(&mut Node) -> T) -> T {
        then(
            self.volumes.borrow_mut()[volume]
                .now
                .nodes
                .get_mut(&id)
                .unwrap(),
        )
    }

    fn pay(&self, room: u64) -> Result<(), Trouble> {
        let left = self.room.get().checked_sub(room).ok_or(Trouble::Full)?;
        self.room.set(left);
        Ok(())
    }

    fn needs_room(&self) -> Result<(), Trouble> {
        self.pay(1)?;
        self.room.set(self.room.get() + 1);
        Ok(())
    }

    /// The folder that is to get or lose the name of `at`, if this user may change it.
    fn folder_of(&self, at: &Place) -> Result<((usize, u64), String), Trouble> {
        let name = at.name().ok_or(Trouble::NotPossible)?.to_owned();
        if self.volumes.borrow().iter().any(|v| v.at == *at) {
            return Err(Trouble::NotPossible);
        }
        let folder = self.find(&at.parent().unwrap(), true)?;
        self.with(folder, |node| node.entries().map(drop))?;
        self.with(folder, |node| node.may(WRITE | SEARCH))?;
        Ok((folder, name))
    }

    /// Something new. `Exists` if the name is taken, whatever has it.
    fn make(&self, at: &Place, what: What, mode: u16) -> Result<(usize, u64), Trouble> {
        let (folder, name) = self.folder_of(at)?;
        if self.with(folder, |node| node.entries().unwrap().contains_key(&name)) {
            return Err(Trouble::Exists);
        }
        self.pay(1)?;
        self.changes(folder.0);
        let node = self.node(what, mode);
        let now = node.mtime;
        let id = self.number(folder.0, node);
        self.with(folder, |node| {
            node.mtime = now;
            node.entries().unwrap().insert(name, id);
        });
        Ok((folder.0, id))
    }

    fn remove(&self, at: &Place) -> Result<(), Trouble> {
        let found = self.find(at, true)?;
        let (folder, name) = self.folder_of(at)?;
        self.needs_room()?;
        self.changes(folder.0);
        let now = self.now();
        self.with(folder, |node| {
            node.mtime = now;
            node.entries().unwrap().remove(&name);
        });
        let gone = self.volumes.borrow_mut()[found.0]
            .now
            .nodes
            .remove(&found.1);
        let size = gone.map_or(0, |node| node.size());
        self.room.set(self.room.get() + 1 + size);
        Ok(())
    }

    // What a test, or another program, does. It needs no rights and counts as no step.

    /// Makes the file `path`, or writes it anew, and the folders above it.
    pub fn put(&self, path: &str, text: &str) {
        self.put_bytes(path, text.as_bytes());
    }

    pub fn put_bytes(&self, path: &str, bytes: &[u8]) {
        self.folders(path);
        let at = place(path);
        match self.find(&at, false) {
            Ok(file) => {
                self.changes(file.0);
                let now = self.now();
                self.with(file, |node| {
                    node.what = What::File(bytes.into());
                    node.mtime = now;
                });
            }
            Err(_) => self.add(&at, What::File(bytes.into())),
        }
    }

    pub fn folder(&self, path: &str) {
        self.folders(&(path.to_owned() + "/x"));
    }

    pub fn link(&self, path: &str, target: &str) {
        self.folders(path);
        self.add(&place(path), What::Link(target.into()));
    }

    pub fn other(&self, path: &str) {
        self.folders(path);
        self.add(&place(path), What::Other);
    }

    fn folders(&self, path: &str) {
        let above = place(path).parent().unwrap();
        if self.find(&above, false).is_err() {
            self.folders(above.as_str());
            self.add(&above, What::Folder(BTreeMap::new()));
        }
    }

    fn add(&self, at: &Place, what: What) {
        let folder = self.find(&at.parent().unwrap(), false).unwrap();
        let mode = if matches!(what, What::Folder(_)) {
            0o755
        } else {
            0o644
        };
        self.changes(folder.0);
        let node = self.node(what, mode);
        let id = self.number(folder.0, node);
        let name = at.name().unwrap().to_owned();
        let old = self.with(folder, |node| node.entries().unwrap().insert(name, id));
        assert_eq!(old, None, "{at:?} is there already");
        self.touch(folder);
    }

    /// Something in this folder got a name or lost it.
    fn touch(&self, folder: (usize, u64)) {
        let now = self.now();
        self.with(folder, |node| node.mtime = now);
    }

    /// Takes `path` away, with all that is in it.
    pub fn take(&self, path: &str) {
        let at = place(path);
        let folder = self.find(&at.parent().unwrap(), false).unwrap();
        self.changes(folder.0);
        let name = at.name().unwrap();
        let id = self.with(folder, |node| node.entries().unwrap().remove(name));
        self.touch(folder);
        let mut gone = vec![id.unwrap()];
        while let Some(id) = gone.pop() {
            let node = self.volumes.borrow_mut()[folder.0].now.nodes.remove(&id);
            if let Some(What::Folder(entries)) = node.map(|node| node.what) {
                gone.extend(entries.into_values());
            }
        }
    }

    /// Gives `from` the name `to` on the same volume.
    pub fn rename(&self, from: &str, to: &str) {
        let (from, to) = (place(from), place(to));
        let [a, b] = [&from, &to].map(|at| self.find(&at.parent().unwrap(), false).unwrap());
        assert_eq!(a.0, b.0);
        self.changes(a.0);
        let id = self.with(a, |node| {
            node.entries().unwrap().remove(from.name().unwrap())
        });
        let to = to.name().unwrap().to_owned();
        let old = self.with(b, |node| node.entries().unwrap().insert(to, id.unwrap()));
        assert_eq!(old, None);
        self.touch(a);
        self.touch(b);
    }

    pub fn set_mode(&self, path: &str, mode: u16) {
        let at = self.find(&place(path), false).unwrap();
        self.changes(at.0);
        self.with(at, |node| node.mode = mode);
    }

    pub fn give_away(&self, path: &str) {
        let at = self.find(&place(path), false).unwrap();
        self.with(at, |node| node.theirs = true);
    }

    pub fn meta(&self, path: &str) -> Option<(Kind, Meta)> {
        let at = place(path);
        let (volume, id) = self.find(&at, false).ok()?;
        Some(self.with((volume, id), |node| {
            let meta = Meta {
                size: node.size(),
                mtime_ns: node.mtime,
                mode: node.mode,
                id: Identity {
                    service: volume as u64 + 1,
                    file: id,
                },
            };
            (node.kind(at.name().unwrap_or_default()), meta)
        }))
    }

    pub fn item(&self, path: &str) -> Item {
        let (_, meta) = self.meta(path).unwrap_or_else(|| panic!("no {path}"));
        Item {
            place: place(path),
            id: meta.id,
        }
    }

    pub fn text(&self, path: &str) -> Option<String> {
        let at = self.find(&place(path), false).ok()?;
        self.with(at, |node| match &node.what {
            What::File(bytes) => Some(String::from_utf8_lossy(bytes).into()),
            What::Link(target) => Some(format!("-> {target}")),
            _ => None,
        })
    }

    /// All that is there, by path: a file with its text, a folder with a slash at the end.
    pub fn all(&self) -> BTreeMap<String, String> {
        self.all_after(&[])
    }

    /// The same after a loss of power, with only what the volumes in `lost` have kept.
    pub fn all_after(&self, lost: &[&str]) -> BTreeMap<String, String> {
        let mut all = BTreeMap::new();
        for volume in self.volumes.borrow().iter() {
            let at = volume.at.as_str();
            let nodes = if lost.contains(&at) {
                &volume.kept.nodes
            } else {
                &volume.now.nodes
            };
            let mut open = vec![(at.to_owned(), volume.root)];
            while let Some((path, id)) = open.pop() {
                match &nodes[&id].what {
                    What::Folder(entries) => {
                        let below = entries
                            .iter()
                            .map(|(name, id)| (format!("{path}/{name}"), *id));
                        open.extend(below);
                        all.insert(path + "/", String::new());
                    }
                    What::File(bytes) => {
                        all.insert(path, String::from_utf8_lossy(bytes).into());
                    }
                    What::Link(target) => {
                        all.insert(path, format!("-> {target}"));
                    }
                    What::Other => {
                        all.insert(path, "other".into());
                    }
                }
            }
        }
        all
    }

    /// From here on, a loss of power leaves at least what is there now.
    pub fn keep(&self) {
        for volume in self.volumes.borrow_mut().iter_mut() {
            volume.kept = volume.now.clone();
            volume.old.clear();
        }
    }
}

impl Memory {
    /// The answer to a step that was taken.
    fn answer(&self, done: Result<(), Trouble>) -> Result<(), Trouble> {
        if self.deaf.take() {
            return Err(Trouble::NotAnswered);
        }
        done
    }

    fn do_make_folder(&self, at: &Place, mode: u16) -> Result<(), Trouble> {
        self.step(Call::MakeFolder(at.clone()))?;
        self.make(at, What::Folder(BTreeMap::new()), mode).map(drop)
    }

    fn do_copy_file(
        &self,
        from: &Place,
        to: &Place,
        cancel: &AtomicBool,
        moved: &mut dyn FnMut(u64),
    ) -> Result<(), Trouble> {
        self.step(Call::CopyFile(from.clone(), to.clone()))?;
        let source = self.find(from, true)?;
        self.with(source, |node| node.may(READ))?;
        let size = self.with(source, |node| match &node.what {
            What::File(bytes) => Ok(bytes.len()),
            _ => Err(Trouble::NotPossible),
        })?;
        let new = self.make(to, What::File(Vec::new()), 0o600)?;
        let began = || [source.0, new.0].map(|at| self.volumes.borrow()[at].began);
        let first = began();
        let half = size.div_ceil(2);
        for piece in [0..half, half..usize::MAX] {
            let step = self.step(Call::Piece(to.clone()));
            if step == Err(Trouble::NotAnswered) || began() != first {
                return Err(Trouble::NotAnswered);
            }
            // Both are open: another name, or none, changes nothing.
            let read = |node: Option<&Node>| match node.map(|node| &node.what) {
                Some(What::File(bytes)) => {
                    bytes[piece.start.min(bytes.len())..piece.end.min(bytes.len())].to_vec()
                }
                _ => Vec::new(),
            };
            let bytes = read(self.volumes.borrow()[source.0].now.nodes.get(&source.1));
            let done = step.and_then(|()| {
                if cancel.load(Ordering::Relaxed) {
                    return Err(Trouble::Cancelled);
                }
                self.pay(bytes.len() as u64)
            });
            if done.is_err() {
                if self.find(to, false) == Ok(new) {
                    let _ = self.remove(to);
                }
                return done;
            }
            self.changes(new.0);
            let now = self.now();
            if let Some(node) = self.volumes.borrow_mut()[new.0].now.nodes.get_mut(&new.1)
                && let What::File(copy) = &mut node.what
            {
                copy.extend(&bytes);
                node.mtime = now;
            }
            moved(bytes.len() as u64);
        }
        Ok(())
    }

    fn do_copy_link(&self, from: &Place, to: &Place) -> Result<(), Trouble> {
        self.step(Call::CopyLink(from.clone(), to.clone()))?;
        let source = self.find(from, true)?;
        let target = self.with(source, |node| match &node.what {
            What::Link(target) => Ok(target.clone()),
            _ => Err(Trouble::NotPossible),
        })?;
        self.make(to, What::Link(target), 0o777).map(drop)
    }

    fn do_rename_new(&self, from: &Place, to: &Place) -> Result<(), Trouble> {
        self.step(Call::RenameNew(from.clone(), to.clone()))?;
        let found = self.find(from, true)?;
        let (old, old_name) = self.folder_of(from)?;
        let (new, new_name) = self.folder_of(to)?;
        if old.0 != new.0 {
            return Err(Trouble::OtherVolume);
        }
        if self.with(new, |node| node.entries().unwrap().contains_key(&new_name)) {
            return Err(Trouble::Exists);
        }
        if from.holds(to) {
            return Err(Trouble::NotPossible);
        }
        self.needs_room()?;
        self.changes(old.0);
        let now = self.now();
        for (folder, name, id) in [(old, old_name, None), (new, new_name, Some(found.1))] {
            self.with(folder, |node| {
                node.mtime = now;
                let entries = node.entries().unwrap();
                match id {
                    Some(id) => entries.insert(name, id),
                    None => entries.remove(&name),
                }
            });
        }
        Ok(())
    }

    fn do_set(&self, at: &Place, mode: Option<u16>, mtime_ns: Option<u64>) -> Result<(), Trouble> {
        self.step(Call::Set(at.clone()))?;
        let found = self.find(at, true)?;
        if self.with(found, |node| node.theirs) {
            return Err(Trouble::NotAllowed);
        }
        self.needs_room()?;
        self.changes(found.0);
        let now = self.now();
        self.with(found, |node| {
            match node.what {
                What::File(_) if node.mode & (READ | WRITE) == 0 && mtime_ns.is_some() => {
                    return Err(Trouble::NotAllowed);
                }
                What::File(_) => {}
                _ if mtime_ns.is_some() => return Err(Trouble::NotPossible),
                _ => {}
            }
            if let Some(mode) = mode {
                // No service keeps the others.
                node.mode = mode & 0o1777;
                // For the service of `/tmp` this is a change like any other.
                if at.as_str().starts_with(TMP) {
                    node.mtime = now;
                }
            }
            node.mtime = mtime_ns.unwrap_or(node.mtime);
            Ok(())
        })
    }

    fn do_write_new(&self, at: &Place, bytes: &[u8]) -> Result<(), Trouble> {
        self.step(Call::WriteNew(at.clone()))?;
        if self.room.get() <= bytes.len() as u64 {
            return Err(Trouble::Full);
        }
        self.make(at, What::File(bytes.into()), 0o600)?;
        self.pay(bytes.len() as u64)
    }

    fn do_read(&self, at: &Place, most: usize) -> Result<Vec<u8>, Trouble> {
        self.step(Call::Read(at.clone()))?;
        let found = self.find(at, true)?;
        self.with(found, |node| node.may(READ))?;
        self.with(found, |node| match &node.what {
            What::File(bytes) if bytes.len() <= most => Ok(bytes.clone()),
            _ => Err(Trouble::NotPossible),
        })
    }

    fn do_sync(&self, at: &Place) -> Result<(), Trouble> {
        self.step(Call::Sync(at.clone()))?;
        let found = self.find(at, true)?;
        self.with(found, |node| match node.what {
            What::File(_) if node.mode & (READ | WRITE) == 0 => Err(Trouble::NotAllowed),
            What::File(_) => Ok(()),
            _ => Err(Trouble::NotPossible),
        })?;
        let volume = &mut self.volumes.borrow_mut()[found.0];
        volume.kept = volume.now.clone();
        volume.old.clear();
        Ok(())
    }

    fn do_remove_file(&self, at: &Place) -> Result<(), Trouble> {
        self.step(Call::RemoveFile(at.clone()))?;
        let found = self.find(at, true)?;
        if self.with(found, |node| matches!(node.what, What::Folder(_))) {
            return Err(Trouble::NotPossible);
        }
        self.remove(at)
    }

    fn do_remove_folder(&self, at: &Place) -> Result<(), Trouble> {
        self.step(Call::RemoveFolder(at.clone()))?;
        let found = self.find(at, true)?;
        let empty = self.with(found, |node| match &node.what {
            What::Folder(entries) => Ok(entries.is_empty()),
            _ => Err(Trouble::NotPossible),
        })?;
        if !empty {
            return Err(Trouble::Exists);
        }
        self.remove(at)
    }
}

impl Disk for Memory {
    fn home(&self) -> &Place {
        &self.home
    }

    fn random(&self) -> Result<u64, Trouble> {
        let number = self.random.get().ok_or(Trouble::NotPossible)?;
        self.random.set(Some(number.wrapping_add(1)));
        Ok(number)
    }

    fn look(&self, at: &Place) -> Result<(Kind, Meta), Trouble> {
        self.step(Call::Look(at.clone()))?;
        let real = self.real(at);
        if self.volume(at).is_none() && self.volumes.borrow().iter().any(|v| real.holds(&v.at)) {
            // The folders that hold the volumes tell nothing of themselves.
            let id = Identity {
                service: 0,
                file: 0,
            };
            return Ok((
                Kind::Folder,
                Meta {
                    size: 0,
                    mtime_ns: 0,
                    mode: 0,
                    id,
                },
            ));
        }
        let found = self.find(at, true)?;
        self.with(found, |node| match node.what {
            // One that is closed cannot be opened to ask about it, whoever has it.
            What::Folder(_) => node.may(READ).or(node.may(SEARCH)),
            _ => node.may(READ),
        })?;
        Ok(self.meta(at.as_str()).unwrap())
    }

    fn names(&self, at: &Place, each: &mut dyn FnMut(&str) -> bool) -> Result<(), Trouble> {
        self.step(Call::Names(at.clone()))?;
        let found = self.find(at, true)?;
        self.with(found, |node| node.entries().map(drop))?;
        self.with(found, |node| node.may(READ))?;
        let entries = self.with(found, |node| node.entries().unwrap().clone());
        // In no order that somebody could rely on.
        let _ = entries.keys().rev().all(|name| each(name));
        Ok(())
    }

    fn make_folder(&self, at: &Place, mode: u16) -> Result<(), Trouble> {
        self.answer(self.do_make_folder(at, mode))
    }

    fn copy_file(
        &self,
        from: &Place,
        to: &Place,
        cancel: &AtomicBool,
        moved: &mut dyn FnMut(u64),
    ) -> Result<(), Trouble> {
        self.answer(self.do_copy_file(from, to, cancel, moved))
    }

    fn copy_link(&self, from: &Place, to: &Place) -> Result<(), Trouble> {
        self.answer(self.do_copy_link(from, to))
    }

    fn rename_new(&self, from: &Place, to: &Place) -> Result<(), Trouble> {
        self.answer(self.do_rename_new(from, to))
    }

    fn set(&self, at: &Place, mode: Option<u16>, mtime_ns: Option<u64>) -> Result<(), Trouble> {
        self.answer(self.do_set(at, mode, mtime_ns))
    }

    fn write_new(&self, at: &Place, bytes: &[u8]) -> Result<(), Trouble> {
        self.answer(self.do_write_new(at, bytes))
    }

    fn read(&self, at: &Place, most: usize) -> Result<Vec<u8>, Trouble> {
        self.do_read(at, most)
    }

    fn sync(&self, at: &Place) -> Result<(), Trouble> {
        self.answer(self.do_sync(at))
    }

    fn remove_file(&self, at: &Place) -> Result<(), Trouble> {
        self.answer(self.do_remove_file(at))
    }

    fn remove_folder(&self, at: &Place) -> Result<(), Trouble> {
        self.answer(self.do_remove_folder(at))
    }
}
