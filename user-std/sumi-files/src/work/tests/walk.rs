//! Any requests on any folders, while another program changes them, services lose their last changes
//! and answers are lost. It looks for a text that is lost, for one that is only in the Trash though
//! nobody said so, and for a copy that is not whole. It asks the disk for that, and a record of its
//! own, and nothing that the code under test keeps.
use super::*;
use crate::{
    disk::memory::{APPS, HOME, TMP},
    work::trash::TrashId,
};

/// Numbers that look random and are the same in each run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % end
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }
}

/// The texts that must be somewhere: those that no other program destroyed.
#[derive(Default)]
struct Texts {
    next: usize,
    /// They were safe on their disks when the request began.
    old: BTreeSet<String>,
    /// They were written since, and a service can lose them.
    new: BTreeSet<String>,
    /// The things of which a person said that they may go: into the Trash, or for good. Without an
    /// identity it is whatever has this place.
    chosen: Vec<(Place, Option<Identity>)>,
    /// The texts that were in them at any time.
    given: BTreeSet<String>,
    /// Where each text was outside of the Trash since the walk began.
    places: BTreeMap<String, BTreeSet<String>>,
    /// The step before gave something its new name.
    named: bool,
    /// It made a copy of a file on this volume.
    copied: Option<&'static str>,
}

impl Texts {
    fn another(&mut self, dice: &mut Dice) -> String {
        self.next += 1;
        let text = format!("<{}>", self.next) + &"-".repeat(dice.below(9));
        self.write(&text);
        text
    }

    fn write(&mut self, text: &str) {
        self.new.insert(text.to_owned());
    }

    fn choose(&mut self, disk: &Memory, at: Place, id: Option<Identity>) {
        self.chosen.push((at, id));
        self.look(disk);
    }

    /// Remembers where everything is now.
    fn look(&mut self, disk: &Memory) {
        let all = disk.all();
        for (path, text) in all.iter().filter(|(path, _)| is_text(path)) {
            if !path.starts_with(TRASH) {
                let places = self.places.entry(text.clone()).or_default();
                places.insert(path.clone());
            }
        }
        for (at, id) in &self.chosen {
            let now = disk.meta(at.as_str()).map(|(_, meta)| meta.id);
            if now.is_none() || id.is_some_and(|id| now != Some(id)) {
                continue;
            }
            let inside = all
                .iter()
                .filter(|(path, _)| is_text(path) && at.holds(&place(path)));
            self.given.extend(inside.map(|(_, text)| text.clone()));
        }
    }

    fn has(&self, text: &str) -> bool {
        self.old.contains(text) || self.new.contains(text)
    }

    fn destroy(&mut self, text: &str) {
        self.old.remove(text);
        self.new.remove(text);
    }
}

/// Whether this is a file that somebody wrote and that has a real name.
fn is_text(path: &str) -> bool {
    !path.ends_with('/') && !is_part(path) && !is_record(path)
}

const NAMES: [&str; 7] = ["a", "b", "c", "d.txt", "a (2)", "e.app", ".hidden"];

fn folders(disk: &Memory) -> Vec<String> {
    let all = disk.all().into_keys();
    let visible = all.filter(|path| !is_part(path) && !path.contains("/.trash"));
    let folder = |path: String| Some(path.strip_suffix('/')?.to_owned());
    visible.filter_map(folder).collect()
}

fn files(disk: &Memory) -> Vec<String> {
    let all = disk.all().into_keys();
    all.filter(|path| !path.ends_with('/') && !is_part(path))
        .collect()
}

fn held_or_none(disk: &Memory) -> Vec<Trashed> {
    list(disk, &never()).unwrap_or_default().items
}

/// One thing that another program does. What it destroys itself is not looked for afterwards.
fn meddle(disk: &Memory, dice: &mut Dice, texts: &mut Texts) {
    texts.look(disk);
    let folders = folders(disk);
    let mut files = files(disk);
    // Nobody works in the Trash.
    files.retain(|path| !path.starts_with(TRASH));
    match dice.below(14) {
        // The person has another window of Files, and that is the only one who works in the Trash.
        12 if !files.is_empty() => {
            let path = dice.of(&files);
            texts.given.insert(disk.text(&path).unwrap());
            disk.alone(|disk| quietly(disk, to_trash(disk, &[&path])));
        }
        13 => {
            for text in below(disk, TRASH).into_values() {
                texts.destroy(&text);
            }
            disk.alone(|disk| {
                let items = held_or_none(disk).iter().map(Trashed::item).collect();
                quietly(disk, Request::DeleteTrashed { items })
            });
        }
        0..4 => {
            let path = format!("{}/{}", dice.of(&folders), dice.of(&NAMES));
            if disk.meta(&path).is_none() {
                disk.put(&path, &texts.another(dice));
            }
        }
        4..8 if !files.is_empty() => {
            let path = dice.of(&files);
            let old = disk.text(&path).unwrap();
            texts.destroy(&old);
            let mut text = texts.another(dice);
            // The same file with another text, or another file.
            if dice.one_in(2) {
                disk.take(&path);
            } else if disk.slow.get() && text.len() <= old.len() {
                // A file with the same length and the same time looks the same to everybody.
                texts.destroy(&text);
                text += &"+".repeat(old.len() + 1 - text.len());
                texts.write(&text);
            }
            disk.put(&path, &text);
        }
        8 | 9 if !files.is_empty() => {
            let path = dice.of(&files);
            texts.destroy(&disk.text(&path).unwrap());
            disk.take(&path);
        }
        _ => {
            let from = dice.of(&[folders, files].concat());
            let (above, _) = from.rsplit_once('/').unwrap();
            let to = format!("{above}/{}", dice.of(&NAMES));
            if ![HOME, APPS, TMP].contains(&&*from) && disk.meta(&to).is_none() {
                disk.rename(&from, &to);
            }
        }
    }
    texts.look(disk);
}

/// Some of what is in the Trash, or all.
fn some_held(disk: &Memory, dice: &mut Dice) -> Vec<InTrash> {
    let mut all = held_or_none(disk);
    if dice.one_in(2) {
        all.retain(|_| dice.one_in(2));
    }
    all.iter().map(Trashed::item).collect()
}

fn request(disk: &Memory, dice: &mut Dice, texts: &mut Texts, steps: &[Step]) -> Request {
    match dice.below(16) {
        0 | 1 if !held_or_none(disk).is_empty() => {
            let items = some_held(disk, dice);
            return Request::PutBack { items };
        }
        2 if !held_or_none(disk).is_empty() => {
            let items = some_held(disk, dice);
            return Request::DeleteTrashed { items };
        }
        3..6 if !steps.is_empty() => {
            // Mostly the last one, as a person would.
            let step = match dice.one_in(4) {
                true => dice.of(steps),
                false => steps.last().unwrap().clone(),
            };
            return Request::Undo { step };
        }
        _ => {}
    }
    let folders = folders(disk);
    // Things of one folder, as in a window.
    let here = dice.of(&folders);
    let inside = below(disk, &here).into_keys();
    let mut names: BTreeSet<_> = inside
        .filter_map(|path| Some(path.split('/').next()?.to_owned()))
        .filter(|name| !name.is_empty() && name != ".trash" && !is_part(name))
        .collect();
    while names.len() > 4 {
        names.pop_first();
    }
    let paths: Vec<_> = names.iter().map(|name| format!("{here}/{name}")).collect();
    let items: Vec<&str> = paths.iter().map(|path| &**path).collect();
    let mut to = dice.of(&folders);
    // Only in the home something can be replaced.
    if dice.one_in(3) && !names.is_empty() {
        to = HOME.to_owned();
        let taken = format!("{HOME}/{}", names.first().unwrap());
        if disk.meta(&taken).is_none() {
            disk.put(&taken, &texts.another(dice));
        }
    }
    match dice.below(14) {
        10..13 => to_trash(disk, &items),
        13 => delete(disk, &items),
        0 => new_folder(disk, &to, dice.of(&NAMES)),
        1 | 2 if !items.is_empty() => rename(disk, dice.of(&items), dice.of(&NAMES)),
        3..6 => copy(disk, &items, &to),
        _ => moving(disk, &items, &to),
    }
}

/// Under which place a person hears of each thing of a request.
fn asked(request: &Request) -> Vec<Place> {
    let places = |items: &[Item]| items.iter().map(|item| item.place.clone()).collect();
    let held = |items: &[InTrash]| items.iter().map(|item| number(item.id)).collect();
    match request {
        Request::NewFolder { at: item, .. } | Request::Rename { item, .. } => {
            vec![item.place.clone()]
        }
        Request::Copy { items, .. }
        | Request::Move { items, .. }
        | Request::Trash { items }
        | Request::Delete { items } => places(items),
        Request::PutBack { items } | Request::DeleteTrashed { items } => held(items),
        Request::Undo { step } => step.done.iter().map(place_of).collect(),
    }
}

fn number(id: TrashId) -> Place {
    place(&format!("{TRASH}/{:x}", id.0))
}

fn place_of(done: &Done) -> Place {
    match done {
        Done::Made(now) | Done::Renamed { now, .. } => now.item.place.clone(),
        Done::Trashed { from, .. } => from.clone(),
    }
}

/// What may go to the Trash, or for good, because of the request alone.
fn may_go(request: &Request) -> Vec<(Place, Option<Identity>)> {
    let own = |item: &Item| (item.place.clone(), Some(item.id));
    match request {
        Request::Trash { items } | Request::Delete { items } => items.iter().map(own).collect(),
        Request::DeleteTrashed { items } => {
            items.iter().map(|item| (number(item.id), None)).collect()
        }
        Request::Undo { step } => {
            let made = |done: &Done| match done {
                Done::Made(now) => Some(own(&now.item)),
                _ => None,
            };
            step.done.iter().filter_map(made).collect()
        }
        _ => Vec::new(),
    }
}

/// What a walk does more often than chance would.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Often {
    Nothing,
    /// It takes back what it did just now, and mostly nothing is wrong meanwhile.
    Undo,
    /// It replaces things in the home while services end, so that these come back from the Trash.
    Back,
}

/// A copy or a move from another volume to a name in the home that is taken.
fn replacing(disk: &Memory, dice: &mut Dice, texts: &mut Texts) -> Request {
    let name = dice.of(&NAMES);
    let from = format!("{}/{name}", dice.of(&[APPS, TMP]));
    for path in [&from, &format!("{HOME}/{name}")] {
        if disk.meta(path).is_none() {
            disk.put(path, &texts.another(dice));
        }
    }
    let make = if dice.one_in(2) { copy } else { moving };
    make(disk, &[&from], HOME)
}

/// Another program has the names now to which an undo of `step` would go.
fn take_names(disk: &Memory, step: &Step, dice: &mut Dice, texts: &mut Texts) {
    for done in &step.done {
        let (Done::Renamed { from, .. } | Done::Trashed { from, .. }) = done else {
            continue;
        };
        let folder = from.parent().unwrap();
        if disk.meta(from.as_str()).is_none() && disk.meta(folder.as_str()).is_some() {
            disk.put(from.as_str(), &texts.another(dice));
        }
    }
}

fn plant(disk: &Memory, dice: &mut Dice, texts: &mut Texts) {
    for _ in 0..12 {
        let above = dice.of(&folders(disk));
        let path = format!("{above}/{}", dice.of(&NAMES));
        if disk.meta(&path).is_some() {
            continue;
        }
        if dice.one_in(2) {
            disk.folder(&path);
        } else {
            disk.put(&path, &texts.another(dice));
        }
    }
}

/// Two files with the same name and size go to one folder, one after the other. Or two folders with
/// such a file in each.
struct Twins {
    name: &'static str,
    to: &'static str,
    folders: bool,
}

impl Twins {
    fn new(disk: &Memory, dice: &mut Dice) -> Self {
        let twins = Self {
            name: dice.of(&NAMES),
            to: dice.of(&[HOME, HOME, TMP]),
            folders: dice.one_in(3),
        };
        let below = if twins.folders { "/file" } else { "" };
        for number in 0..2 {
            let path = twins.path(number) + below;
            disk.put(&path, &format!("<twin {number}>"));
        }
        twins
    }

    fn path(&self, number: usize) -> String {
        format!("{APPS}/twin {number}/{}", self.name)
    }

    /// The request for one of them, or for both, if they are still there.
    fn request(&self, disk: &Memory, dice: &mut Dice, number: usize) -> Option<Request> {
        let both = dice.one_in(4);
        let paths = (0..2).filter(|n| both || *n == number);
        let paths: Vec<_> = paths.map(|n| self.path(n)).collect();
        let there =
            paths.iter().all(|path| disk.meta(path).is_some()) && disk.meta(self.to).is_some();
        let make = if dice.one_in(2) { copy } else { moving };
        let paths: Vec<_> = paths.iter().map(String::as_str).collect();
        there.then(|| make(disk, &paths, self.to))
    }
}

/// What is wrong with the disk during a request.
#[derive(Clone, Copy, Debug, Default)]
struct Wrong {
    full: bool,
    stops: bool,
    /// Something cannot be read, or not be changed.
    closed: bool,
    /// Services end and lose changes.
    restarts: bool,
    /// Answers are lost, and a disk refuses to copy a file or to keep what it has.
    fails: bool,
    /// Another program is at work.
    meddles: bool,
    /// A service ends more often right after something got its name.
    names: bool,
}

fn spoil(disk: &Memory, dice: &mut Dice, meddles: bool) -> Wrong {
    let wrong = Wrong {
        full: dice.one_in(8),
        stops: dice.one_in(8),
        closed: dice.one_in(5),
        restarts: dice.one_in(4),
        fails: dice.one_in(5),
        meddles,
        names: false,
    };
    if wrong.full {
        disk.room.set(dice.below(60) as u64);
    }
    if wrong.stops {
        let steps = disk.calls.borrow().len();
        disk.stop.set(Some(steps + dice.below(80)));
    }
    if wrong.closed {
        let all = files(disk);
        if !all.is_empty() {
            disk.set_mode(&dice.of(&all), 0);
        }
        let mode = dice.of(&[0, 0o300, 0o500, 0o700]);
        disk.set_mode(&dice.of(&folders(disk)), mode);
    }
    disk.restarts.set(wrong.restarts);
    wrong
}

/// What happens before the step `call`.
fn disturb(
    disk: &Memory,
    call: &Call,
    wrong: Wrong,
    dice: &mut Dice,
    texts: &mut Texts,
) -> Option<Trouble> {
    // Between the last look and the removal of a file nothing can help.
    let last = matches!(call, Call::RemoveFile(_));
    let trash = |at: &Place| place(TRASH).holds(at);
    if matches!(call, Call::RenameNew(..)) {
        texts.look(disk);
    }
    if wrong.meddles && !last && dice.one_in(12) {
        meddle(disk, dice, texts);
    }
    // A service that cannot write ends when it is to keep what it has, more than at other times.
    let often = if matches!(call, Call::Sync(_)) { 3 } else { 25 };
    if wrong.restarts && dice.one_in(often) {
        disk.restart(dice.of(&[HOME, APPS, TMP]), 1 + dice.below(12));
    }
    // One that ends right after a copy has perhaps an older thing where the copy was.
    if !matches!(call, Call::Piece(_))
        && let Some(volume) = texts.copied.take()
        && wrong.restarts
        && dice.one_in(3)
    {
        disk.restart(volume, 1 + dice.below(12));
    }
    if let Call::CopyFile(_, to) = call {
        let volumes = [HOME, APPS, TMP].into_iter();
        texts.copied = volumes.rev().find(|at| place(at).holds(to));
    }
    // A name that is lost alone leaves what was replaced in the Trash.
    let often = if wrong.names { 2 } else { 4 };
    if wrong.restarts && texts.named && dice.one_in(often) {
        disk.restart(HOME, 1 + dice.below(2));
    }
    texts.named = matches!(call, Call::RenameNew(_, to) if !trash(to));
    if !wrong.fails {
        return None;
    }
    if matches!(call, Call::Sync(_)) && dice.one_in(3) {
        return Some(dice.of(&[Trouble::NotAnswered, Trouble::Full, Trouble::Damaged]));
    }
    let copies = matches!(call, Call::CopyFile(..) | Call::Piece(_) | Call::Set(_));
    if copies && dice.one_in(15) {
        return Some(dice.of(&[Trouble::NotAllowed, Trouble::Damaged]));
    }
    let changes = !matches!(
        call,
        Call::Look(_) | Call::Names(_) | Call::Read(_) | Call::Piece(_)
    );
    if !changes && dice.one_in(60) {
        return Some(Trouble::Damaged);
    }
    disk.deaf.set(changes && dice.one_in(20));
    None
}

/// Looks for a file that is half there under a real name, now and after a loss of power. `whole` has
/// the texts of all files.
fn no_half(disk: &Memory, whole: &BTreeSet<String>, at: &str) {
    for lost in [&[][..], &[HOME], &[APPS], &[TMP], &[HOME, APPS, TMP]] {
        for (path, text) in disk.all_after(lost) {
            let half = is_text(&path) && !whole.contains(&text);
            let step = disk.calls.borrow().len();
            assert!(!half, "{path} is {text:?} at step {step}, {lost:?}. {at}");
        }
    }
}

/// Every choice of volumes that can lose their power together, with none of them first.
fn power() -> impl Iterator<Item = Vec<&'static str>> {
    (0..8).map(|which| {
        let volumes = [HOME, APPS, TMP].into_iter().enumerate();
        let volumes = volumes.filter(|(n, _)| which >> n & 1 == 1);
        volumes.map(|(_, at)| at).collect()
    })
}

/// The texts that have a real name now and after any loss of power.
fn safe(disk: &Memory) -> BTreeSet<String> {
    let all = disk.all().into_iter();
    let files = all.filter(|(path, _)| is_text(path));
    let mut texts: BTreeSet<_> = files.map(|(_, text)| text).collect();
    for volumes in power() {
        let after = disk.all_after(&volumes);
        let gone: Vec<_> = lost(&texts, &after).into_iter().cloned().collect();
        texts.retain(|text| !gone.contains(text));
    }
    texts
}

/// Which of `texts` are nowhere in `all` under a real name.
fn lost<'a>(texts: &'a BTreeSet<String>, all: &BTreeMap<String, String>) -> Vec<&'a String> {
    let seen: BTreeSet<_> = all
        .iter()
        .filter(|(path, _)| !is_part(path))
        .map(|(_, text)| text)
        .collect();
    texts.iter().filter(|text| !seen.contains(text)).collect()
}

/// How many requests of each kind came to a good end undisturbed, how many of them were undone with
/// nothing left, and how often something came back out of the Trash because a service ended.
#[derive(Debug, Default)]
struct Reached {
    ends: [usize; 9],
    undone: usize,
    back: usize,
}

fn kind(request: &Request) -> usize {
    match request {
        Request::NewFolder { .. } => 0,
        Request::Rename { .. } => 1,
        Request::Copy { .. } => 2,
        Request::Move { .. } => 3,
        Request::Trash { .. } => 4,
        Request::Delete { .. } => 5,
        Request::PutBack { .. } => 6,
        Request::DeleteTrashed { .. } => 7,
        Request::Undo { .. } => 8,
    }
}

/// One disk, and a few requests. With `meddles`, somebody else is at work too.
fn walk(seed: u64, meddles: bool, twins: bool, often: Often, reached: &mut Reached) {
    let dice = Rc::new(RefCell::new(Dice(seed * 2 + 1)));
    let texts = Rc::new(RefCell::new(Texts::default()));
    let disk = Rc::new(Memory::new());
    disk.slow.set(dice.borrow_mut().one_in(3));
    plant(&disk, &mut dice.borrow_mut(), &mut texts.borrow_mut());
    let twins = twins.then(|| Twins::new(&disk, &mut dice.borrow_mut()));
    let mut steps: Vec<Step> = Vec::new();
    // How everything outside of the Trash was before the request that `steps` ends with, if that
    // one can be undone as a whole.
    let mut undoes: Option<BTreeMap<String, String>> = None;
    // Whether nothing was wrong so far.
    let mut clean = true;
    for number in 0..4 {
        let twin = twins.as_ref().filter(|_| number < 2);
        let twin = twin.and_then(|twins| twins.request(&disk, &mut dice.borrow_mut(), number));
        // A service can lose what was done for the first one while the second one is copied.
        let follows = number == 1 && twin.is_some();
        let request = twin.unwrap_or_else(|| {
            let (dice, texts) = (&mut *dice.borrow_mut(), &mut *texts.borrow_mut());
            match often {
                Often::Undo if !held_or_none(&disk).is_empty() && dice.one_in(2) => {
                    let items = some_held(&disk, dice);
                    match dice.one_in(4) {
                        true => Request::DeleteTrashed { items },
                        false => Request::PutBack { items },
                    }
                }
                // With somebody else at work nobody knows how it should be afterwards.
                Often::Undo if undoes.is_some() || meddles && !steps.is_empty() => {
                    let step = steps.last().unwrap().clone();
                    if meddles && dice.one_in(3) {
                        take_names(&disk, &step, dice, texts);
                    }
                    Request::Undo { step }
                }
                Often::Back => replacing(&disk, dice, texts),
                _ => request(&disk, dice, texts, &steps),
            }
        });
        let asked = asked(&request);
        let copies = matches!(request, Request::Copy { .. });
        let new = matches!(request, Request::NewFolder { .. });
        let deletes = matches!(
            request,
            Request::Delete { .. } | Request::DeleteTrashed { .. }
        );
        let empties = matches!(
            request,
            Request::PutBack { .. } | Request::DeleteTrashed { .. } | Request::Undo { .. }
        );
        // Where something can be replaced.
        let into = match &request {
            Request::Copy { to, .. } | Request::Move { to, .. } => Some(to.place.clone()),
            _ => None,
        };
        let calm = match often {
            Often::Nothing => false,
            Often::Undo => !dice.borrow_mut().one_in(4),
            Often::Back => !dice.borrow_mut().one_in(8),
        };
        let mut wrong = match calm {
            true => Wrong::default(),
            false => spoil(&disk, &mut dice.borrow_mut(), meddles),
        };
        wrong.names = often == Often::Back;
        wrong.restarts |= wrong.names;
        wrong.restarts |= follows && dice.borrow_mut().one_in(2);
        clean &= !(wrong.full || wrong.stops || wrong.closed || wrong.restarts || wrong.fails);
        disk.restarts.set(wrong.restarts || twins.is_some());
        if !follows {
            disk.keep();
        }
        let before = disk.all();
        // What an earlier request did and is not safe yet can go too.
        let kept: Vec<_> = power().map(|volumes| disk.all_after(&volumes)).collect();
        {
            let mut texts = texts.borrow_mut();
            *texts = Texts {
                next: texts.next,
                places: std::mem::take(&mut texts.places),
                old: safe(&disk),
                chosen: may_go(&request),
                ..Texts::default()
            };
            texts.look(&disk);
        }
        let cancel = Rc::new(AtomicBool::new(false));
        {
            let (dice, texts, cancel) = (dice.clone(), texts.clone(), cancel.clone());
            let whole = before.values().cloned().collect();
            let at = format!("seed {seed}, {wrong:?}, {request:?}");
            disk.before(move |disk, call| {
                // Files can end here, or the machine.
                if !meddles && wrong.restarts {
                    no_half(disk, &whole, &at);
                }
                let dice = &mut *dice.borrow_mut();
                if meddles && dice.one_in(200) {
                    cancel.store(true, Ordering::Relaxed);
                }
                disturb(disk, call, wrong, dice, &mut texts.borrow_mut())
            });
        }
        let person = Person::new(|clash| {
            let dice = &mut *dice.borrow_mut();
            let texts = &mut *texts.borrow_mut();
            // An answer takes its time.
            if meddles && dice.one_in(3) {
                meddle(&disk, dice, texts);
            }
            let answer = dice.of(&[
                Some(Replace),
                Some(Replace),
                Some(KeepBoth),
                Some(Skip),
                None,
            ])?;
            let for_all = dice.one_in(3);
            let target = &clash.target;
            if answer == Replace && clash.replace {
                // The answer is about the file that was shown. What is written into it later is not
                // free, but one cannot see that for a folder.
                if is_folder(target.kind) {
                    texts.choose(&disk, target.item.place.clone(), Some(target.item.id));
                } else if disk
                    .meta(target.item.place.as_str())
                    .is_some_and(|(_, meta)| {
                        (meta.id, meta.size, meta.mtime_ns)
                            == (target.item.id, target.size, target.mtime_ns)
                    })
                {
                    texts.given.extend(disk.text(target.item.place.as_str()));
                }
                if for_all {
                    for item in &asked {
                        let own = into.as_ref().unwrap().join(item.name().unwrap());
                        texts.choose(&disk, own.unwrap(), None);
                    }
                }
            }
            Some((answer, for_all))
        });
        let begin = disk.calls.borrow().len();
        let outcome = run(&*disk, request.clone(), &person, &cancel, &mut |_| {});
        drop(person);
        disk.quiet();
        disk.deaf.set(false);
        disk.room.set(1 << 40);
        let at = format!("seed {seed}, {wrong:?}, {request:?}: {outcome:?}");
        let now = disk.all();
        if wrong.restarts && !wrong.fails && !wrong.full && !wrong.closed && into.is_some() {
            let out =
                |call: &&Call| matches!(call, Call::RenameNew(from, _) if place(TRASH).holds(from));
            reached.back += disk.calls.borrow()[begin..].iter().filter(out).count();
        }

        // Nothing is lost, and nothing that was safe is lost when the power goes on any volumes.
        let mut texts = texts.borrow_mut();
        let texts = &mut *texts;
        if deletes {
            texts.old.retain(|text| !texts.given.contains(text));
            texts.new.retain(|text| !texts.given.contains(text));
        }
        let none: Vec<&String> = Vec::new();
        assert_eq!(lost(&texts.old, &now), none, "{at}\n{before:#?}\n{now:#?}");
        if !wrong.restarts {
            assert_eq!(lost(&texts.new, &now), none, "{at}\n{before:#?}\n{now:#?}");
        }
        for volumes in power() {
            let after = disk.all_after(&volumes);
            let gone = lost(&texts.old, &after);
            assert_eq!(gone, none, "{volumes:?} lost their power. {at}\n{after:#?}");
        }

        // Nothing is only in the Trash but what was to go there, or what the person gave free. Or
        // one hears where it is. After a stop nobody hears anything.
        let outside: BTreeSet<_> = now
            .iter()
            .filter(|(path, _)| is_text(path) && !path.starts_with(TRASH))
            .map(|(_, text)| text)
            .collect();
        let was_there: BTreeSet<_> = before
            .iter()
            .filter(|(path, _)| is_text(path) && path.starts_with(TRASH))
            .map(|(_, text)| text)
            .collect();
        for (path, text) in now.iter().filter(|(path, _)| is_text(path)) {
            let looked_for = texts.has(text) && !was_there.contains(text);
            if !path.starts_with(TRASH) || outside.contains(text) || !looked_for || wrong.stops {
                continue;
            }
            let told = outcome
                .elsewhere
                .iter()
                .any(|held| held.holds(&place(path)));
            assert!(
                texts.given.contains(text) || told,
                "{path} is only in the Trash. {at}\n{before:#?}\n{now:#?}"
            );
            // What replaced it is there, or one hears where it is. If a later item replaced that
            // too, one hears of the later one of the two.
            if let Some(into) = &into
                && !meddles
                && !told
            {
                let old = before
                    .iter()
                    .find(|(old, now)| is_text(old) && *now == text);
                let old = old.map(|(old, _)| place(old)).filter(|old| into.holds(old));
                let Some(old) = old else { continue };
                let below = &old.as_str()[into.as_str().len() + 1..];
                let top = into.join(below.split('/').next().unwrap()).unwrap();
                let later = outcome
                    .elsewhere
                    .iter()
                    .any(|held| held.name() == top.name());
                assert!(
                    disk.meta(top.as_str()).is_some() || later,
                    "nothing is at {top:?}. {at}\n{now:#?}"
                );
            }
        }

        // What the Trash says about a thing is true for all that is in it.
        texts.look(&disk);
        for one in held_or_none(&disk) {
            assert!(!clean || meddles || one.from.is_some(), "{one:?}. {at}");
            let Some(from) = &one.from else { continue };
            let own = format!("{}/{}", self::number(one.id).as_str(), one.name);
            for (path, text) in now.iter().filter(|(path, _)| is_text(path)) {
                let Some(rest) = path.strip_prefix(&own) else {
                    continue;
                };
                let old = format!("{}{rest}", from.as_str());
                let was = texts.places.get(text).is_some_and(|all| all.contains(&old));
                assert!(was, "{text} was never at {old}. {at}\n{now:#?}");
            }
        }
        // With more than one, a service can end between the last two looks.
        if let [held] = &outcome.elsewhere[..]
            && !meddles
            && !wrong.stops
            && !wrong.fails
        {
            assert!(
                disk.meta(held.as_str()).is_some(),
                "{held:?} is empty. {at}"
            );
        }

        // Each item is done, or one hears why not.
        let left = |item: &&Place| outcome.left.iter().any(|(at, _)| item.holds(at));
        let left = match request {
            // Two of them can have one place. But nothing is told of what is in them.
            Request::Undo { .. } => outcome.left.len(),
            _ => asked.iter().filter(left).count(),
        };
        assert_eq!(outcome.done + left, asked.len(), "{at}");
        let last = undoes.take();
        if matches!(request, Request::Undo { .. }) {
            assert_eq!(outcome.step, None, "{at}");
        }
        if let Some(step) = &outcome.step {
            steps.push(step.clone());
        }
        if meddles {
            continue;
        }
        let asked_for = |path: &str| {
            let path = place(path.trim_end_matches('/'));
            asked.iter().any(|at| at.holds(&path))
        };
        let told = |path: &str| {
            let path = place(path.trim_end_matches('/'));
            outcome
                .left
                .iter()
                .any(|(left, _)| left.holds(&path) || path.holds(left))
        };
        let count = |all: &BTreeMap<String, String>, text: &String| {
            let seen = all.iter().filter(|(path, _)| is_text(path));
            seen.filter(|(_, other)| *other == text).count()
        };
        // After a stop nobody hears that a service lost something.
        let heard = !(wrong.stops && wrong.restarts);
        for (path, text) in before.iter().filter(|(path, _)| is_text(path)) {
            if !heard || new || !asked_for(path) || told(path) {
                continue;
            }
            // What is done is there once more, or in another place, or nowhere.
            if deletes {
                // A service that ended can have it again. That costs nobody anything.
                if wrong.restarts {
                    continue;
                }
                assert_eq!(now.get(path), None, "{path}. {at}\n{now:#?}");
                continue;
            }
            let least = kept.iter().map(|all| count(all, text)).min();
            let least = least.unwrap() + usize::from(copies);
            assert!(count(&now, text) >= least, "{path}. {at}\n{now:#?}");
            if matches!(request, Request::PutBack { .. }) {
                assert!(outside.contains(text), "{path}. {at}\n{now:#?}");
            }
        }
        // Without the end of a service every part that is left is told.
        if !wrong.stops && !wrong.restarts {
            for part in parts(&disk) {
                let part = place(part.trim_end_matches('/'));
                let told = outcome.unfinished.iter().any(|at| at.holds(&part));
                let old = before.keys().any(|path| is_part(path));
                assert!(told || old, "{part:?} is not told. {at}");
            }
        }
        if wrong.full || wrong.stops || wrong.closed || wrong.restarts || wrong.fails {
            continue;
        }
        reached.ends[kind(&request)] += usize::from(outcome.done > 0);
        let without_trash = |all: &BTreeMap<String, String>| {
            let mut all = all.clone();
            all.retain(|path, _| !path.starts_with(TRASH));
            all
        };
        // What was not asked for is as before, but for what went to the Trash.
        for (path, text) in &before {
            if now.get(path) == Some(text) || !copies && asked_for(path) {
                continue;
            }
            let there = match (path.starts_with(TRASH), is_text(path)) {
                (true, _) => empties,
                (false, true) => count(&now, text) >= count(&before, text),
                // It was a folder, and something replaced that.
                (false, false) => {
                    into.is_some() && !texts.given.is_empty()
                        || now
                            .keys()
                            .any(|new| new.starts_with(TRASH) && !before.contains_key(new))
                }
            };
            assert!(there, "{path}. {at}\n{now:#?}");
        }
        // An undo leads back to how it was. Only a copy on a volume without a Trash stays.
        if let Request::Undo { step } = &request
            && let Some(last) = last
            && steps.last() == Some(step)
        {
            let mut now = without_trash(&now);
            let stays = |path: &str| {
                outcome.left.iter().any(|(left, why)| {
                    *why == trouble(Trouble::NotPossible)
                        && left.holds(&place(path.trim_end_matches('/')))
                        && !left.as_str().starts_with(HOME)
                })
            };
            now.retain(|path, _| !stays(path));
            assert_eq!(now, last, "{at}\n{before:#?}");
            reached.undone += 1;
        }
        // Without a Trash on its volume a source or a copy has no way back. A copy there whose source
        // stayed too was told then, and is no part of the step.
        let home = |at: &Place| at.as_str().starts_with(HOME);
        let whole = match &request {
            Request::Copy { to, .. } => home(&to.place),
            Request::Move { items, to } => items.iter().all(|item| {
                item.id.service == to.id.service
                    || home(&item.place) && (home(&to.place) || outcome.both.is_empty())
            }),
            Request::NewFolder { at, .. } => home(&at.place),
            _ => true,
        };
        if outcome.step.is_some() && whole {
            undoes = Some(without_trash(&before));
        }
    }
}

fn walks() -> u64 {
    // More of them by hand: SUMI_FILES_WALKS=100000.
    let walks = std::env::var("SUMI_FILES_WALKS").ok();
    walks.and_then(|walks| walks.parse().ok()).unwrap_or(1500)
}

#[test]
fn of_two_files_that_look_the_same_none_is_taken_for_the_other() {
    for seed in 1..=walks() {
        walk(seed, false, true, Often::Nothing, &mut Reached::default());
    }
}

#[test]
fn nothing_is_lost_or_replaced_whatever_happens() {
    let walks = walks();
    let mut reached = Reached::default();
    for seed in 1..=walks {
        let twins = seed % 4 == 0;
        walk(seed, true, twins, Often::Nothing, &mut Reached::default());
        walk(seed, false, false, Often::Nothing, &mut reached);
    }
    println!("{walks} beginnings: {reached:?}");
    // They do not all end before they begin.
    let ends: usize = reached.ends.iter().sum();
    assert!(ends as u64 >= walks / 4);
}

#[test]
fn what_was_done_can_be_taken_back_whatever_happens() {
    let walks = walks();
    let mut reached = Reached::default();
    for seed in 1..=walks {
        walk(seed, false, false, Often::Undo, &mut reached);
        walk(seed, false, false, Often::Back, &mut reached);
        walk(seed, true, false, Often::Undo, &mut Reached::default());
    }
    println!("{walks} beginnings: {reached:?}");
    // Each kind of request, whole undos and ways back out of the Trash come often. These shares hold
    // for any number of beginnings.
    assert!(reached.ends.iter().all(|&ends| ends as u64 >= walks / 50));
    assert!(reached.undone as u64 >= walks / 5);
    assert!(reached.back as u64 >= walks / 8);
}
