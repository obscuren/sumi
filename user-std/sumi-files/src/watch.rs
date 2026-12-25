//! What changes in a folder while it is open.
//!
//! A file service tells in a watch that something happened to a name, and not what is there now.
//! So [`follow`] takes an event as a reason to look, and tells what it saw. If it can have missed
//! something, it reads the folder again.
use crate::{
    list::{self, Change, Identity, Kind, Meta, Trouble},
    place::Place,
};
#[cfg(target_os = "sumi")]
mod live;
#[cfg(target_os = "sumi")]
pub use live::Live;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};
use sumi_proto::dir::watch::{CREATE, Event, OVERFLOW, REMOVE, RENAME};

const MS: u64 = 1_000_000;
/// The least time from the end of one reading to the next.
const READ_AGAIN: u64 = 1_000 * MS;
/// How long events are waited for after the first one. A program that saves a file makes some four
/// of them, and they are one change for a person.
const GATHER: u64 = 20 * MS;
/// The least time from one look at what events are about to the next. A file that is being written
/// has an event for each write.
const LOOK_AGAIN: u64 = 200 * MS;
/// With so many events they are looked at without waiting longer.
const MANY: usize = 256;
/// Nobody tells a watch that its folder got another name. So this often somebody looks.
const STILL_THERE: u64 = 5_000 * MS;
/// The waits before each new try after a failure. When they are used up, that was the last one.
const TRIES: [u64; 3] = [50 * MS, 250 * MS, 1_000 * MS];

/// Where [`follow`] hears what happens, and the clock that it goes by.
///
/// It has at most one watch.
pub trait Source {
    /// Watches the folder at `at`. The watch that it had is given back before.
    fn open(&mut self, at: &Place) -> Result<(), Why>;
    /// After an `OVERFLOW`: from now on each change is told again.
    fn scan(&mut self) -> Result<(), Why>;
    /// The next event, at most until `until`. Without a watch, and from an `OVERFLOW` to the next
    /// [`scan`](Source::scan), there is none, and only the time or the stop end it.
    fn wait(&mut self, until: u64) -> Waited;
    /// Gives the watch back, if there is one.
    fn close(&mut self);
    /// In nanoseconds, from any beginning.
    fn now(&self) -> u64;
    /// Whether nobody wants to hear more.
    fn stopped(&self) -> bool;
    /// Which folder is at `at`.
    fn look(&self, at: &Place) -> Result<Identity, Trouble>;
    /// What has this name in the watched folder, also if that is no longer at its place.
    fn entry(&self, name: &str) -> Result<(Kind, Meta), Trouble>;
    /// As [`list::read`], which it is but in a test.
    fn read(
        &self,
        at: &Place,
        first: &dyn Fn() -> Vec<String>,
        stop: &dyn Fn() -> bool,
        tell: &mut dyn FnMut(Change),
    ) -> Result<(), Trouble> {
        list::read(at, first, stop, tell)
    }
}

/// How [`Source::wait`] ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Waited {
    Event(Event),
    /// It is `until`. The watch is as good as before.
    Time,
    /// The service ended the watch. There is none now.
    Lost,
    Stopped,
}

/// What [`follow`] tells.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum News {
    /// Which folder the changes after this are about. It comes before the first change, and again
    /// if there is another folder at the place: begin with an empty list then.
    Folder(Identity),
    Change(Change),
    /// The folder was read, but what changes from now on is not told. This is the last news.
    Quiet(Why),
    /// The folder cannot be read. This is the last news.
    Trouble(Trouble),
    /// There is no folder at the place, or no longer. This is the last news.
    Gone,
}

/// Why there is no watch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Why {
    /// The service has none for this folder.
    NotOffered,
    /// The folder has too many entries, or this user too many watches. The service does not say
    /// which.
    TooMany,
    /// It failed in another way, more than once.
    Refused,
}

/// Follows the folder at `place`: tells which one it is, what is in it, and then what changes, until
/// it is stopped or has told its last news. After a stop nothing is told.
///
/// `first` is as for [`list::read`]. No watch is left behind.
pub fn follow(
    source: &mut dyn Source,
    place: &Place,
    first: &dyn Fn() -> Vec<String>,
    tell: &mut dyn FnMut(News),
) {
    let mut it = Follow {
        source,
        place,
        first,
        tell,
        folder: None,
        known: BTreeMap::new(),
        went: BTreeSet::new(),
        read_at: None,
        missed: true,
        fresh: false,
        failures: 0,
    };
    let last = loop {
        let end = it.watch();
        // Also if there is another try, as that opens its own.
        it.source.close();
        match end {
            End::Stopped => break None,
            End::Last(news) => break Some(news),
            End::Failed(news) => match TRIES.get(it.failures) {
                Some(&wait) => {
                    it.failures += 1;
                    if it.pause(it.source.now() + wait).is_err() {
                        break None;
                    }
                }
                None => match it.last_reading(news) {
                    End::Stopped => break None,
                    End::Last(news) => break Some(news),
                    End::Failed(news @ News::Trouble(_)) => break Some(news),
                    // Another folder came in that moment, and this can go on for long.
                    End::Failed(_) => {
                        if it.pause(it.source.now() + TRIES[2]).is_err() {
                            break None;
                        }
                    }
                },
            },
        }
    };
    if let Some(news) = last {
        let _ = it.say(news);
    }
}

struct Follow<'a> {
    source: &'a mut dyn Source,
    place: &'a Place,
    first: &'a dyn Fn() -> Vec<String>,
    tell: &'a mut dyn FnMut(News),
    /// The one that was told last.
    folder: Option<Identity>,
    /// The entries that were told, while there is a watch.
    known: BTreeMap<String, Known>,
    /// Entries that went while the folder was read. This is not told before the events that came
    /// meanwhile are looked at: one of them can say what the new name is.
    went: BTreeSet<String>,
    /// When the last reading ended.
    read_at: Option<u64>,
    /// Whether something can have happened since the last reading that nobody told.
    missed: bool,
    /// Whether all that the last reading saw was told, and nobody waited since then.
    fresh: bool,
    failures: usize,
}

struct Known {
    kind: Kind,
    /// Its number, by which the events call it too. `None`: the service did not tell it.
    file: Option<u64>,
}

/// Why it does not go on as it is.
enum End {
    Stopped,
    Last(News),
    /// It is worth another try. If there have been enough, this is the last news.
    Failed(News),
}

impl Follow<'_> {
    /// Opens a watch, reads the folder and tells what changes, as long as that goes.
    fn watch(&mut self) -> End {
        let Err(end) = self.watched();
        end
    }

    fn watched(&mut self) -> Result<std::convert::Infallible, End> {
        self.go_on()?;
        let folder = self.look()?;
        self.calm()?;
        // The watch comes before the names. So what happens between the two is in both.
        let mut watch = self.source.open(self.place);
        self.go_on()?;
        if watch == Err(Why::Refused) && !self.missed {
            return Err(quiet(Why::Refused));
        }
        loop {
            self.read(folder, watch.is_ok())?;
            watch.map_err(quiet)?;
            // However it ends, the next thing to happen is not heard.
            self.missed = true;
            self.live(folder)?;
            // Too much happened at once for the service to tell all of it.
            self.calm()?;
            watch = self.source.scan();
            self.go_on()?;
        }
    }

    /// There will be no watch. So whatever happened since the last reading, or went during it, is
    /// read before `news` says that the list was true.
    fn last_reading(&mut self, news: News) -> End {
        if self.fresh || !matches!(news, News::Quiet(_)) {
            return End::Last(news);
        }
        let read = self.calm().and_then(|()| {
            let folder = self.look()?;
            self.read(folder, false)
        });
        match read {
            Ok(()) => End::Last(news),
            Err(end) => end,
        }
    }

    fn go_on(&self) -> Result<(), End> {
        match self.source.stopped() {
            true => Err(End::Stopped),
            false => Ok(()),
        }
    }

    fn say(&mut self, news: News) -> Result<(), End> {
        self.go_on()?;
        (self.tell)(news);
        Ok(())
    }

    /// Waits while there is no watch, or one that tells nothing before a scan.
    fn pause(&mut self, until: u64) -> Result<(), End> {
        self.fresh = false;
        while self.source.now() < until {
            if self.source.wait(until) == Waited::Stopped {
                return Err(End::Stopped);
            }
        }
        self.go_on()
    }

    /// Waits until the folder may be read again.
    fn calm(&mut self) -> Result<(), End> {
        let until = self.read_at.map_or(0, |at| at + READ_AGAIN);
        self.pause(until)
    }

    /// Which folder is at the place now.
    fn look(&self) -> Result<Identity, End> {
        let folder = self.source.look(self.place);
        self.go_on()?;
        folder.map_err(|why| self.trouble(why))
    }

    /// Says that another folder is at the place, if it is so.
    fn same(&self, folder: Identity) -> Result<(), End> {
        match self.look()? == folder {
            true => Ok(()),
            false => Err(quiet(Why::Refused)),
        }
    }

    fn trouble(&self, why: Trouble) -> End {
        match why {
            Trouble::Gone => End::Last(News::Gone),
            // Somebody who sees the folder can wait a little for a service that starts again.
            Trouble::NotAnswered if self.folder.is_some() => End::Failed(News::Trouble(why)),
            _ => End::Last(News::Trouble(why)),
        }
    }

    /// Reads the folder and tells all of it. With a watch it also remembers it.
    fn read(&mut self, folder: Identity, live: bool) -> Result<(), End> {
        self.known.clear();
        let source = &*self.source;
        let new = self.folder != Some(folder);
        // What ended it from inside.
        let other = RefCell::new(None);
        let stop = || other.borrow().is_some() || source.stopped();
        let (known, went, tell) = (&mut self.known, &mut self.went, &mut *self.tell);
        let mut told = false;
        let result = source.read(self.place, self.first, &stop, &mut |mut change| {
            if let Change::Names(_) = change {
                // They are of this folder only if it was at the place before and is still there.
                match source.look(self.place) {
                    Ok(now) if now == folder => {}
                    now => {
                        *other.borrow_mut() = Some(now);
                        return;
                    }
                }
                if new && !source.stopped() {
                    tell(News::Folder(folder));
                }
                if source.stopped() {
                    return;
                }
                told = true;
            }
            if live {
                remember(known, went, &mut change);
            }
            if !matches!(&change, Change::Meta(all) if all.is_empty()) {
                tell(News::Change(change));
            }
        });
        if told {
            self.folder = Some(folder);
        }
        self.go_on()?;
        match other.into_inner() {
            Some(Err(why)) => return Err(self.trouble(why)),
            Some(Ok(_)) => return Err(quiet(Why::Refused)),
            None => result.map_err(|why| self.trouble(why))?,
        }
        self.read_at = Some(self.source.now());
        self.missed = false;
        self.fresh = !live;
        Ok(())
    }

    /// Tells what changes, until so much happens at once that the folder has to be read again.
    fn live(&mut self, folder: Identity) -> Result<(), End> {
        const NEVER: u64 = u64::MAX;
        let mut events = Vec::new();
        let now = self.source.now();
        let mut look = if self.went.is_empty() {
            NEVER
        } else {
            now + GATHER
        };
        let mut not_before = 0;
        let mut still_there = now + STILL_THERE;
        loop {
            // First what is due, or an endless stream of events would leave no time for it.
            let now = self.source.now();
            if now >= still_there {
                self.same(folder)?;
                self.failures = 0;
                still_there = self.source.now() + STILL_THERE;
            }
            if now >= look || events.len() >= MANY {
                self.catch_up(folder, std::mem::take(&mut events))?;
                look = NEVER;
                not_before = self.source.now() + LOOK_AGAIN;
            }
            match self.source.wait(look.min(still_there)) {
                Waited::Event(event) => {
                    self.failures = 0;
                    if event.op == OVERFLOW {
                        return Ok(());
                    }
                    events.push(event);
                    if look == NEVER {
                        look = not_before.max(self.source.now() + GATHER);
                    }
                }
                Waited::Time => {}
                Waited::Lost => return Err(quiet(Why::Refused)),
                Waited::Stopped => return Err(End::Stopped),
            }
        }
    }

    /// Looks at everything that the events are about, and tells how it is now.
    ///
    /// Some of them can be older than the names that were read. So an event is believed only in
    /// that something happened to a name, and a rename only if the entry of the old name is the one
    /// that it is about.
    fn catch_up(&mut self, folder: Identity, events: Vec<Event>) -> Result<(), End> {
        let mut names = std::mem::take(&mut self.went);
        let mut changes = Vec::new();
        // Names that something else can have now than what is known.
        let brought: BTreeSet<_> = (events.iter())
            .filter_map(|event| match event.op {
                CREATE => Some(event.name.clone()),
                RENAME => Some(event.to.clone()),
                _ => None,
            })
            .collect();
        let mut renamed = BTreeSet::new();
        let mut ended = BTreeSet::new();
        for Event {
            op,
            object,
            name,
            to,
            ..
        } in events
        {
            let known = self.known.get(&name).map(|known| known.file);
            // Without a number it can be the one that the event is about, and it is if no other
            // had the name.
            let can_be = known.is_some_and(|file| file.is_none_or(|file| file == object));
            let is = can_be && (known != Some(None) || !brought.contains(&name));
            if op == RENAME
                && is
                && let Some(Known { kind, .. }) = self.known.remove(&name)
            {
                let kind = match kind {
                    Kind::Folder | Kind::App => Kind::of_folder(&to),
                    kind => kind,
                };
                let file = Some(object);
                self.known.insert(to.clone(), Known { kind, file });
                ended.remove(&to);
                renamed.insert(to.clone());
                changes.push(Change::Renamed {
                    from: name.clone(),
                    to: to.clone(),
                });
            } else if can_be && matches!(op, REMOVE | RENAME) {
                ended.insert(name.clone());
            }
            if op == RENAME {
                names.insert(to);
            }
            names.insert(name);
        }

        let mut metas = Vec::new();
        let mut unknown = Vec::new();
        for name in names {
            let now = self.source.entry(&name);
            self.go_on()?;
            if now == Err(Trouble::NotAnswered) {
                // One bad file is told. If the service is away, the sizes that are known stay.
                self.same(folder)?;
            }
            if let Some(known) = self.known.get(&name)
                && ended.contains(&name)
                && (known.file.is_none() || now.is_err())
            {
                // The list could not see that this is another one.
                self.known.remove(&name);
                changes.push(Change::Gone(name.clone()));
            }
            let before = self.known.get(&name).map(|known| known.kind);
            let kind = match (&now, before) {
                (Ok((kind, _)), _) => *kind,
                (Err(Trouble::Gone), None) => continue,
                (Err(Trouble::Gone), Some(_)) => {
                    self.known.remove(&name);
                    changes.push(Change::Gone(name));
                    continue;
                }
                (Err(_), Some(kind)) => kind,
                (Err(why), None) => {
                    unknown.push((name, *why));
                    continue;
                }
            };
            // After a rename also if it is known, as this holds whatever the list had before.
            if before != Some(kind) || renamed.contains(&name) {
                changes.push(Change::Added(name.clone(), kind));
            }
            let meta = now.map(|(_, meta)| meta);
            let file = meta.ok().and_then(number);
            self.known.insert(name.clone(), Known { kind, file });
            metas.push((name, meta));
        }
        if !unknown.is_empty() {
            // Of what cannot be opened only the list of names says what it is.
            let kinds = self.kinds(folder)?;
            for (name, why) in unknown {
                if let Some(&kind) = kinds.get(&name) {
                    changes.push(Change::Added(name.clone(), kind));
                    self.known.insert(name.clone(), Known { kind, file: None });
                    metas.push((name, Err(why)));
                }
            }
        }
        if !metas.is_empty() {
            changes.push(Change::Meta(metas));
        }
        for change in changes {
            self.say(News::Change(change))?;
        }
        Ok(())
    }

    /// The names in the folder with their kinds, without asking for more.
    fn kinds(&self, folder: Identity) -> Result<BTreeMap<String, Kind>, End> {
        let kinds = RefCell::new(None);
        let stop = || kinds.borrow().is_some() || self.source.stopped();
        let result = (self.source).read(self.place, &Vec::new, &stop, &mut |change| {
            if let Change::Names(all) = change {
                *kinds.borrow_mut() = Some(all.into_iter().collect());
            }
        });
        self.go_on()?;
        result.map_err(|why| self.trouble(why))?;
        self.same(folder)?;
        Ok(kinds.into_inner().unwrap_or_default())
    }
}

/// Without a watch: a folder that is too large is so the next time too.
fn quiet(why: Why) -> End {
    match why {
        Why::Refused => End::Failed(News::Quiet(why)),
        Why::NotOffered | Why::TooMany => End::Last(News::Quiet(why)),
    }
}

/// The number of a file, if its service gives numbers.
fn number(meta: Meta) -> Option<u64> {
    Some(meta.id).filter(|id| id.service != 0).map(|id| id.file)
}

/// Notes what a reading tells, and takes out what went meanwhile.
fn remember(known: &mut BTreeMap<String, Known>, went: &mut BTreeSet<String>, change: &mut Change) {
    match change {
        Change::Names(all) => known.extend(all.iter().map(|(name, kind)| {
            (
                name.clone(),
                Known {
                    kind: *kind,
                    file: None,
                },
            )
        })),
        Change::Added(name, kind) => {
            known.insert(
                name.clone(),
                Known {
                    kind: *kind,
                    file: None,
                },
            );
        }
        Change::Meta(all) => all.retain(|(name, meta)| {
            if *meta == Err(Trouble::Gone) {
                went.insert(name.clone());
                return false;
            }
            if let (Some(known), Ok(meta)) = (known.get_mut(name), meta) {
                known.file = number(*meta);
            }
            true
        }),
        // A reading does not tell these.
        Change::Gone(_) | Change::Renamed { .. } => {}
    }
}

#[cfg(test)]
mod tests;
