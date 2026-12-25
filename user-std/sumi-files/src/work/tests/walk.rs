//! Any requests on any folders, while another program changes them, services lose their last changes
//! and answers are lost. It looks for a text that is lost, for one that is only in the Trash though
//! nobody said so, and for a copy that is not whole.
use super::*;
use crate::disk::memory::{APPS, HOME, TMP};
use std::cell::Cell;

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
    /// They were written since the copy got its name, or since it was made safe.
    recent: BTreeSet<String>,
    /// Those of them that can be in the Trash and not in the copy: they came into a folder that was
    /// looked at already, and before the last entry of the source was.
    late: BTreeSet<String>,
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
        self.recent.insert(text.to_owned());
    }

    fn has(&self, text: &str) -> bool {
        self.old.contains(text) || self.new.contains(text)
    }

    fn destroy(&mut self, text: &str) {
        self.old.remove(text);
        self.new.remove(text);
    }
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

/// One thing that another program does. What it destroys itself is not looked for afterwards.
fn meddle(disk: &Memory, dice: &mut Dice, texts: &mut Texts) {
    let folders = folders(disk);
    let mut files = files(disk);
    // Nobody works in the Trash.
    files.retain(|path| !path.starts_with(TRASH));
    match dice.below(6) {
        0 | 1 => {
            let path = format!("{}/{}", dice.of(&folders), dice.of(&NAMES));
            if disk.meta(&path).is_none() {
                disk.put(&path, &texts.another(dice));
            }
        }
        2 | 3 if !files.is_empty() => {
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
        4 if !files.is_empty() => {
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
}

fn request(disk: &Memory, dice: &mut Dice, texts: &mut Texts) -> Request {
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
    match dice.below(10) {
        0 => new_folder(disk, &to, dice.of(&NAMES)),
        1 | 2 if !items.is_empty() => rename(disk, dice.of(&items), dice.of(&NAMES)),
        3..6 => copy(disk, &items, &to),
        _ => moving(disk, &items, &to),
    }
}

/// The Trash, which remembers what went into it, where that is and where it was.
#[derive(Default)]
struct Watched {
    held: RefCell<Vec<(Item, Place)>>,
    /// How many of them went back.
    back: Cell<usize>,
}

impl Bin for Watched {
    fn can_hold(&self, disk: &dyn Disk, item: &Item) -> bool {
        Numbers.can_hold(disk, item)
    }

    fn put(&self, disk: &dyn Disk, item: &Item) -> Result<Item, Why> {
        let held = Numbers.put(disk, item)?;
        let was = item.place.clone();
        self.held.borrow_mut().push((held.clone(), was));
        Ok(held)
    }

    fn back(&self, disk: &dyn Disk, held: &Item, to: &Place) -> Result<(), Why> {
        Numbers.back(disk, held, to)?;
        self.back.set(self.back.get() + 1);
        Ok(())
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
}

fn spoil(disk: &Memory, dice: &mut Dice, meddles: bool) -> Wrong {
    let wrong = Wrong {
        full: dice.one_in(8),
        stops: dice.one_in(8),
        closed: dice.one_in(5),
        restarts: dice.one_in(4),
        fails: dice.one_in(5),
        meddles,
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
    // Between the last look and the removal of a file nothing can help, and nor can it while
    // something goes to the Trash.
    let trash = |at: &Place| place(TRASH).holds(at);
    let last = match call {
        Call::RemoveFile(_) => true,
        Call::MakeFolder(at) | Call::RenameNew(_, at) => trash(at),
        _ => false,
    };
    match call {
        Call::RenameNew(from, _) if is_part(from.as_str()) => texts.recent.clear(),
        Call::Sync(_) => texts.recent.clear(),
        Call::RenameNew(_, to) if trash(to) => {
            let recent = texts.recent.clone();
            texts.late.extend(recent);
        }
        _ => {}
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
    if wrong.restarts && texts.named && dice.one_in(4) {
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
    let changes = !matches!(call, Call::Look(_) | Call::Names(_) | Call::Piece(_));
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
            let half = !path.ends_with('/') && !is_part(&path) && !whole.contains(&text);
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
    let files = all.filter(|(path, _)| !path.ends_with('/') && !is_part(path));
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

/// One disk, and a few requests. With `meddles`, somebody else is at work too. Gives how many
/// requests came to a good end undisturbed, and how often something that was replaced went back
/// because a service ended.
fn walk(seed: u64, meddles: bool, twins: bool) -> (usize, usize) {
    let dice = Rc::new(RefCell::new(Dice(seed * 2 + 1)));
    let texts = Rc::new(RefCell::new(Texts::default()));
    let disk = Rc::new(Memory::new());
    disk.slow.set(dice.borrow_mut().one_in(3));
    plant(&disk, &mut dice.borrow_mut(), &mut texts.borrow_mut());
    let (mut finished, mut back) = (0, 0);
    let twins = twins.then(|| Twins::new(&disk, &mut dice.borrow_mut()));
    for number in 0..3 {
        let twin = twins.as_ref().filter(|_| number < 2);
        let twin = twin.and_then(|twins| twins.request(&disk, &mut dice.borrow_mut(), number));
        // A service can lose what was done for the first one while the second one is copied.
        let follows = number == 1 && twin.is_some();
        let request =
            twin.unwrap_or_else(|| request(&disk, &mut dice.borrow_mut(), &mut texts.borrow_mut()));
        let (moves, items) = match &request {
            Request::Copy { items, .. } => (false, items.clone()),
            Request::Rename { item, .. } => (true, vec![item.clone()]),
            Request::Move { items, .. } => (true, items.clone()),
            Request::NewFolder { at, .. } => (false, vec![at.clone()]),
        };
        let mut wrong = spoil(&disk, &mut dice.borrow_mut(), meddles);
        wrong.restarts |= follows && dice.borrow_mut().one_in(2);
        disk.restarts.set(wrong.restarts || twins.is_some());
        if !follows {
            disk.keep();
        }
        let before = disk.all();
        // What an earlier request did and is not safe yet can go too.
        let kept: Vec<_> = power().map(|volumes| disk.all_after(&volumes)).collect();
        let next = texts.borrow().next;
        *texts.borrow_mut() = Texts {
            next,
            old: safe(&disk),
            ..Texts::default()
        };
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
        // Whom the person said may be replaced, or that all may.
        let said = RefCell::new(BTreeSet::new());
        let all = Cell::new(false);
        let person = Person::new(|clash| {
            let dice = &mut *dice.borrow_mut();
            // An answer takes its time.
            if meddles && dice.one_in(3) {
                meddle(&disk, dice, &mut texts.borrow_mut());
            }
            let answer = dice.of(&[
                Some(Replace),
                Some(Replace),
                Some(KeepBoth),
                Some(Skip),
                None,
            ])?;
            let for_all = dice.one_in(3);
            if answer == Replace && clash.replace {
                said.borrow_mut().insert(clash.target.item.id.file);
                all.set(all.get() || for_all);
            }
            Some((answer, for_all))
        });
        let bin = Watched::default();
        let outcome = run_with(&*disk, &bin, request.clone(), &person, &cancel, &mut |_| {});
        disk.quiet();
        disk.deaf.set(false);
        disk.room.set(1 << 40);
        let at = format!("seed {seed}, {wrong:?}, {request:?}: {outcome:?}");
        let now = disk.all();
        if wrong.restarts && !wrong.fails && !wrong.full && !wrong.closed {
            back += bin.back.get();
        }
        let bin = bin.held.into_inner();

        // Nothing is lost, and nothing that was safe is lost when the power goes on any volumes.
        let texts = texts.borrow();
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
        // Nothing went to the Trash but what was to be moved, and what the person gave free. And
        // what was to be moved is in its new place too.
        let was_there = |text: &String| {
            let mut trash = before.iter().filter(|(path, _)| path.starts_with(TRASH));
            trash.any(|(_, before)| before == text)
        };
        for (n, (Item { place: held, id }, was)) in bin.iter().enumerate() {
            let moved = moves && items.iter().any(|item| item.id == *id);
            let free = all.get() || said.borrow().contains(&id.file);
            assert!(moved || free, "{id:?}. {at}");
            if !moved && !meddles && !wrong.stops {
                // What replaced it is there, or it is back, or one hears where it is. If a later item
                // replaced that too, one hears of the later one of the two.
                let there = |at: &Place| disk.meta(at.as_str()).is_some();
                let mut later = bin[n..].iter().filter(|(_, of)| of == was);
                let told = later.any(|(other, _)| outcome.elsewhere.contains(&other.place));
                assert!(
                    !there(held) || there(was) || told,
                    "{held:?}. {at}\n{now:#?}"
                );
            }
            if free {
                continue;
            }
            for (path, text) in &now {
                let inside = held.holds(&place(path.trim_end_matches('/')));
                let looked_for = texts.has(text) && !texts.late.contains(text);
                if !inside || text.is_empty() || was_there(text) || !looked_for {
                    continue;
                }
                let outside = |(path, now): (&String, &String)| {
                    now == text && !path.starts_with(TRASH) && !is_part(path)
                };
                assert!(
                    now.iter().any(outside),
                    "{text} is only in the Trash. {at}\n{now:#?}"
                );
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
        let left = |item: &&Item| outcome.left.iter().any(|(at, _)| item.place.holds(at));
        let left = items.iter().filter(left).count();
        assert_eq!(outcome.done + left, items.len(), "{at}");
        if meddles {
            continue;
        }
        let asked_for = |path: &str| {
            let path = place(path.trim_end_matches('/'));
            items.iter().any(|item| item.place.holds(&path))
        };
        let count = |all: &BTreeMap<String, String>, text: &String| {
            let seen = all.iter().filter(|(path, _)| !is_part(path));
            seen.filter(|(_, other)| *other == text).count()
        };
        // What is done is there once more, or in another place.
        let new = matches!(request, Request::NewFolder { .. });
        for (path, text) in &before {
            let counts = !text.is_empty() && !is_part(path) && asked_for(path);
            let at_ = place(path.trim_end_matches('/'));
            let told = outcome.left.iter().any(|(left, _)| left.holds(&at_));
            // After a stop nobody hears that a service lost something.
            let heard = !(wrong.stops && wrong.restarts);
            if heard && !told && !new && counts {
                let least = kept.iter().map(|all| count(all, text)).min();
                let least = least.unwrap() + usize::from(!moves);
                assert!(count(&now, text) >= least, "{path}. {at}\n{now:#?}");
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
        finished += usize::from(outcome.done > 0);
        for (path, text) in &before {
            // What was not asked for is as before, but for what went to the Trash.
            if !(moves && asked_for(path)) && now.get(path) != Some(text) {
                assert!(!bin.is_empty(), "{path}. {at}");
            }
        }
    }
    (finished, back)
}

fn walks() -> u64 {
    // More of them by hand: SUMI_FILES_WALKS=100000.
    let walks = std::env::var("SUMI_FILES_WALKS").ok();
    walks.and_then(|walks| walks.parse().ok()).unwrap_or(1500)
}

#[test]
fn of_two_files_that_look_the_same_none_is_taken_for_the_other() {
    for seed in 1..=walks() {
        walk(seed, false, true);
    }
}

#[test]
fn nothing_is_lost_or_replaced_whatever_happens() {
    let walks = walks();
    let (mut finished, mut back) = (0, 0);
    for seed in 1..=walks {
        walk(seed, true, seed % 4 == 0);
        let reached = walk(seed, false, false);
        finished += reached.0;
        back += reached.1;
    }
    // They do not all end before they begin.
    assert!(finished > walks as usize / 2, "{finished}");
    assert!(back > 0);
    println!("{walks} beginnings: {finished} undisturbed ends, {back} times back");
}
