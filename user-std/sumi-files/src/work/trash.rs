//! The Trash: the folder `.trash` in the home.
//!
//! Each thing has a number, a folder with that number in which it keeps its own name, and beside
//! that a small file, the record, that says where it was.
//! `docs/reference/files/trash-format.md` has the format.
//!
//! On the way in the folder comes first, then the record, then the thing. On the way out the thing
//! goes first, then the folder if nothing else is in it, then the record. A number that has a
//! record is not free. So if this stops anywhere, no old record can be beside another thing. The
//! numbers are random ones, as the numbers of the copies are, so none is used twice.
//!
//! A person can put something in there by hand. So only what is known as made here is taken away:
//! no link is followed, and what is no record stays.
use super::{Bin, Item, NotPut, Run, Side, TRIES, Why, copy::lost, is_folder, side, unsure};
use crate::{
    disk::Disk,
    list::{Identity, Kind, Meta, Trouble, new_key},
    place::{BadPlace, Place},
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) mod record;

const NAME: &str = ".trash";
/// The Trash, and each folder in it. What was deleted is nobody else's business.
const MODE: u16 = 0o700;
const RECORD: &str = ".from";

/// The number of a thing in the Trash. None is used again.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct TrashId(pub u64);

/// A thing in the Trash that somebody chose there.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InTrash {
    pub id: TrashId,
    pub what: Identity,
}

/// What is known about a thing in the Trash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trashed {
    /// Stands for it in a table, as [`Entry::key`](crate::list::Entry::key) does. Another one each
    /// time.
    pub key: u64,
    pub id: TrashId,
    pub name: String,
    pub kind: Kind,
    /// All zero if its service says nothing about it. Then nothing can be done with it.
    pub meta: Meta,
    /// Where it was. `None`: its record is not there, or not good.
    pub from: Option<Place>,
    /// When it went there. `None`: as before, or the machine did not know the date.
    pub when_ns: Option<u64>,
}

impl Trashed {
    /// It, to be named in a request.
    pub fn item(&self) -> InTrash {
        InTrash {
            id: self.id,
            what: self.meta.id,
        }
    }
}

impl TrashId {
    /// The number under which something is at `at`, if that is in the Trash.
    pub fn of(home: &Place, at: &Place) -> Option<Self> {
        let trash = folder(home).ok()?;
        let below = at.as_str().strip_prefix(trash.as_str())?;
        Self::parse(below.strip_prefix('/')?.split('/').next()?)
    }

    /// Only as it is written here: `0a` and `A` are no numbers.
    fn parse(text: &str) -> Option<Self> {
        let id = u64::from_str_radix(text, 16).ok()?;
        (format!("{id:x}") == text).then_some(Self(id))
    }

    /// The folder in which the thing is.
    fn folder(self, home: &Place) -> Result<Place, BadPlace> {
        folder(home)?.join(&format!("{:x}", self.0))
    }

    fn record(self, home: &Place) -> Result<Place, BadPlace> {
        folder(home)?.join(&format!("{:x}{RECORD}", self.0))
    }

    /// Under which place a person hears of what has this number, as nobody knows its name before one
    /// looks.
    pub(super) fn place(self, home: &Place) -> Place {
        self.folder(home).unwrap_or_else(|_| home.clone())
    }
}

fn folder(home: &Place) -> Result<Place, BadPlace> {
    home.join(NAME)
}

/// Whether what is at `at` stays there: the home, what holds it, the Trash and all that is in it.
/// What is in the Trash leaves it only by requests of its own.
pub fn protects_item(home: &Place, at: &Place) -> bool {
    at.holds(home) || protects_target(home, at)
}

/// Whether nothing comes to `at` but by the Trash itself: it is the Trash, or in it.
pub fn protects_target(home: &Place, at: &Place) -> bool {
    folder(home).is_ok_and(|trash| trash.holds(at))
}

/// What there is at the place of the Trash. Only with the first two can something go there.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Ready,
    /// It is made when the first thing goes there.
    NotYet,
    /// This user may not look for it in the home, or there is none and he may make none.
    HomeClosed,
    /// Something else has its name: a file, or a link.
    NoFolder,
    /// Its mode is not 0700, so somebody else may look into it or its owner may not use it. If it is
    /// this user's, `chmod 700 ~/.trash` makes it right.
    WrongMode,
    /// Something is there that this user may not open. Either it is his and its mode shuts him out,
    /// and `chmod 700 ~/.trash` makes it right, or it is somebody else's, and that is refused. No
    /// service says which: it tells the owner and the mode only of what one may open.
    Closed,
    /// It is on another volume than the home, or nobody can say on which one the home is.
    NotInHome,
}

/// Why there is a Trash or none. Nothing here changes what is wrong: a folder that Files did not
/// make like this can have things in it that somebody else put there.
pub fn state(disk: &dyn Disk) -> Result<State, Trouble> {
    Ok(state_in(disk)?.0)
}

/// The same, and the volume of the home.
fn state_in(disk: &dyn Disk) -> Result<(State, u64), Trouble> {
    let (_, home) = disk.look(disk.home())?;
    let service = home.id.service;
    let trash = folder(disk.home()).map_err(|_| Trouble::NotPossible)?;
    let state = match disk.look(&trash) {
        _ if service == 0 => State::NotInHome,
        Err(Trouble::Gone) if home.mode & 0o300 == 0o300 => State::NotYet,
        Err(Trouble::Gone) => State::HomeClosed,
        // The way to it, or itself.
        Err(Trouble::NotAllowed) if home.mode & 0o100 == 0 => State::HomeClosed,
        Err(Trouble::NotAllowed) => State::Closed,
        Err(trouble) => return Err(trouble),
        Ok((kind, _)) if kind != Kind::Folder => State::NoFolder,
        Ok((_, meta)) if meta.id.service != service => State::NotInHome,
        Ok((_, meta)) if meta.mode & 0o777 != MODE => State::WrongMode,
        // With this mode only its owner can.
        Ok(_) => match disk.names(&trash, &mut |_| false) {
            Err(Trouble::NotAllowed) => State::Closed,
            read => read.map(|()| State::Ready)?,
        },
    };
    Ok((state, service))
}

/// Whether the Trash is there, and the volume of the home. It fails if what is there is none.
fn look(disk: &dyn Disk) -> Result<(bool, u64), Trouble> {
    match state_in(disk)? {
        (State::Ready, service) => Ok((true, service)),
        (State::NotYet, service) => Ok((false, service)),
        (State::HomeClosed | State::Closed, _) => Err(Trouble::NotAllowed),
        _ => Err(Trouble::NotPossible),
    }
}

/// Whether `item` can go to the Trash. It is on the volume of the home, and the Trash is there or
/// can be made. If not, [`state`] says whether that is because of the Trash.
pub fn can_hold(disk: &dyn Disk, item: &Item) -> bool {
    let holds = |(state, service)| {
        matches!(state, State::Ready | State::NotYet) && item.id.service == service
    };
    !protects_item(disk.home(), &item.place) && state_in(disk).is_ok_and(holds)
}

/// What [`list`] found.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Listed {
    /// In no order.
    pub items: Vec<Trashed>,
    /// How many of the numbered folders could not be read. Perhaps something is in them.
    pub unread: usize,
}

/// All that is in the Trash. If there is none, that is nothing.
///
/// It asks the service four things for each. It ends at the first that gets no answer, as every
/// next one would wait too, and with [`Trouble::Cancelled`] when `cancel` gets `true`.
pub fn list(disk: &dyn Disk, cancel: &AtomicBool) -> Result<Listed, Trouble> {
    let mut all = Listed::default();
    let (there, service) = look(disk)?;
    if !there {
        return Ok(all);
    }
    for (id, record) in numbers(disk)? {
        if record {
            continue;
        }
        go_on(cancel)?;
        let inside = open(disk, id, service).and_then(|folder| names(disk, &folder));
        let inside = match inside {
            Ok(inside) => inside,
            // Somebody took it out, or it is no folder of the Trash.
            Err(Trouble::Gone | Trouble::NotPossible) => continue,
            Err(Trouble::NotAnswered) => return Err(Trouble::NotAnswered),
            // It is closed, or damaged. That is about this one.
            Err(_) => {
                all.unread += 1;
                continue;
            }
        };
        // There is one. If there are more, somebody put them there, and they are shown too.
        for name in inside {
            go_on(cancel)?;
            let at = id.place(disk.home()).join(&name);
            let looked = at.map_or(Err(Trouble::NotPossible), |at| disk.look(&at));
            let (kind, meta) = match looked {
                Err(Trouble::Gone) => continue,
                Err(Trouble::NotAnswered) => return Err(Trouble::NotAnswered),
                looked => looked.unwrap_or((Kind::Other, NOTHING)),
            };
            let (from, when_ns) = origin(disk, id, &name)?.unzip();
            all.items.push(Trashed {
                key: new_key(),
                id,
                name,
                kind,
                meta,
                from,
                when_ns: when_ns.flatten(),
            });
        }
    }
    Ok(all)
}

fn go_on(cancel: &AtomicBool) -> Result<(), Trouble> {
    match cancel.load(Ordering::Relaxed) {
        true => Err(Trouble::Cancelled),
        false => Ok(()),
    }
}

/// The folder with this number, if it is a real one on the volume `service` of the Trash. A link, or
/// another volume that shows there, leads to things that nobody put into the Trash.
fn open(disk: &dyn Disk, id: TrashId, service: u64) -> Result<Place, Trouble> {
    let folder = id.folder(disk.home()).map_err(|_| Trouble::NotPossible)?;
    let (kind, meta) = disk.look(&folder)?;
    if kind != Kind::Folder || meta.id.service != service {
        return Err(Trouble::NotPossible);
    }
    Ok(folder)
}

const NOTHING: Meta = Meta {
    size: 0,
    mtime_ns: 0,
    mode: 0,
    id: Identity {
        service: 0,
        file: 0,
    },
};

/// What the record of this number says, if there is one that can be read as a record. It fails only
/// if nobody answers.
fn recorded(disk: &dyn Disk, id: TrashId) -> Result<Option<(Place, Option<u64>)>, Trouble> {
    let Ok(record) = id.record(disk.home()) else {
        return Ok(None);
    };
    match disk.read(&record, record::MOST) {
        Err(Trouble::NotAnswered) => Err(Trouble::NotAnswered),
        read => Ok(read.ok().and_then(|bytes| record::read(&bytes))),
    }
}

/// Where the thing `name` with this number was, and when it went, if it has a good record. One that
/// leads to a protected place is not good, and one for another name is about something else.
fn origin(
    disk: &dyn Disk,
    id: TrashId,
    name: &str,
) -> Result<Option<(Place, Option<u64>)>, Trouble> {
    let good =
        |(from, _): &(Place, _)| !protects_item(disk.home(), from) && from.name() == Some(name);
    Ok(recorded(disk, id)?.filter(good))
}

/// The names in the folder `at`.
fn names(disk: &dyn Disk, at: &Place) -> Result<Vec<String>, Trouble> {
    let mut names = Vec::new();
    disk.names(at, &mut |name| {
        names.push(name.to_owned());
        true
    })?;
    Ok(names)
}

/// The numbers in the Trash, each with whether it is the name of a record. One can come twice. What
/// else is there is not from here.
fn numbers(disk: &dyn Disk) -> Result<Vec<(TrashId, bool)>, Trouble> {
    let trash = folder(disk.home()).map_err(|_| Trouble::NotPossible)?;
    let mut numbers = Vec::new();
    disk.names(&trash, &mut |name| {
        let record = name.strip_suffix(RECORD);
        let id = TrashId::parse(record.unwrap_or(name));
        numbers.extend(id.map(|id| (id, record.is_some())));
        true
    })?;
    Ok(numbers)
}

/// The Trash of this user.
pub(super) struct HomeTrash;

impl Bin for HomeTrash {
    fn can_hold(&self, disk: &dyn Disk, item: &Item) -> bool {
        can_hold(disk, item)
    }

    fn put(&self, disk: &dyn Disk, item: &Item) -> Result<Side, NotPut> {
        let home = disk.home();
        if protects_item(home, &item.place) {
            return Err(Why::Protected.into());
        }
        let name = item.place.name().ok_or(Trouble::NotPossible)?;
        let (mut there, service) = look(disk)?;
        if item.id.service != service {
            return Err(Trouble::NotPossible.into());
        }
        if !there {
            match disk.make_folder(&folder(home)?, MODE) {
                // Another program was faster. It is looked at like any other.
                Err(Trouble::Exists) => {}
                made => made?,
            }
            there = look(disk)?.0;
        }
        if !there {
            return Err(Trouble::NotPossible.into());
        }
        for _ in 0..TRIES {
            let id = TrashId(disk.random()?);
            let to = id.folder(home)?.join(name)?;
            if !make_number(disk, id, &item.place)? {
                continue;
            }
            match disk.rename_new(&item.place, &to) {
                Ok(()) => return what_went(disk, id, item, &to),
                Err(why) if unsure(why) => match disk.look(&to) {
                    Ok(_) => return what_went(disk, id, item, &to),
                    Err(Trouble::Gone) => {
                        let _ = clear(disk, id);
                        return Err(why.into());
                    }
                    // Nobody knows where it is.
                    Err(_) => return Err(not_put(why, &to, item.id)),
                },
                // Somebody emptied the Trash just now, and took the folder for one that was left.
                Err(Trouble::Gone) if is_gone(disk, &id.folder(home)?) => {
                    let _ = clear(disk, id);
                }
                Err(why) => {
                    let _ = clear(disk, id);
                    return Err(why.into());
                }
            }
        }
        Err(Trouble::Exists.into())
    }

    fn back(&self, disk: &dyn Disk, held: &Item, to: &Place) -> Result<(), Why> {
        let (now, _) = side(disk, &held.place).map_err(|why| lost(why.into()))?;
        if now.item.id != held.id {
            return Err(Why::Changed);
        }
        match disk.rename_new(&held.place, to) {
            Err(why) if unsure(why) => {
                if !disk.look(to).is_ok_and(|(_, now)| now.id == held.id) {
                    return Err(why.into());
                }
            }
            renamed => renamed?,
        }
        if let Some(id) = TrashId::of(disk.home(), &held.place) {
            let _ = clear(disk, id);
        }
        Ok(())
    }

    fn keep(&self, disk: &dyn Disk, held: &Item) -> Result<(), Trouble> {
        match disk.sync(&held.place) {
            // It is a folder, or closed. Its record is on the same volume.
            Err(Trouble::NotPossible | Trouble::NotAllowed) => {
                let id = TrashId::of(disk.home(), &held.place).ok_or(Trouble::NotPossible)?;
                let record = id.record(disk.home());
                disk.sync(&record.map_err(|_| Trouble::NotPossible)?)
            }
            kept => kept,
        }
    }
}

/// Makes the folder and the record for what is at `from`. `false`: this number is taken. If it
/// fails, nothing of it is left, if that can be.
fn make_number(disk: &dyn Disk, id: TrashId, from: &Place) -> Result<bool, Why> {
    let folder = id.folder(disk.home())?;
    match disk.make_folder(&folder, MODE) {
        Err(Trouble::Exists) => return Ok(false),
        made => made?,
    }
    match write_record(disk, id, from) {
        Ok(()) => Ok(true),
        // An old one, whose thing is long gone. It stays as it is, and its number is not taken.
        Err(why) if why == Trouble::Exists.into() => {
            // An empty folder that cannot go harms nobody.
            let _ = disk.remove_folder(&folder);
            Ok(false)
        }
        Err(why) => {
            let _ = clear(disk, id);
            Err(why)
        }
    }
}

fn write_record(disk: &dyn Disk, id: TrashId, from: &Place) -> Result<(), Why> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| u64::try_from(now.as_nanos()).unwrap_or(0));
    let text = record::write(from, now);
    Ok(disk.write_new(&id.record(disk.home())?, text.as_bytes())?)
}

/// Whether the record is there. A service that ended right before the thing went has lost it, and
/// then it is written again.
fn has_record(disk: &dyn Disk, id: TrashId, from: &Place) -> Result<(), Why> {
    match disk.look(&id.record(disk.home())?) {
        Err(Trouble::Gone) => write_record(disk, id, from),
        looked => Ok(looked.map(drop)?),
    }
}

/// Looks at what came to `to` in the Trash. If it is not `item`, it goes back.
fn what_went(disk: &dyn Disk, id: TrashId, item: &Item, to: &Place) -> Result<Side, NotPut> {
    let (why, what) = match side(disk, to) {
        Ok((now, _)) if now.item.id == item.id => match has_record(disk, id, &item.place) {
            Ok(()) => return Ok(now),
            Err(why) => (why, item.id),
        },
        Ok((now, _)) => (Why::Changed, now.item.id),
        // Its service took back what it did, or somebody took it out again.
        Err(Trouble::Gone) => {
            let _ = clear(disk, id);
            return Err(Why::Lost.into());
        }
        Err(why) => (why.into(), item.id),
    };
    match disk.rename_new(to, &item.place) {
        Ok(()) => {
            let _ = clear(disk, id);
            Err(why.into())
        }
        Err(_) => Err(not_put(why, to, what)),
    }
}

fn not_put(why: impl Into<Why>, at: &Place, id: Identity) -> NotPut {
    let place = at.clone();
    NotPut {
        why: why.into(),
        held: Some(Item { place, id }),
    }
}

fn is_gone(disk: &dyn Disk, at: &Place) -> bool {
    matches!(disk.look(at), Err(Trouble::Gone))
}

/// Takes away the folder of a number whose thing is gone, and then its record. If something else is
/// in the folder, or the record is not one of ours, they stay: that is somebody's.
///
/// If it stops in between, the record is left. It is not shown, its number is not used again, and
/// [`sweep`] takes it later.
pub(super) fn clear(disk: &dyn Disk, id: TrashId) -> Result<(), Trouble> {
    let (Ok(record), Ok(folder)) = (id.record(disk.home()), id.folder(disk.home())) else {
        return Ok(());
    };
    match disk.remove_folder(&folder) {
        Ok(()) | Err(Trouble::Gone) => {}
        Err(Trouble::NotAnswered) => return Err(Trouble::NotAnswered),
        Err(_) => return Ok(()),
    }
    match recorded(disk, id)? {
        Some(_) => disk.remove_file(&record),
        None => Ok(()),
    }
}

/// If nothing is in the Trash any more, takes away the records that were left there, each with its
/// empty folder. It ends as [`list`] does.
pub(super) fn sweep(disk: &dyn Disk, cancel: &AtomicBool) -> Result<(), Trouble> {
    let (there, service) = look(disk)?;
    if !there {
        return Ok(());
    }
    let (records, folders): (Vec<_>, Vec<_>) =
        numbers(disk)?.into_iter().partition(|(_, record)| *record);
    for (id, _) in folders {
        go_on(cancel)?;
        let mut empty = true;
        let read = open(disk, id, service).and_then(|folder| {
            disk.names(&folder, &mut |_| {
                empty = false;
                false
            })
        });
        // Any other trouble is about this one: it went just now, is none of the Trash, or cannot be
        // read. Then it stays, and its record too.
        if read == Err(Trouble::NotAnswered) {
            return Err(Trouble::NotAnswered);
        }
        if !empty {
            return Ok(());
        }
    }
    for (id, _) in records {
        go_on(cancel)?;
        // The folder goes first, and only if it is empty. Somebody can be putting something in just
        // now. Then that fails and takes another number, and does not come to a folder without its
        // record.
        if recorded(disk, id)?.is_some() {
            clear(disk, id)?;
        }
    }
    Ok(())
}

/// Where the thing `item` is in the Trash, and what it is now.
pub(super) fn find(disk: &dyn Disk, item: &InTrash) -> Result<(Side, u16), Why> {
    if item.what.service == 0 {
        return Err(Trouble::NotPossible.into());
    }
    let (there, service) = look(disk)?;
    if !there {
        return Err(Trouble::Gone.into());
    }
    let folder = open(disk, item.id, service)?;
    let mut why = Trouble::Gone.into();
    for name in names(disk, &folder)? {
        let found = side(disk, &folder.join(&name)?)?;
        if found.0.item.id == item.what {
            return Ok(found);
        }
        why = Why::Changed;
    }
    Err(why)
}

impl Run<'_> {
    pub(super) fn trash(&mut self, item: &Item) -> Result<(), Why> {
        self.asking(item.id.service, |run| run.trash_it(item))
    }

    fn trash_it(&mut self, item: &Item) -> Result<(), Why> {
        self.movable(item)?;
        self.same(item)?;
        let held = self.put(item)?;
        self.note_held(&item.place, &held.item);
        self.has_new_name(item.place.clone(), &held, None);
        Ok(())
    }

    /// Brings things from the Trash to where they were. A folder comes before what was in it, so
    /// that this finds its place again.
    pub(super) fn put_back(&mut self, items: Vec<InTrash>) {
        let home = self.disk.home();
        let mut sorted = Vec::with_capacity(items.len());
        for item in items {
            // After a cancel or without an answer the order is of no interest: none goes.
            let from = if self.cancelled() {
                None
            } else {
                let read = self.asking(item.what.service, |run| {
                    Ok(recorded(run.disk, item.id)?.map(|(from, _)| from))
                });
                read.unwrap_or_default()
            };
            sorted.push((from, item));
        }
        sorted.sort_by(|(a, _), (b, _)| (a.is_none(), a).cmp(&(b.is_none(), b)));
        let items = sorted.into_iter().map(|(_, item)| item).collect();
        self.each(
            items,
            |item| item.id.place(home),
            |run, item| run.asking(item.what.service, |run| run.put_one_back(item)),
        );
    }

    fn put_one_back(&mut self, item: &InTrash) -> Result<(), Why> {
        let (held, _) = find(self.disk, item)?;
        let name = held.item.place.name().ok_or(Trouble::NotPossible)?;
        let old = origin(self.disk, item.id, name)?.map(|(from, _)| from);
        let old = match old {
            Some(from) if self.is_there(from.parent().as_ref(), item)? => Some(from),
            _ => None,
        };
        let to = match &old {
            Some(from) => from.clone(),
            None => self.disk.home().join(name)?,
        };
        self.can_get(&to)?;
        self.bin.back(self.disk, &held.item, &to)?;
        let mut now = held;
        now.item.place = to;
        if old.is_none() {
            self.elsewhere.push(now.item.clone());
        }
        self.has_new_name(item.id.place(self.disk.home()), &now, None);
        Ok(())
    }

    /// Whether `folder` is still a folder to which `item` can go in one step.
    fn is_there(&self, folder: Option<&Place>, item: &InTrash) -> Result<bool, Why> {
        let Some(folder) = folder else {
            return Ok(false);
        };
        match self.side(folder) {
            Ok((now, _)) => Ok(is_folder(now.kind) && now.item.id.service == item.what.service),
            Err(Trouble::Gone) => Ok(false),
            Err(why) => Err(why.into()),
        }
    }
}
