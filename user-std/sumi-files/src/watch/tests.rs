use super::*;
use crate::list::{By, Listing};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    rc::Rc,
};
use sumi_proto::dir::watch::{CHANGE, CREATE, OVERFLOW, REMOVE, RENAME};

/// What the file service holds back for a watch, and how large a folder it watches.
const BACKLOG: usize = 32;
const MOST: usize = 512;
const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long one question takes, and how long a service that hangs is waited for.
const ANSWER: u64 = MS / 100;
const HANGS: u64 = 10 * SECOND;

type Act = Box<dyn FnOnce(&mut World)>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Thing {
    id: u64,
    folder: bool,
    size: u64,
    mtime: u64,
    readable: bool,
    /// Its service gives no numbers.
    unnumbered: bool,
}

impl Thing {
    fn kind(&self, name: &str) -> Kind {
        match self.folder {
            true => Kind::of_folder(name),
            false => Kind::File,
        }
    }

    fn tell(&self, name: &str) -> Result<(Kind, Meta), Trouble> {
        if !self.readable {
            return Err(Trouble::NotAllowed);
        }
        let meta = Meta {
            size: self.size,
            mtime_ns: self.mtime,
            mode: 0o644,
            id: match self.unnumbered {
                true => Identity {
                    service: 0,
                    file: 0,
                },
                false => Identity {
                    service: 9,
                    file: self.id,
                },
            },
        };
        Ok((self.kind(name), meta))
    }
}

/// The watch of a folder, as `kurafsd` has it.
struct Stream {
    folder: u64,
    queue: VecDeque<Event>,
    over: bool,
    /// Whether the overflow was heard, so that nothing more comes before a scan.
    heard: bool,
    revoked: bool,
}

/// A file service with one place that a test looks at, a clock, and what happens when.
#[derive(Default)]
struct World {
    now: u64,
    folders: HashMap<u64, BTreeMap<String, Thing>>,
    /// The folder at the place.
    at: Option<u64>,
    ids: u64,
    watch: Option<Stream>,
    /// What a new watch is answered.
    refuses: Option<Why>,
    /// How many watches are lost right after they were made.
    breaks: usize,
    /// The service has ended, or gives no answer at all, or refuses this user.
    down: bool,
    hangs: bool,
    closed: bool,
    later: Vec<(u64, Act)>,
    /// The act is done just before this question to the service.
    before: Option<(usize, Act)>,
    asked: usize,
    /// The times of all questions and waits, and of all events that were heard.
    asks: Vec<u64>,
    heard: Vec<u64>,
    /// The most entries that a folder had.
    most: usize,
    /// The folder changes so fast that no scan comes to its end.
    busy: bool,
    /// So often another folder comes just before the names are read.
    swaps: usize,
    /// The folder is there, but the disk cannot read its names, or not its entries.
    nameless: bool,
    mute: bool,
    /// Files that are in another folder now, and can come back.
    away: Vec<Thing>,
    /// The folder of the last reading, and how it was after each question since then.
    reading: Option<u64>,
    states: Vec<BTreeMap<String, Thing>>,
    /// How many news there were when nothing was left to tell, and what was in the folder then.
    settled: Vec<(usize, BTreeMap<String, Thing>)>,
    /// Whether anything can happen at any question, and the state of the chance.
    wild: bool,
    chance: u64,
    stopped: bool,
    did: Vec<(u64, Did)>,
    news: Vec<(u64, News)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Did {
    Open,
    Close,
    Scan,
    Wait(u64),
    Names,
    Entry(String),
}

impl World {
    fn new(names: &[&str]) -> Self {
        let mut world = Self::default();
        world.make_folder();
        for name in names {
            world.create(name);
        }
        world
    }

    fn id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }

    /// A new folder at the place, whatever was there.
    fn make_folder(&mut self) {
        let id = self.id();
        self.folders.insert(id, BTreeMap::new());
        self.at = Some(id);
    }

    fn remove_folder(&mut self) {
        if let Some(id) = self.at.take() {
            self.folders.remove(&id);
            if self.watch.as_ref().is_some_and(|w| w.folder == id) {
                self.revoke();
            }
        }
    }

    fn revoke(&mut self) {
        if let Some(watch) = &mut self.watch {
            watch.revoked = true;
        }
    }

    fn here(&mut self) -> &mut BTreeMap<String, Thing> {
        self.folders.get_mut(&self.at.unwrap()).unwrap()
    }

    fn emit(&mut self, op: u8, object: u64, name: &str, to: &str) {
        let many = self.here().len() > MOST;
        let at = self.at;
        let Some(watch) = self.watch.as_mut().filter(|w| Some(w.folder) == at) else {
            return;
        };
        if watch.over || watch.queue.len() >= BACKLOG || many {
            watch.over = true;
            watch.queue.clear();
            return;
        }
        watch.queue.push_back(Event {
            seq: 1,
            op,
            object,
            name: name.into(),
            to: to.into(),
            next: 0,
        });
    }

    fn add(&mut self, name: &str, folder: bool, readable: bool) {
        let id = self.id();
        let thing = Thing {
            id,
            folder,
            size: id,
            mtime: 1,
            readable,
            unnumbered: false,
        };
        self.put(name, thing);
    }

    fn put(&mut self, name: &str, thing: Thing) {
        assert!(self.here().insert(name.into(), thing).is_none());
        self.emit(CREATE, thing.id, name, "");
    }

    fn create(&mut self, name: &str) {
        self.add(name, false, true);
    }

    fn remove(&mut self, name: &str) {
        self.take(name);
    }

    fn take(&mut self, name: &str) -> Thing {
        let thing = self.here().remove(name).unwrap();
        self.emit(REMOVE, thing.id, name, "");
        thing
    }

    /// Something happens in a folder that is in this one. Its parent's watch does not hear of it.
    fn inside(&mut self, name: &str) {
        self.here().get_mut(name).unwrap().mtime += 1;
    }

    fn write(&mut self, name: &str, size: u64) {
        let thing = self.here().get_mut(name).unwrap();
        thing.size = size;
        thing.mtime += 1;
        let id = thing.id;
        self.emit(CHANGE, id, name, "");
    }

    /// Written so often at once that the service cannot hold the events.
    fn burst(&mut self, name: &str, size: u64) {
        (0..=BACKLOG as u64).for_each(|n| self.write(name, size + n));
    }

    fn rename(&mut self, from: &str, to: &str) {
        let thing = self.here().remove(from).unwrap();
        if let Some(old) = self.here().insert(to.into(), thing) {
            self.emit(REMOVE, old.id, to, "");
        }
        self.emit(RENAME, thing.id, from, to);
    }

    fn after(&mut self, time: u64, act: impl FnOnce(&mut World) + 'static) {
        self.later.push((self.now + time, Box::new(act)));
    }

    /// Time goes on, and what is to happen until then happens.
    fn pass(&mut self, until: u64) {
        while let Some(i) = (0..self.later.len())
            .filter(|&i| self.later[i].0 <= until)
            .min_by_key(|&i| self.later[i].0)
        {
            let (time, act) = self.later.remove(i);
            self.now = self.now.max(time);
            act(self);
        }
        self.now = self.now.max(until);
    }

    /// Called at each question and wait: however the service answers, no second has more of them
    /// than this. Counted are the calls of `Source`, and a scan is one of them, although a real one
    /// asks for each entry. With `n` entries and `e` events, as `follow` is written:
    ///
    /// - Good readings are a second apart, so parts of two can be in one second. Each has the names,
    ///   a look at the place, the entries, one scan before it, and what went during it, which is
    ///   asked for twice: `6 n + 10`.
    /// - The waits between tries are 50, 250, 1,000, 1,000 ... ms, and begin anew only after a good
    ///   reading. So there are at most 4 tries, each with 7 questions and 3 waits: `40`.
    /// - An event has at most two names, each asked for twice. If it is alone, 2 questions for the
    ///   kinds and 2 waits come with it: `8 e`. Events can wait a little to be looked at, so those
    ///   of the second before count too.
    /// - The look every five seconds, and waits that end in something else: fewer than `20`.
    fn count_in(&mut self) {
        let there = self.at.and_then(|at| self.folders.get(&at));
        self.most = self.most.max(there.map_or(0, BTreeMap::len));
        self.asks.push(self.now);
        let since = |all: &[u64], ago| {
            let first = all.partition_point(|&at| at + ago <= self.now);
            all.len() - first
        };
        let asks = since(&self.asks, SECOND);
        let limit = 70 + 6 * self.most + 8 * since(&self.heard, 2 * SECOND);
        assert!(asks <= limit, "asked {asks} times in a second: {limit}");
    }

    /// Before each question to the service.
    fn ask(&mut self) -> Result<(), Trouble> {
        self.count_in();
        self.asked += 1;
        self.pass(self.now + if self.hangs { HANGS } else { ANSWER });
        if self.before.as_ref().is_some_and(|b| b.0 == self.asked)
            && let Some((_, act)) = self.before.take()
        {
            act(self);
        }
        while self.wild && self.random(2) == 0 {
            self.anything();
        }
        if let Some(id) = self.reading {
            let state = self.folders.get(&id).cloned();
            self.states.push(state.unwrap_or_default());
        }
        if self.down || self.hangs {
            return Err(Trouble::NotAnswered);
        }
        Ok(())
    }

    fn random(&mut self, below: usize) -> usize {
        let x = &mut self.chance;
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        (*x >> 16) as usize % below
    }

    fn any_name(&mut self) -> String {
        let names = ["n1", "n2", "n3", "n4", "n5", "n6", "n7.app", "n8.app"];
        names[self.random(names.len())].into()
    }

    /// One change by chance, but never of the files whose names begin with `still`.
    fn anything(&mut self) {
        let (name, to) = (self.any_name(), self.any_name());
        let size = self.random(1_000) as u64;
        let (there, taken) = (
            self.here().contains_key(&name),
            self.here().contains_key(&to),
        );
        match self.random(60) {
            0 => {
                self.remove_folder();
                self.make_folder();
                self.create("still 1");
                self.create("still 2");
                self.add("still 3", false, false);
            }
            1..3 => self.revoke(),
            3 if there => self.burst(&name, size),
            4 if there => {
                let thing = self.take(&name);
                self.away.push(thing);
            }
            5..8 if !there => {
                if let Some(thing) = self.away.pop() {
                    self.put(&name, thing);
                }
            }
            8 if there && self.here()[&name].folder => self.inside(&name),
            9..20 if !there => {
                let (folder, readable) = (self.random(3) == 0, self.random(4) != 0);
                self.add(&name, folder, readable);
            }
            20..30 if there => self.remove(&name),
            30..40 if there => self.write(&name, size),
            // Also over another one.
            40.. if there && name != to && (!taken || size > 500) => self.rename(&name, &to),
            _ => {}
        }
    }
}

#[derive(Clone)]
struct Fake(Rc<RefCell<World>>);

impl Fake {
    fn of(world: World) -> Self {
        Self(Rc::new(RefCell::new(world)))
    }

    fn did(&self, did: Did) {
        let mut world = self.0.borrow_mut();
        let now = world.now;
        world.did.push((now, did));
    }

    /// Follows the place for this long.
    fn follow(&self, time: u64) -> Told {
        self.0.borrow_mut().after(time, |w| w.stopped = true);
        let place = Place::root().join("docs").unwrap();
        follow(&mut self.clone(), &place, &Vec::new, &mut |news| {
            let mut world = self.0.borrow_mut();
            assert!(!world.stopped, "told after the stop: {news:?}");
            let now = world.now;
            world.news.push((now, news));
        });
        let world = self.0.borrow();
        assert!(world.watch.is_none(), "the watch was not given back");
        Told(world.news.clone())
    }

    fn count(&self, is: impl Fn(&Did) -> bool) -> usize {
        self.0.borrow().did.iter().filter(|(_, d)| is(d)).count()
    }

    /// When the folder was read.
    fn readings(&self) -> Vec<u64> {
        let world = self.0.borrow();
        let names = world.did.iter().filter(|(_, d)| *d == Did::Names);
        names.map(|&(time, _)| time).collect()
    }

    fn now(&self) -> u64 {
        self.0.borrow().now
    }
}

impl Source for Fake {
    fn open(&mut self, _: &Place) -> Result<(), Why> {
        self.did(Did::Open);
        let mut world = self.0.borrow_mut();
        world.watch = None;
        world.ask().map_err(|_| Why::Refused)?;
        if let Some(why) = world.refuses {
            return Err(why);
        }
        let folder = world.at.ok_or(Why::Refused)?;
        if world.here().len() > MOST {
            return Err(Why::TooMany);
        }
        let revoked = world.breaks > 0;
        world.breaks = world.breaks.saturating_sub(1);
        world.watch = Some(Stream {
            folder,
            queue: VecDeque::new(),
            over: false,
            heard: false,
            revoked,
        });
        Ok(())
    }

    fn scan(&mut self) -> Result<(), Why> {
        self.did(Did::Scan);
        let mut world = self.0.borrow_mut();
        let answer = world.ask();
        let many = world.at.is_some() && world.here().len() > MOST;
        if world.busy {
            let now = world.now + SECOND;
            world.pass(now);
        }
        let busy = world.busy;
        let watch = world.watch.as_mut().expect("a scan without a watch");
        assert!(watch.heard, "a scan for nothing");
        if watch.revoked || many || busy || answer.is_err() {
            world.watch = None;
            return Err(if many { Why::TooMany } else { Why::Refused });
        }
        (watch.over, watch.heard) = (false, false);
        Ok(())
    }

    fn wait(&mut self, until: u64) -> Waited {
        self.did(Did::Wait(until));
        let mut world = self.0.borrow_mut();
        world.count_in();
        loop {
            if world.stopped {
                return Waited::Stopped;
            }
            if let Some(watch) = world.watch.as_mut().filter(|w| !w.heard) {
                if watch.revoked {
                    world.watch = None;
                    return Waited::Lost;
                }
                if watch.over {
                    watch.heard = true;
                    let now = world.now;
                    world.heard.push(now);
                    return Waited::Event(Event::marker(1, OVERFLOW));
                }
                if let Some(event) = watch.queue.pop_front() {
                    let now = world.now + ANSWER;
                    world.pass(now);
                    let now = world.now;
                    world.heard.push(now);
                    return Waited::Event(event);
                }
            }
            if world.now >= until {
                return Waited::Time;
            }
            // Events that were taken are looked at within this time.
            let rest = until - world.now > 200 * MS;
            if let Some(watch) = world.watch.as_ref().filter(|w| rest && !w.heard) {
                let folder = world.folders.get(&watch.folder).cloned();
                let settled = (world.news.len(), folder.unwrap_or_default());
                world.settled.push(settled);
            }
            let next = world.later.iter().map(|l| l.0).min().unwrap_or(until);
            let next = next.min(until).max(world.now);
            world.pass(next);
        }
    }

    fn close(&mut self) {
        self.did(Did::Close);
        self.0.borrow_mut().watch = None;
    }

    fn now(&self) -> u64 {
        self.0.borrow().now
    }

    fn stopped(&self) -> bool {
        self.0.borrow().stopped
    }

    fn look(&self, _: &Place) -> Result<Identity, Trouble> {
        let mut world = self.0.borrow_mut();
        world.ask()?;
        let file = world.at.ok_or(Trouble::Gone)?;
        if world.closed {
            return Err(Trouble::NotAllowed);
        }
        Ok(Identity { service: 9, file })
    }

    fn entry(&self, name: &str) -> Result<(Kind, Meta), Trouble> {
        self.did(Did::Entry(name.into()));
        let mut world = self.0.borrow_mut();
        let folder = world.watch.as_ref().expect("no folder is open").folder;
        world.ask()?;
        if world.mute {
            return Err(Trouble::NotAnswered);
        }
        let all = world.folders.get(&folder).ok_or(Trouble::Gone)?;
        all.get(name).ok_or(Trouble::Gone)?.tell(name)
    }

    /// As `list::read`, with two entries in a piece.
    fn read(
        &self,
        _: &Place,
        first: &dyn Fn() -> Vec<String>,
        stop: &dyn Fn() -> bool,
        tell: &mut dyn FnMut(Change),
    ) -> Result<(), Trouble> {
        self.did(Did::Names);
        let (folder, names) = {
            let mut world = self.0.borrow_mut();
            world.ask()?;
            if world.nameless {
                return Err(Trouble::NotAnswered);
            }
            if world.swaps > 0 {
                world.swaps -= 1;
                world.make_folder();
                world.create("new");
            }
            let folder = world.at.ok_or(Trouble::Gone)?;
            world.reading = Some(folder);
            world.states = vec![world.folders[&folder].clone()];
            let names = world.here().iter().map(|(n, t)| (n.clone(), t.kind(n)));
            (folder, names.collect::<Vec<_>>())
        };
        if stop() {
            return Ok(());
        }
        tell(Change::Names(names.clone()));
        for piece in names.chunks(2) {
            first();
            let mut told = Vec::new();
            for (name, kind) in piece {
                if stop() {
                    return Ok(());
                }
                let answer = {
                    let mut world = self.0.borrow_mut();
                    let mut answer = world.ask();
                    if world.mute {
                        answer = Err(Trouble::NotAnswered);
                    }
                    let all = world.folders.get(&folder);
                    let thing = all.and_then(|all| all.get(name)).ok_or(Trouble::Gone);
                    answer.and(thing.and_then(|t| t.tell(name)))
                };
                if let Ok((now, _)) = answer
                    && now != *kind
                    && !stop()
                {
                    tell(Change::Added(name.clone(), now));
                }
                told.push((name.clone(), answer.map(|(_, meta)| meta)));
            }
            if stop() {
                return Ok(());
            }
            tell(Change::Meta(told));
        }
        Ok(())
    }
}

struct Told(Vec<(u64, News)>);

impl Told {
    /// The list that an app has at the end, begun anew with each folder.
    fn list(&self) -> Listing {
        let mut list = Listing::new();
        for (_, news) in &self.0 {
            apply(&mut list, news);
        }
        list
    }

    /// What was told until this time.
    fn until(&self, time: u64) -> Told {
        let told = self.0.iter().filter(|(at, _)| *at < time);
        Told(told.cloned().collect())
    }

    /// The same list at this time and at the end, as keys can be compared only within one.
    fn before_and_after(&self, time: u64) -> (Listing, Listing) {
        let before = self.until(time);
        let list = before.list();
        let mut after = list.clone();
        for (_, news) in &self.0[before.0.len()..] {
            apply(&mut after, news);
        }
        (list, after)
    }

    fn last(&self) -> &News {
        &self.0.last().unwrap().1
    }

    fn changes(&self) -> Vec<&Change> {
        let changes = self.0.iter().filter_map(|(_, news)| match news {
            News::Change(change) => Some(change),
            _ => None,
        });
        changes.collect()
    }

    fn renames(&self) -> usize {
        let changes = self.changes().into_iter();
        changes
            .filter(|c| matches!(c, Change::Renamed { .. }))
            .count()
    }

    fn folders(&self) -> Vec<u64> {
        let folders = self.0.iter().filter_map(|(_, news)| match news {
            News::Folder(id) => Some(id.file),
            _ => None,
        });
        folders.collect()
    }
}

fn apply(list: &mut Listing, news: &News) {
    match news {
        News::Folder(_) => {
            *list = Listing::new();
            list.order(By::Name, false, true);
        }
        News::Change(change) => list.apply(change.clone()),
        _ => {}
    }
}

fn key(list: &Listing, name: &str) -> Option<u64> {
    let mut rows = (0..list.len()).map(|i| list.at(i));
    rows.find(|e| &*e.name == name).map(|e| e.key)
}

type Row = (Kind, Option<(u64, u64, u64)>);

/// What a true list says about it. The time of a folder can be an old one, as no watch tells when
/// something happens in it.
fn row(name: &str, thing: &Thing) -> Row {
    let time = if thing.folder { 0 } else { thing.mtime };
    let meta = (thing.id, thing.size, time);
    (thing.kind(name), thing.readable.then_some(meta))
}

/// Whether the list says what is in the folder now. After `Quiet` it is as it was in the last
/// reading: each row as at some moment of it.
#[track_caller]
fn is_true(fake: &Fake, told: &Told) {
    let empty = |c: &&Change| matches!(c, Change::Meta(all) if all.is_empty());
    assert!(!told.changes().iter().any(empty), "news that says nothing");
    let list = told.list();
    assert_eq!(list.waiting(), 0, "it waits for a size that never comes");
    let rows = (0..list.len()).map(|i| list.at(i));
    let rows: BTreeMap<_, Row> = rows
        .map(|e| {
            let folder = matches!(e.kind, Kind::Folder | Kind::App);
            let time = |m: Meta| if folder { 0 } else { m.mtime_ns };
            let meta = e.meta.map(|m| (m.id.file, m.size, time(m)));
            (e.name.to_string(), (e.kind, meta))
        })
        .collect();
    let mut world = fake.0.borrow_mut();
    if let News::Quiet(_) = told.last() {
        let states = &world.states;
        for name in rows.keys().chain(states.iter().flat_map(|s| s.keys())) {
            let shown = rows.get(name).copied();
            let was = |state: &BTreeMap<_, _>| state.get(name).map(|t| row(name, t)) == shown;
            assert!(states.iter().any(was), "{name}: {shown:?}, {states:?}");
        }
        return;
    }
    let there = world.here().iter();
    let there: BTreeMap<_, _> = there.map(|(n, t)| (n.clone(), row(n, t))).collect();
    assert_eq!(rows, there);
}

#[test]
fn a_folder_is_told_first_and_then_what_changes() {
    let mut world = World::new(&["a", "b"]);
    world.after(SECOND, |w| w.create("c"));
    world.after(2 * SECOND, |w| w.write("a", 77));
    world.after(3 * SECOND, |w| w.remove("b"));
    let fake = Fake::of(world);
    let told = fake.follow(4 * SECOND);
    assert!(matches!(
        told.0[0].1,
        News::Folder(Identity { file: 1, .. })
    ));
    assert!(matches!(told.0[1].1, News::Change(Change::Names(_))));
    is_true(&fake, &told);
    assert_eq!(fake.readings().len(), 1, "one reading is enough");
    // Each change is there soon.
    for time in (1..=3).map(|s| s * SECOND) {
        assert!(
            told.0
                .iter()
                .any(|(at, _)| (time..time + 50 * MS).contains(at))
        );
    }
}

#[test]
fn a_change_between_watch_and_list_is_not_lost() {
    // At every question, so also between any two, and with each kind of change.
    let acts: [fn(&mut World); 6] = [
        |w| w.create("new"),
        |w| w.remove("b"),
        |w| w.rename("b", "z"),
        |w| w.rename("b", "a"),
        |w| w.write("b", 1_234),
        |w| {
            w.rename("b", "c");
            w.remove("c");
            w.rename("a", "b");
        },
    ];
    for act in acts {
        // Which folder, watch, names, which folder, a, b, c.
        for before in 1..=7 {
            let mut world = World::new(&["a", "b", "c"]);
            world.before = Some((before, Box::new(act)));
            let fake = Fake::of(world);
            let told = fake.follow(3 * SECOND);
            is_true(&fake, &told);
            assert!(fake.0.borrow().before.is_none());
        }
    }
}

#[test]
fn a_size_that_comes_after_a_rename_finds_its_row() {
    // After the names, and before anybody asked for `c`.
    for before in 4..=7 {
        let mut world = World::new(&["a", "b", "c"]);
        world.before = Some((before, Box::new(|w| w.rename("c", "d"))));
        let fake = Fake::of(world);
        let told = fake.follow(3 * SECOND);
        is_true(&fake, &told);
        // It is the same row all the time.
        let first = Told(told.0[..2].to_vec()).list().at(2).name.clone();
        assert_eq!(&*first, "c");
        assert_eq!(told.renames(), 1);
        assert!(!told.changes().iter().any(|c| matches!(c, Change::Gone(_))));
        let mut list = Listing::new();
        for (_, news) in &told.0[1..] {
            apply(&mut list, news);
            assert_eq!(list.len(), 3);
        }
    }
}

#[test]
fn a_rename_is_one_change() {
    let mut world = World::new(&["a", "b", "c"]);
    world.after(SECOND, |w| w.rename("b", "z"));
    let fake = Fake::of(world);
    let told = fake.follow(2 * SECOND);
    is_true(&fake, &told);
    let (before, after) = told.before_and_after(SECOND);
    assert_eq!(key(&before, "b"), key(&after, "z"));
    // The entry and its size follow, for a list that did not know the old name.
    let changes = told.changes();
    let [.., renamed, added, meta] = &changes[..] else {
        panic!("{changes:?}")
    };
    let (from, to) = ("b".to_owned(), "z".to_owned());
    assert_eq!(**renamed, Change::Renamed { from, to });
    assert_eq!(**added, Change::Added("z".into(), Kind::File));
    assert!(matches!(meta, Change::Meta(all) if all.len() == 1 && all[0].0 == "z"));
    assert_eq!(told.renames(), 1);
}

#[test]
fn a_file_that_is_saved_under_another_name_first_keeps_its_row() {
    let mut world = World::new(&["doc"]);
    world.after(SECOND, |w| {
        w.create("doc.part");
        w.write("doc.part", 5);
        w.rename("doc.part", "doc");
    });
    world.after(2 * SECOND, |w| {
        w.create("x.part");
        w.rename("x.part", "x");
    });
    let fake = Fake::of(world);
    let told = fake.follow(3 * SECOND);
    is_true(&fake, &told);
    // The row of the document never went, and the other names were never seen.
    let mut list = Listing::new();
    for (_, news) in &told.0[..] {
        apply(&mut list, news);
        assert!(matches!(news, News::Folder(_)) || key(&list, "doc").is_some());
        assert!(key(&list, "doc.part").is_none() && key(&list, "x.part").is_none());
    }
}

#[test]
fn an_old_rename_does_not_move_another_file() {
    // Before the names are read, `a` becomes `b`, and another file comes that is called `a`.
    for readable in [true, false] {
        let mut world = World::new(&[]);
        world.add("a", false, readable);
        let act = move |w: &mut World| {
            w.rename("a", "b");
            w.add("a", false, readable);
        };
        world.before = Some((3, Box::new(act)));
        let fake = Fake::of(world);
        let told = fake.follow(2 * SECOND);
        is_true(&fake, &told);
        assert_eq!(told.renames(), 0, "{readable}");

        // Or another one gets the name `a`.
        let mut world = World::new(&[]);
        world.add("a", false, readable);
        world.add("c", false, readable);
        let act = |w: &mut World| {
            w.rename("a", "b");
            w.rename("c", "a");
        };
        world.before = Some((3, Box::new(act)));
        let fake = Fake::of(world);
        let told = fake.follow(2 * SECOND);
        is_true(&fake, &told);
        assert_eq!(told.renames(), 0, "{readable}");
    }
}

#[test]
fn two_files_that_change_names_keep_their_rows() {
    let mut world = World::new(&["a", "b"]);
    world.after(SECOND, |w| {
        w.rename("a", "t");
        w.rename("b", "a");
        w.rename("t", "b");
    });
    let fake = Fake::of(world);
    let told = fake.follow(2 * SECOND);
    is_true(&fake, &told);
    let (before, after) = told.before_and_after(SECOND);
    assert_eq!(key(&before, "a"), key(&after, "b"));
    assert_eq!(key(&before, "b"), key(&after, "a"));
}

#[test]
fn another_file_that_cannot_be_read_is_another_row() {
    // Nobody can see this from numbers, if one of the two has none.
    for (first, second) in [(false, false), (true, false), (false, true)] {
        let mut world = World::new(&[]);
        world.add("a", false, first);
        world.after(SECOND, move |w| {
            w.remove("a");
            w.add("a", false, second);
        });
        let fake = Fake::of(world);
        let told = fake.follow(2 * SECOND);
        is_true(&fake, &told);
        let (before, after) = told.before_and_after(SECOND);
        assert_ne!(key(&before, "a"), key(&after, "a"));
    }
}

#[test]
fn what_cannot_be_read_keeps_its_row_too() {
    let mut world = World::new(&["b"]);
    world.add("a", false, false);
    world.after(SECOND, |w| w.write("a", 7));
    world.after(2 * SECOND, |w| w.rename("a", "b"));
    let fake = Fake::of(world);
    let told = fake.follow(3 * SECOND);
    is_true(&fake, &told);
    let (before, after) = told.before_and_after(SECOND);
    assert_eq!(key(&before, "a"), key(&after, "b"));
}

#[test]
fn a_file_that_nobody_could_open_does_not_give_its_key_to_a_saved_one() {
    // It gets another name, and all at once a new file is saved under that.
    let mut world = World::new(&[]);
    world.add("a", false, false);
    world.after(SECOND, |w| {
        w.rename("a", "b");
        w.create("b.part");
        w.rename("b.part", "b");
    });
    let fake = Fake::of(world);
    let told = fake.follow(2 * SECOND);
    is_true(&fake, &told);
    let (before, after) = told.before_and_after(SECOND);
    assert_ne!(key(&before, "a"), key(&after, "b"));
}

#[test]
fn a_file_that_nobody_could_open_does_not_give_its_key_if_events_are_lost() {
    let mut world = World::new(&["busy"]);
    world.add("a", false, false);
    world.after(2 * SECOND, |w| {
        w.remove("a");
        w.create("a");
        w.burst("busy", 1);
    });
    let fake = Fake::of(world);
    let told = fake.follow(4 * SECOND);
    is_true(&fake, &told);
    assert_eq!(fake.count(|d| *d == Did::Scan), 1);
    let (before, after) = told.before_and_after(2 * SECOND);
    assert_ne!(key(&before, "a"), key(&after, "a"));
    assert_eq!(key(&before, "busy"), key(&after, "busy"));
}

#[test]
fn a_file_that_went_before_its_first_answer_does_not_give_its_key_away() {
    let mut world = World::new(&["a"]);
    let act = |w: &mut World| {
        w.remove("a");
        w.after(5 * MS, |w| w.create("a"));
    };
    world.before = Some((5, Box::new(act)));
    let fake = Fake::of(world);
    let told = fake.follow(SECOND);
    is_true(&fake, &told);
    let (before, after) = told.before_and_after(5 * MS);
    assert!(key(&before, "a").is_some());
    assert_ne!(key(&before, "a"), key(&after, "a"));
}

#[test]
fn after_lost_events_a_key_can_stay_on_what_nobody_can_open() {
    // What is left, and what an app sees of it: a row without `Meta`, so without an identity.
    let mut world = World::new(&["a", "busy"]);
    world.after(2 * SECOND, |w| {
        w.remove("a");
        w.add("a", false, false);
        w.burst("busy", 1);
    });
    world.after(5 * SECOND, |w| {
        w.remove("a");
        w.create("a");
    });
    let told = Fake::of(world).follow(6 * SECOND);
    // Keys can be compared only within one list.
    let lost = told.until(5 * SECOND);
    let (first, between) = lost.before_and_after(2 * SECOND);
    assert!(first.at(0).meta.is_some() && between.at(0).meta.is_none());
    assert_eq!(key(&between, "a"), key(&first, "a"));
    let (before, after) = told.before_and_after(2 * SECOND);
    // As soon as there is one again, it has another key.
    assert_ne!(key(&before, "a"), key(&after, "a"));
}

#[test]
fn a_file_that_comes_back_is_there_again() {
    for time in [SECOND, 2 * SECOND] {
        let mut world = World::new(&["a", "b"]);
        world.after(SECOND, |w| {
            let thing = w.take("a");
            w.away.push(thing);
        });
        world.after(time, |w| {
            let thing = w.away.pop().unwrap();
            w.put("c", thing);
        });
        let fake = Fake::of(world);
        let told = fake.follow(3 * SECOND);
        is_true(&fake, &told);
    }
}

#[test]
fn a_change_inside_a_folder_is_seen_with_the_next_reading() {
    // The page says so: nothing tells it to a watch of the folder above.
    let mut world = World::new(&["a"]);
    world.add("sub", true, true);
    world.after(2 * SECOND, |w| w.inside("sub"));
    world.after(4 * SECOND, |w| w.burst("a", 1));
    let told = Fake::of(world).follow(6 * SECOND);
    let time = |told: &Told| told.list().at(0).meta.unwrap().mtime_ns;
    assert_eq!((time(&told.until(4 * SECOND)), time(&told)), (1, 2));
}

#[test]
fn a_rename_keeps_the_row_without_numbers() {
    let mut world = World::new(&["a", "b"]);
    world.here().get_mut("a").unwrap().unnumbered = true;
    world.after(SECOND, |w| w.rename("a", "c"));
    let told = Fake::of(world).follow(2 * SECOND);
    let (before, after) = told.before_and_after(SECOND);
    assert_eq!(key(&before, "a"), key(&after, "c"));
}

#[test]
fn an_entry_that_went_without_an_event_is_not_waited_for() {
    let mut world = World::new(&["a", "b"]);
    let act = |w: &mut World| {
        w.here().remove("b");
    };
    world.before = Some((6, Box::new(act)));
    let fake = Fake::of(world);
    let told = fake.follow(SECOND);
    is_true(&fake, &told);
}

#[test]
fn a_new_entry_that_cannot_be_read_has_its_kind() {
    let mut world = World::new(&["a"]);
    world.after(SECOND, |w| {
        w.add("closed", true, false);
        w.add("secret", false, false);
        w.add("went", false, false);
    });
    let fake = Fake::of(world);
    let told = fake.follow(2 * SECOND);
    is_true(&fake, &told);
    assert_eq!(told.list().at(0).kind, Kind::Folder);
    // The first reading asks 5 questions. Then come three entries, the names and which folder it
    // is, and no sizes with the names.
    assert_eq!(fake.0.borrow().asked, 10);

    // Another folder that comes just then has other kinds.
    for before in 6..=10 {
        let mut world = World::new(&["a"]);
        world.after(SECOND, |w| w.add("new", false, false));
        let act = |w: &mut World| {
            w.make_folder();
            w.add("new", true, false);
        };
        world.before = Some((before, Box::new(act)));
        let fake = Fake::of(world);
        let told = fake.follow(20 * SECOND);
        is_true(&fake, &told);
        let mut folder = 0;
        for (_, news) in &told.0 {
            match news {
                News::Folder(id) => folder = id.file,
                News::Change(Change::Added(_, kind)) => {
                    assert_eq!((folder, *kind), (1, Kind::File), "{before}");
                }
                _ => {}
            }
        }
    }
}

#[test]
fn a_folder_that_is_renamed_to_an_app_is_one() {
    for readable in [true, false] {
        let mut world = World::new(&[]);
        world.add("Notes", true, readable);
        world.after(SECOND, |w| w.rename("Notes", "Notes.app"));
        world.after(2 * SECOND, |w| w.rename("Notes.app", "Old"));
        let fake = Fake::of(world);
        let told = fake.follow(3 * SECOND);
        is_true(&fake, &told);
        let app = told.until(2 * SECOND);
        assert_eq!(app.list().at(0).kind, Kind::App);
        let (before, after) = app.before_and_after(SECOND);
        assert_eq!(key(&before, "Notes"), key(&after, "Notes.app"));
        let (before, after) = told.before_and_after(SECOND);
        assert_eq!(key(&before, "Notes"), key(&after, "Old"));
    }
}

#[test]
fn an_overflow_reads_the_folder_again() {
    let mut world = World::new(&["a", "b"]);
    world.after(2 * SECOND, |w| {
        for n in 0..1_000 {
            w.create(&format!("{n}"));
            w.remove(&format!("{n}"));
        }
        w.create("last");
    });
    // And what comes after it is told as before.
    world.after(4 * SECOND, |w| w.create("after"));
    let fake = Fake::of(world);
    let told = fake.follow(5 * SECOND);
    is_true(&fake, &told);
    assert_eq!(fake.readings().len(), 2);
    assert_eq!(fake.count(|d| *d == Did::Scan), 1);
    // The rows that stayed are the same ones.
    let (before, after) = told.before_and_after(2 * SECOND);
    assert_eq!(key(&before, "b"), key(&after, "b"));
}

#[test]
fn a_change_between_scan_and_list_is_not_lost() {
    // The first reading asks 6 questions. Then come the scan, the names, which folder, a, b.
    for before in 7..=11 {
        let mut world = World::new(&["a", "b"]);
        world.after(2 * SECOND, |w| w.burst("a", 1));
        world.before = Some((before, Box::new(|w| w.rename("b", "c"))));
        let fake = Fake::of(world);
        let told = fake.follow(5 * SECOND);
        is_true(&fake, &told);
        assert!(fake.0.borrow().before.is_none());
    }
}

#[test]
fn a_stream_of_changes_reads_once_a_second() {
    let mut world = World::new(&["a", "b"]);
    for n in 0..5_000 {
        world.after(2 * SECOND + n * MS, move |w| w.burst("a", 40 * n));
    }
    let fake = Fake::of(world);
    let told = fake.follow(9 * SECOND);
    is_true(&fake, &told);
    let readings = fake.readings();
    assert!((5..=7).contains(&readings.len()), "{readings:?}");
    assert!(readings.windows(2).all(|r| r[1] - r[0] >= SECOND));
    // The service is not asked to begin anew more often than that either.
    assert_eq!(fake.count(|d| *d == Did::Scan) + 1, readings.len());
}

#[test]
fn a_file_that_is_being_written_is_looked_at_five_times_a_second() {
    let mut world = World::new(&["a", "b"]);
    for n in 0..5_000 {
        world.after(2 * SECOND + n * MS, move |w| w.write("a", n));
    }
    let fake = Fake::of(world);
    let told = fake.follow(9 * SECOND);
    is_true(&fake, &told);
    assert_eq!(fake.readings().len(), 1);
    let looks = fake.count(|d| *d == Did::Entry("a".into()));
    assert!((20..=30).contains(&looks), "{looks}");

    // Also with some time between the writes, but not enough to be a pause.
    let mut world = World::new(&["a", "b"]);
    for n in 0..100 {
        world.after(2 * SECOND + n * 10 * MS, move |w| w.write("a", n));
    }
    let fake = Fake::of(world);
    let told = fake.follow(4 * SECOND);
    is_true(&fake, &told);
    let looks = fake.count(|d| *d == Did::Entry("a".into()));
    assert!((4..=7).contains(&looks), "{looks}");
}

#[test]
fn a_watch_that_is_lost_again_and_again_reads_once_a_second() {
    let mut world = World::new(&["a", "b"]);
    for n in 0..100 {
        world.after(2 * SECOND + n * 50 * MS, move |w| {
            w.write("a", n);
            w.after(5 * MS, World::revoke);
        });
    }
    let fake = Fake::of(world);
    let told = fake.follow(20 * SECOND);
    is_true(&fake, &told);
    let readings = fake.readings();
    assert!(readings.len() > 3, "{readings:?}");
    assert!(readings.windows(2).all(|r| r[1] - r[0] >= SECOND));
}

#[test]
fn many_changes_do_not_pile_up() {
    // Fast, but slow enough for the service to hold them.
    let mut world = World::new(&["a"]);
    for n in 0..10_000 {
        world.after(2 * SECOND + n * MS / 20, move |w| w.write("a", n));
    }
    let fake = Fake::of(world);
    let told = fake.follow(5 * SECOND);
    is_true(&fake, &told);
    let mut waits = 0;
    for (_, did) in &fake.0.borrow().did {
        match did {
            Did::Wait(_) => waits += 1,
            _ => waits = 0,
        }
        assert!(waits <= 300);
    }
}

#[test]
fn the_last_change_of_a_stream_is_seen() {
    // The stream ends at any time after a reading, and then nothing happens any more.
    for end in [1, 10, 300, 900, 999, 1_000, 1_001, 1_400] {
        let mut world = World::new(&["a", "b"]);
        for n in 0..end {
            world.after(2 * SECOND + n * MS, |w| w.burst("a", 5));
        }
        world.after(2 * SECOND + end * MS, |w| w.write("a", 4_321));
        let fake = Fake::of(world);
        let told = fake.follow(6 * SECOND);
        is_true(&fake, &told);
    }
}

#[test]
fn a_stop_is_heard_while_it_waits() {
    // In the quiet.
    let quiet = Fake::of(World::new(&["a"]));
    quiet.follow(3 * SECOND);
    assert_eq!(quiet.now(), 3 * SECOND);
    // While a reading is due.
    let mut world = World::new(&["a"]);
    world.after(SECOND / 2, |w| w.burst("a", 1));
    let due = Fake::of(world);
    due.follow(SECOND * 3 / 4);
    assert_eq!((due.now(), due.readings().len()), (SECOND * 3 / 4, 1));
    // Between two tries.
    let mut world = World::new(&["a"]);
    world.refuses = Some(Why::Refused);
    let tries = Fake::of(world);
    let told = tries.follow(SECOND);
    assert_eq!(tries.now(), SECOND);
    assert!(!matches!(told.last(), News::Quiet(_)));
}

#[test]
fn a_stop_at_any_moment_is_the_end() {
    let world = || {
        let mut world = World::new(&["a", "b"]);
        world.after(2 * SECOND, |w| {
            w.rename("a", "c");
            w.create("d");
            w.add("e", false, false);
            w.write("b", 9);
        });
        world.after(3 * SECOND, |w| w.burst("b", 1));
        world.after(5 * SECOND, World::revoke);
        world
    };
    let all = Fake::of(world());
    all.follow(8 * SECOND);
    let all = all.0.borrow().asked;
    assert!(all > 25, "{all}");
    for before in 1..=all {
        let mut world = world();
        world.before = Some((before, Box::new(|w| w.stopped = true)));
        let fake = Fake::of(world);
        // `Fake::follow` checks that nothing is told after it.
        fake.follow(20 * SECOND);
        assert_eq!(fake.0.borrow().asked, before, "it asked on after the stop");
    }
    // Also if the person leaves while something is told.
    let all = Fake::of(world()).follow(8 * SECOND).0.len();
    for last in 1..=all {
        let fake = Fake::of(world());
        fake.0.borrow_mut().after(20 * SECOND, |w| w.stopped = true);
        let mut told = 0;
        follow(&mut fake.clone(), &Place::root(), &Vec::new, &mut |_| {
            told += 1;
            assert!(told <= last);
            fake.0.borrow_mut().stopped |= told == last;
        });
        assert_eq!(told, last);
    }
    // If it is stopped before it begins, nobody is asked anything.
    let mut world = World::new(&["a"]);
    world.stopped = true;
    let fake = Fake::of(world);
    assert!(fake.follow(SECOND).0.is_empty());
    assert_eq!(fake.0.borrow().asked, 0);
}

#[test]
fn a_folder_of_513_files_is_quiet_and_says_so() {
    let names: Vec<_> = (0..513).map(|n| format!("{n}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let mut world = World::new(&names);
    // One goes while the sizes are read, and is not waited for.
    world.before = Some((300, Box::new(|w| w.remove("99"))));
    let fake = Fake::of(world);
    let told = fake.follow(60 * SECOND);
    is_true(&fake, &told);
    assert_eq!(*told.last(), News::Quiet(Why::TooMany));
    // It would be the same the next time, so there is none.
    assert_eq!(fake.count(|d| *d == Did::Open), 1);
    assert_eq!(fake.readings().len(), 1);

    // 512 are followed, until there is one more.
    let mut world = World::new(&names[..512]);
    world.after(3 * SECOND, |w| w.create("one more"));
    let fake = Fake::of(world);
    let told = fake.follow(60 * SECOND);
    is_true(&fake, &told);
    assert_eq!(*told.last(), News::Quiet(Why::TooMany));
    assert!(told.0.last().unwrap().0 > 3 * SECOND);
}

#[test]
fn a_service_without_watches_is_read_once() {
    for why in [Why::NotOffered, Why::TooMany] {
        let mut world = World::new(&["a", "b"]);
        world.refuses = Some(why);
        let fake = Fake::of(world);
        let told = fake.follow(60 * SECOND);
        is_true(&fake, &told);
        assert_eq!(*told.last(), News::Quiet(why));
        assert_eq!(fake.readings().len(), 1);
        assert!(fake.now() < SECOND);
    }
}

#[test]
fn a_removed_folder_is_gone_and_not_refused() {
    let mut world = World::new(&["a"]);
    world.after(2 * SECOND, |w| {
        w.remove("a");
        w.remove_folder();
    });
    let fake = Fake::of(world);
    let told = fake.follow(60 * SECOND);
    assert_eq!(*told.last(), News::Gone);
    assert!(fake.now() < 2 * SECOND + 200 * MS);
    // At any moment.
    for before in 1..=6 {
        let mut world = World::new(&["a", "b"]);
        world.before = Some((before, Box::new(World::remove_folder)));
        let told = Fake::of(world).follow(60 * SECOND);
        assert_eq!(*told.last(), News::Gone, "{before}");
    }
    // Also if it was never there.
    let mut world = World::new(&[]);
    world.at = None;
    assert_eq!(Fake::of(world).follow(SECOND).0, [(ANSWER, News::Gone)]);
}

#[test]
fn a_moved_folder_is_gone_although_its_watch_is_good() {
    for busy in [false, true] {
        let mut world = World::new(&["a"]);
        world.after(2 * SECOND, |w| w.at = None);
        // Also if there is no quiet moment.
        for n in 0..6_000 * u64::from(busy) {
            world.after(2 * SECOND + n * 5 * MS, |w| {
                let mut event = Event::marker(1, CHANGE);
                (event.object, event.name) = (2, "a".into());
                if let Some(watch) = &mut w.watch {
                    watch.queue.push_back(event);
                }
            });
        }
        let fake = Fake::of(world);
        let told = fake.follow(60 * SECOND);
        assert_eq!(*told.last(), News::Gone);
        assert!(fake.now() < 8 * SECOND, "{busy}");
    }
}

#[test]
fn another_folder_at_the_place_is_told_as_another_one() {
    // The first was removed, which its watch tells, or moved away, which only a look does.
    for moved in [false, true] {
        let mut world = World::new(&["a", "same"]);
        world.after(2 * SECOND, move |w| {
            if !moved {
                w.remove_folder();
            }
            w.make_folder();
            w.create("same");
            w.create("b");
        });
        world.after(20 * SECOND, |w| w.create("c"));
        let fake = Fake::of(world);
        let told = fake.follow(30 * SECOND);
        is_true(&fake, &told);
        assert_eq!(told.folders().len(), 2);
        assert_ne!(told.folders()[0], told.folders()[1]);
        assert_eq!(told.until(9 * SECOND).folders().len(), 2);
    }
}

#[test]
fn what_is_told_after_a_folder_is_about_that_one() {
    // Another one comes between any two questions of the beginning.
    for before in 1..=6 {
        let mut world = World::new(&["old", "older"]);
        let act = |w: &mut World| {
            w.make_folder();
            w.create("new");
        };
        world.before = Some((before, Box::new(act)));
        let fake = Fake::of(world);
        let told = fake.follow(20 * SECOND);
        is_true(&fake, &told);
        let mut folder = 0;
        for (_, news) in &told.0 {
            match news {
                News::Folder(id) => folder = id.file,
                News::Change(Change::Names(names)) => {
                    assert_eq!(folder == 1, names[0].0 == "old", "{before}: {:?}", told.0);
                }
                _ => {}
            }
        }
    }
}

#[test]
fn a_service_that_starts_again_is_followed_again() {
    let mut world = World::new(&["a"]);
    world.after(2 * SECOND, |w| {
        w.down = true;
        w.revoke();
    });
    world.after(2 * SECOND + 200 * MS, |w| {
        w.down = false;
        // What happened while nobody watched.
        w.create("b");
        w.write("a", 6);
    });
    world.after(6 * SECOND, |w| w.create("c"));
    let fake = Fake::of(world);
    let told = fake.follow(8 * SECOND);
    is_true(&fake, &told);
    assert_eq!(told.folders().len(), 1, "it is the same folder");
    assert_eq!(fake.readings().len(), 2);
}

#[test]
fn a_service_that_stays_away_is_no_answer() {
    let mut world = World::new(&["a"]);
    world.after(2 * SECOND, |w| {
        w.down = true;
        w.revoke();
    });
    let fake = Fake::of(world);
    let told = fake.follow(60 * SECOND);
    assert_eq!(*told.last(), News::Trouble(Trouble::NotAnswered));
    assert!(fake.now() < 5 * SECOND);
    // Nobody waits longer for a folder that was never shown.
    let mut world = World::new(&["a"]);
    world.down = true;
    let told = Fake::of(world).follow(60 * SECOND);
    assert_eq!(told.0, [(ANSWER, News::Trouble(Trouble::NotAnswered))]);
}

#[test]
fn a_service_that_hangs_is_not_asked_for_each_entry() {
    let mut world = World::new(&[]);
    (0..30).for_each(|n| world.create(&format!("{n:02}")));
    world.after(2 * SECOND, |w| {
        (0..30).for_each(|n| w.write(&format!("{n:02}"), 5));
        w.hangs = true;
    });
    let fake = Fake::of(world);
    let told = fake.follow(600 * SECOND);
    // The sizes that were known stay until then.
    assert_eq!(*told.last(), News::Trouble(Trouble::NotAnswered));
    let list = told.list();
    assert!((0..30).all(|row| list.at(row).meta.is_some()));
    assert!(fake.now() < 70 * SECOND, "{}", fake.now() / SECOND);
}

#[test]
fn a_folder_that_was_closed_to_the_user_says_so() {
    let mut world = World::new(&["a"]);
    world.after(2 * SECOND, |w| {
        w.closed = true;
        w.revoke();
    });
    let told = Fake::of(world).follow(60 * SECOND);
    assert_eq!(*told.last(), News::Trouble(Trouble::NotAllowed));
    assert_eq!(told.0.len(), 4, "folder, names, sizes and this");
}

#[test]
fn three_failures_end_in_quiet_and_not_in_a_loop() {
    // There is no watch at all: only the watch is tried, and then the folder is read once more.
    let mut world = World::new(&["a"]);
    world.refuses = Some(Why::Refused);
    let fake = Fake::of(world);
    let told = fake.follow(600 * SECOND);
    is_true(&fake, &told);
    assert_eq!(*told.last(), News::Quiet(Why::Refused));
    assert_eq!(fake.count(|d| *d == Did::Open), 4);
    assert_eq!(fake.readings().len(), 2);
    assert!((SECOND..4 * SECOND).contains(&fake.now()));

    // Or each is lost as soon as it is there.
    let mut world = World::new(&["a"]);
    world.breaks = usize::MAX;
    let fake = Fake::of(world);
    let told = fake.follow(600 * SECOND);
    is_true(&fake, &told);
    assert_eq!(*told.last(), News::Quiet(Why::Refused));
    assert_eq!(fake.count(|d| *d == Did::Open), 4);
}

#[test]
fn a_watch_that_was_lost_is_quiet_only_after_a_last_reading() {
    let mut world = World::new(&["a"]);
    world.after(2 * SECOND, |w| {
        w.refuses = Some(Why::Refused);
        w.revoke();
        w.create("missed");
    });
    let fake = Fake::of(world);
    let told = fake.follow(60 * SECOND);
    is_true(&fake, &told);
    assert_eq!(*told.last(), News::Quiet(Why::Refused));
    assert_eq!(fake.readings().len(), 3);
}

#[test]
fn quiet_comes_only_after_what_happened_before_it() {
    // While the watch is tried, a file is made. In the end there is no watch, or one that would
    // help only a smaller folder.
    for why in [Why::Refused, Why::TooMany] {
        let mut world = World::new(&["a"]);
        world.refuses = Some(Why::Refused);
        world.after(SECOND / 2, move |w| {
            w.create("made");
            w.write("a", 9);
            w.refuses = Some(why);
        });
        let fake = Fake::of(world);
        let told = fake.follow(60 * SECOND);
        is_true(&fake, &told);
        assert_eq!(*told.last(), News::Quiet(why));
        assert_eq!(told.list().len(), 2);
    }
}

#[test]
fn quiet_does_not_leave_an_entry_that_went() {
    // Each watch is lost at once, and in each reading one entry goes before it is asked for.
    for before in 1..60 {
        let mut world = World::new(&["a", "b", "c"]);
        world.breaks = usize::MAX;
        world.before = Some((before, Box::new(|w| w.remove("c"))));
        let fake = Fake::of(world);
        let told = fake.follow(60 * SECOND);
        is_true(&fake, &told);
        assert_eq!(*told.last(), News::Quiet(Why::Refused));
        // The last reading is not a reason to read more often.
        assert!(fake.readings().windows(2).all(|r| r[1] - r[0] >= SECOND));
    }
}

#[test]
fn a_folder_that_was_read_just_now_is_not_read_again_for_quiet() {
    // Three watches are lost, each after its reading, and then there is none.
    let mut world = World::new(&["a"]);
    world.breaks = 3;
    world.after(2 * SECOND + SECOND / 2, |w| w.refuses = Some(Why::Refused));
    let fake = Fake::of(world);
    let told = fake.follow(60 * SECOND);
    is_true(&fake, &told);
    assert_eq!(*told.last(), News::Quiet(Why::Refused));
    assert_eq!(fake.count(|d| *d == Did::Open), 4);
    assert_eq!(fake.readings().len(), 4);
}

#[test]
fn a_folder_that_goes_while_the_watch_is_tried_is_gone() {
    let world = || {
        let mut world = World::new(&["a"]);
        world.refuses = Some(Why::Refused);
        world
    };
    let all = Fake::of(world());
    all.follow(60 * SECOND);
    let all = all.0.borrow().asked;
    // The last question is about the entry, when the folder was found and read.
    for before in 1..all {
        let mut world = world();
        world.before = Some((before, Box::new(World::remove_folder)));
        let told = Fake::of(world).follow(60 * SECOND);
        assert_eq!(*told.last(), News::Gone, "{before}");
    }
}

#[test]
fn a_folder_that_is_replaced_again_and_again_is_read_in_the_end() {
    // It answers each time, so it is never said that it did not.
    for swaps in 1..10 {
        let mut world = World::new(&["a"]);
        world.swaps = swaps;
        let fake = Fake::of(world);
        let told = fake.follow(60 * SECOND);
        is_true(&fake, &told);
        let fine = matches!(told.last(), News::Change(_) | News::Quiet(Why::Refused));
        assert!(fine, "{swaps}: {:?}", told.last());
    }
}

#[test]
fn a_folder_whose_names_cannot_be_read_ends_in_trouble() {
    // There is no watch. After the first reading the folder is there, but not its names.
    let mut world = World::new(&["a"]);
    world.refuses = Some(Why::Refused);
    world.after(SECOND / 2, |w| w.nameless = true);
    let fake = Fake::of(world);
    let told = fake.follow(60 * SECOND);
    assert_eq!(*told.last(), News::Trouble(Trouble::NotAnswered));
    let asked = fake.0.borrow().asked;
    assert!(asked <= 15, "{asked}");
}

#[test]
fn a_folder_that_is_replaced_in_every_reading_is_asked_for_slowly() {
    for refuses in [None, Some(Why::Refused)] {
        let mut world = World::new(&["a"]);
        world.swaps = usize::MAX;
        world.refuses = refuses;
        let fake = Fake::of(world);
        fake.follow(10 * SECOND);
        let asked = fake.0.borrow().asked;
        assert!((20..100).contains(&asked), "{asked}");
    }
}

#[test]
fn whatever_the_service_answers_it_is_not_asked_without_a_pause() {
    // `World::count_in` is what looks. Here the service fails in all ways at once, and each stays
    // for a while, as a loop needs.
    let mut ends = BTreeSet::new();
    for seed in 1..=4_000 {
        let mut world = World::new(&["still 1", "still 2", "n1", "n2"]);
        world.add("n3", false, false);
        world.chance = 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed);
        let mut time = 0;
        for _ in 0..12 {
            world.after(time, |w| {
                let whys = [Why::Refused, Why::Refused, Why::TooMany, Why::NotOffered];
                let why = whys[w.random(4)];
                w.refuses = (w.random(3) == 0).then_some(why);
                w.breaks = [0, 0, usize::MAX][w.random(3)];
                w.swaps = [0, 0, 0, usize::MAX][w.random(4)];
                w.busy = w.random(3) == 0;
                w.nameless = w.random(4) == 0;
                w.mute = w.random(4) == 0;
                w.down = w.random(12) == 0;
                w.hangs = w.random(24) == 0;
                w.wild = w.random(12) == 0;
                (0..w.random(6)).for_each(|_| w.anything());
            });
            time += world.random(3_000) as u64 * MS;
        }
        world.after(time, |w| w.wild = false);
        let told = Fake::of(world).follow(40 * SECOND);
        if let Some((_, news)) = told.0.last() {
            ends.insert(match news {
                News::Quiet(Why::Refused) => "refused",
                News::Quiet(_) => "quiet",
                News::Trouble(_) => "trouble",
                _ => "live",
            });
        }
    }
    assert_eq!(ends.len(), 4, "{ends:?}");
}

#[test]
fn a_stop_is_heard_before_the_last_reading() {
    let mut world = World::new(&["a"]);
    world.refuses = Some(Why::Refused);
    let fake = Fake::of(world);
    // The tries end after 2.25 s, and the last reading waits for nothing more.
    let end = fake.follow(60 * SECOND).0.last().unwrap().0;
    for time in [end - MS, end - ANSWER, end - 3 * ANSWER] {
        let mut world = World::new(&["a"]);
        world.refuses = Some(Why::Refused);
        let told = Fake::of(world).follow(time);
        assert!(!matches!(told.last(), News::Quiet(_)));
    }
}

#[test]
fn a_folder_that_is_too_busy_for_a_scan_is_still_read() {
    let mut world = World::new(&["a", "b"]);
    world.busy = true;
    for n in 0..200 {
        world.after(2 * SECOND + n * 50 * MS, move |w| w.burst("a", n));
    }
    world.after(13 * SECOND, |w| w.create("c"));
    let fake = Fake::of(world);
    let told = fake.follow(14 * SECOND);
    is_true(&fake, &told);
    let readings = fake.readings();
    assert!(readings.len() > 4);
    assert!(readings.windows(2).all(|r| r[1] - r[0] >= SECOND));
    assert!(!matches!(told.last(), News::Quiet(_)));
}

#[test]
fn without_a_watch_another_folder_is_still_read() {
    // Also after a look or an answer that failed, and not the watch itself.
    let acts: [fn(&mut World); 2] = [
        |w| {
            w.make_folder();
            w.create("other");
        },
        |w| {
            w.hangs = true;
            w.after(HANGS + 4 * SECOND, |w| {
                w.hangs = false;
                w.create("missed");
            });
        },
    ];
    for act in acts {
        let mut world = World::new(&["a"]);
        world.after(2 * SECOND, move |w| {
            w.refuses = Some(Why::Refused);
            act(w);
        });
        let fake = Fake::of(world);
        let told = fake.follow(600 * SECOND);
        is_true(&fake, &told);
        assert_eq!(*told.last(), News::Quiet(Why::Refused));
    }
}

#[test]
fn failures_far_apart_are_not_added_up() {
    // The watch was good for some time between two failures, or told something.
    for (every, writes) in [(10, false), (3, true)] {
        let mut world = World::new(&["a"]);
        for n in 1..=10 {
            world.after(every * n * SECOND, World::revoke);
            if writes {
                world.after((every * n - 1) * SECOND, move |w| w.write("a", n));
            }
        }
        let fake = Fake::of(world);
        let told = fake.follow((every * 10 + 2) * SECOND);
        is_true(&fake, &told);
        assert!(!matches!(told.last(), News::Quiet(_)));
        assert_eq!(fake.count(|d| *d == Did::Open), 11);
    }
}

#[test]
fn leaving_a_folder_gives_its_watch_back() {
    // `Fake::follow` checks after each folder that its watch is gone.
    let fake = Fake::of(World::new(&["a"]));
    for _ in 0..9 {
        let mut world = fake.0.borrow_mut();
        world.stopped = false;
        world.make_folder();
        drop(world);
        fake.follow(SECOND);
    }
    let opens = fake.count(|d| *d == Did::Open);
    assert_eq!((opens, fake.count(|d| *d == Did::Close)), (9, 9));
}

#[test]
fn a_new_file_does_not_throw_the_order_back() {
    let mut world = World::new(&["a", "b", "c"]);
    world.write("a", 30);
    world.write("b", 20);
    world.write("c", 10);
    world.after(2 * SECOND, |w| {
        w.create("d");
        w.write("d", 25);
    });
    let told = Fake::of(world).follow(3 * SECOND);
    let mut list = Listing::new();
    list.order(By::Size, false, false);
    let mut orders = Vec::new();
    for change in told.changes() {
        list.apply(change.clone());
        orders.push(
            (0..list.len())
                .map(|i| &*list.at(i).name)
                .collect::<String>(),
        );
    }
    orders.dedup();
    assert_eq!(orders, ["abc", "cba", "cbad", "cbda"]);
}

#[test]
fn the_rows_on_screen_are_asked_for() {
    let mut world = World::new(&["a", "b", "c"]);
    world.refuses = Some(Why::NotOffered);
    let asked = Cell::new(0);
    let first = || {
        asked.set(asked.get() + 1);
        Vec::new()
    };
    follow(&mut Fake::of(world), &Place::root(), &first, &mut |_| {});
    assert_eq!(asked.get(), 2, "once for each piece");
}

/// The files that nothing happens to are always there, with the same key and size. When nothing is
/// left to tell, the list has the names that are there. And a key that has an identity never stood
/// for another file.
fn holds_all_the_time(fake: &Fake, told: &Told, seed: u64) {
    let world = fake.0.borrow();
    let mut settled = world.settled.iter().peekable();
    let mut list = Listing::new();
    let mut stood: HashMap<u64, u64> = HashMap::new();
    let mut still = [None; 3];
    for (n, (_, news)) in told.0.iter().enumerate() {
        apply(&mut list, news);
        if matches!(news, News::Folder(_)) {
            still = [None; 3];
            continue;
        }
        for (n, before) in still.iter_mut().enumerate() {
            let key = key(&list, &format!("still {}", n + 1));
            assert!(key.is_some(), "seed {seed}");
            let sized = list.find(key.unwrap()).unwrap().meta.is_some();
            let (first, had) = *before.get_or_insert((key, sized));
            assert_eq!(first, key, "seed {seed}");
            assert!(sized || !had, "seed {seed}");
            *before = Some((key, sized));
        }
        let entries: Vec<_> = (0..list.len()).map(|row| list.at(row)).collect();
        for entry in &entries {
            if let Some(meta) = entry.meta {
                let file = *stood.entry(entry.key).or_insert(meta.id.file);
                assert_eq!(file, meta.id.file, "seed {seed}: {}", entry.name);
            }
        }
        while let Some((_, there)) = settled.next_if(|(told, _)| *told == n + 1) {
            let names: BTreeSet<_> = entries.iter().map(|e| &*e.name).collect();
            assert!(names.into_iter().eq(there.keys()), "seed {seed}");
            for entry in &entries {
                stood.insert(entry.key, there[&*entry.name].id);
            }
        }
    }
}

#[test]
fn whatever_happens_the_list_is_true_in_the_end() {
    let (mut renames, mut quiet, mut again) = (0, 0, 0);
    for seed in 1..=6_000 {
        let mut world = World::new(&["still 1", "still 2", "n1", "n2"]);
        world.add("still 3", false, false);
        world.add("n3", false, false);
        world.add("n7.app", true, true);
        world.chance = 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed);
        world.busy = world.random(4) == 0;
        // Something happens at some questions of the beginning, and at some moments later.
        world.wild = true;
        let end = world.random(40) as u64 * ANSWER;
        world.after(end, |w| w.wild = false);
        for _ in 0..world.random(20) {
            let time = world.random(4_000) as u64 * MS;
            let many = world.random(8);
            world.after(time, move |w| (0..=many).for_each(|_| w.anything()));
        }
        // Sometimes there are no more watches from some moment on.
        if world.random(8) == 0 {
            let time = world.random(4_000) as u64 * MS;
            world.after(time, |w| {
                w.refuses = Some(Why::Refused);
                w.revoke();
            });
        }
        let fake = Fake::of(world);
        let told = fake.follow(30 * SECOND);
        is_true(&fake, &told);
        holds_all_the_time(&fake, &told, seed);
        quiet += usize::from(matches!(told.last(), News::Quiet(_)));
        renames += told.renames();
        again += fake.count(|d| *d == Did::Scan);
    }
    // All of it was tried.
    assert!(
        renames > 1_000 && again > 500 && quiet > 500,
        "{renames} {again} {quiet}"
    );
}
