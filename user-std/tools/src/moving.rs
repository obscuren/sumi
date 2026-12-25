//! `mv` to another volume, where a rename cannot go: a copy, and then the source goes.
//!
//! The steps are those of Files ([`sumi_files::work`]): the copy is made under a name of its own,
//! brought to its disk and looked for, and only then it gets its name. The source goes when that
//! name is on the disk too and the source is still what was copied. So a file is whole somewhere at
//! every moment, also if a file service or the machine stops.
//!
//! One thing is not as in Files. That replaces nothing without a question and a Trash, and `mv`
//! replaces a file as it does within one volume: in one step, and only by a whole one. [`Target`]
//! makes this one difference. It shows the name as free and gives it with a rename that replaces.
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{self, BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sumi_files::disk::{Disk, Volumes};
use sumi_files::list::{Identity, Kind, Meta, Trouble};
use sumi_files::name::Bad;
use sumi_files::place::{BadPlace, Place};
use sumi_files::work::trash;
use sumi_files::work::{Answer, Asker, Clash, Item, Request, Why, run};

use crate::reason;

/// A path as it was typed, and the place that it means.
pub struct Named<'a> {
    pub typed: &'a Path,
    pub place: Place,
}

/// Gives the first place the name of the second one, in one step, and what had that name is gone: a
/// file by a file, and an empty folder by a folder. Anything else is refused.
pub type Replace<'a> = &'a dyn Fn(&Place, &Place) -> io::Result<()>;

/// Whether two files have the same contents.
pub type Same<'a> = &'a dyn Fn(&Place, &Place) -> io::Result<bool>;

/// What is to be told: a path, and what is wrong with it. Without any all of it was moved.
pub type Told = Vec<(PathBuf, String)>;

/// Moves `from`, a file or a folder, to the name `to` on another volume.
#[must_use]
pub fn to_another_volume(from: &Path, to: &Path) -> Told {
    let named = |typed| match place(typed) {
        Ok(place) => Ok(Named { typed, place }),
        Err(e) => Err(vec![(typed.to_path_buf(), reason(&e))]),
    };
    let (from, to) = match (named(from), named(to)) {
        (Ok(from), Ok(to)) => (from, to),
        (Err(told), _) | (_, Err(told)) => return told,
    };
    // The home is for the Trash, which `mv` has none of. `Target` says another one.
    let disk = Volumes::new(Place::root());
    let replace = |from: &Place, to: &Place| std::fs::rename(from.as_str(), to.as_str());
    let same = |a: &Place, b: &Place| {
        let open = |at: &Place| File::open(at.as_str());
        same_contents(open(a)?, open(b)?)
    };
    across(&disk, &replace, &same, &from, &to)
}

fn same_contents(a: impl Read, b: impl Read) -> io::Result<bool> {
    let (mut a, mut b) = (BufReader::new(a), BufReader::new(b));
    loop {
        let (left, right) = (a.fill_buf()?, b.fill_buf()?);
        let len = left.len().min(right.len());
        if left[..len] != right[..len] {
            return Ok(false);
        }
        if len == 0 {
            return Ok(left.len() == right.len());
        }
        a.consume(len);
        b.consume(len);
    }
}

/// The place of `path`, which counts from the folder that the tool runs in.
fn place(path: &Path) -> io::Result<Place> {
    let full = std::env::current_dir()?.join(path);
    let text = full.to_str().ok_or(ErrorKind::InvalidInput)?;
    // It begins with a slash, so neither of the two folders counts.
    Place::parse(text, &Place::root(), &Place::root())
        .map_err(|bad| io::Error::other(words(bad.into())))
}

/// [`to_another_volume`] on any disk.
pub fn across(
    disk: &dyn Disk,
    replace: Replace<'_>,
    same: Same<'_>,
    from: &Named<'_>,
    to: &Named<'_>,
) -> Told {
    let at = |named: &Named<'_>, what: String| vec![(named.typed.to_path_buf(), what)];
    let (kind, meta) = match disk.look(&from.place) {
        Ok(found) => found,
        Err(trouble) => return at(from, words(trouble.into())),
    };
    // A volume can be emptied, but not moved. It is on another one than the folder that shows it. If
    // that folder does not say what it is on, nothing is emptied on a guess.
    let above = match from.place.parent().map(|above| disk.look(&above)) {
        Some(Err(trouble)) => return at(from, words(trouble.into())),
        Some(Ok((_, above))) => Some(above.id.service),
        None => None,
    };
    if above != Some(meta.id.service) {
        return at(from, A_VOLUME.into());
    }
    let Some(folder) = to.place.parent() else {
        return at(to, reason(&ErrorKind::IsADirectory.into()));
    };
    let folder_id = match disk.look(&folder) {
        Ok((kind, _)) if !is_folder(kind) => {
            return at(to, reason(&ErrorKind::NotADirectory.into()));
        }
        Ok((_, folder)) if folder.id.service == 0 => return at(to, NOT_TAKEN.into()),
        Ok((_, folder)) => folder.id,
        Err(trouble) => return at(to, words(trouble.into())),
    };
    if let Ok((old, old_meta)) = disk.look(&to.place) {
        if old_meta.id == meta.id && meta.id.service != 0 {
            return at(from, format!("same file as {}", to.typed.display()));
        }
        // The rename would say so too, but only after everything was copied.
        if let Some(e) = refused(disk, kind, old, &to.place) {
            return at(from, reason(&e.into()));
        }
    }
    if from.place.holds(&folder) {
        return at(from, words(Why::IntoItself));
    }
    let Some((shown_in, shown)) = shown(&from.place, &folder) else {
        return at(to, words(Why::Bad(Bad::TooLong)));
    };
    let target = Target {
        disk,
        replace,
        same,
        from: from.place.clone(),
        file: (!is_folder(kind)).then_some(meta),
        folder,
        folder_id,
        shown_in,
        shown,
        real: to.place.clone(),
        given: Cell::default(),
        renamed: Cell::default(),
        copy: Cell::default(),
        failed: RefCell::default(),
    };
    let request = Request::Move {
        items: vec![Item {
            place: from.place.clone(),
            id: meta.id,
        }],
        to: Item {
            place: target.shown_in.clone(),
            id: folder_id,
        },
    };
    let never = AtomicBool::new(false);
    let outcome = run(&target, request, &Nobody, &never, &mut |_| {});

    let left = outcome.left.iter();
    let mut told: Told = left
        .map(|(place, why)| target.told(from.typed, to.typed, place, *why))
        .collect();
    if outcome.more > 0 {
        told.push((from.typed.into(), format!("and {} more", outcome.more)));
    }
    if !outcome.both.is_empty() {
        // Nobody knows here what is left of the source: others can have removed it meanwhile. So this
        // never says which of the two is to go.
        let what = format!(
            "not moved completely, what was copied is at {} and some of it can be only there: \
             compare before you remove anything",
            to.typed.display()
        );
        told.push((from.typed.into(), what));
    } else if target.renamed.get()
        && !told.is_empty()
        && !outcome.left.iter().any(|(_, why)| *why == Why::Lost)
    {
        // Nobody could look for the copy at the end. As a rule the source is gone, but not always,
        // so that is not said. A copy that is lost was looked for, and has its line.
        let what = format!(
            "what was copied went to {} and can be only there now: look there before you remove \
             anything",
            to.typed.display()
        );
        told.push((from.typed.into(), what));
    }
    // After the rename the copy does not have that name any more. `run` tells it if it could not look.
    if !target.renamed.get() {
        for part in &outcome.unfinished {
            let part = target.place(part).unwrap_or_else(|_| part.clone());
            let what = "an unfinished copy that could not be removed";
            told.push((part.as_str().into(), what.into()));
        }
    }
    if told.is_empty() && outcome.done != 1 {
        told.push((from.typed.into(), "not moved".into()));
    }
    told
}

/// What is different after a change of a file, as far as a look can say.
fn state(file: &Meta) -> (Identity, u64, u64) {
    (file.id, file.size, file.mtime_ns)
}

/// See [`NO_TIME`].
fn timed(now: Meta) -> Meta {
    Meta {
        mtime_ns: NO_TIME,
        ..now
    }
}

fn is_folder(kind: Kind) -> bool {
    matches!(kind, Kind::Folder | Kind::App)
}

/// Where [`Target`] shows the folder of the target, and in it the name that `from` keeps there.
///
/// It is a place of its own, which no path of the source is in: `from` can be somewhere below the
/// folder too, on a volume that shows there. What is really there does not matter, as `run` never
/// means it. The place is in the folder, so that the folders above are the real ones. `None`: the
/// path is too long.
fn shown(from: &Place, folder: &Place) -> Option<(Place, Place)> {
    let mut name = "to".to_owned();
    loop {
        let shown_in = folder.join(&name).ok()?;
        if !shown_in.holds(from) {
            let shown = shown_in.join(from.name()?).ok()?;
            return Some((shown_in, shown));
        }
        name.push('_');
    }
}

/// Why something of the kind `new` cannot replace what is at `at`, if it cannot.
fn refused(disk: &dyn Disk, new: Kind, old: Kind, at: &Place) -> Option<ErrorKind> {
    match (is_folder(new), is_folder(old)) {
        (false, false) => None,
        (true, false) => Some(ErrorKind::NotADirectory),
        (false, true) => Some(ErrorKind::IsADirectory),
        (true, true) => {
            let mut empty = true;
            // If it cannot be read, the rename says what is wrong.
            let _ = disk.names(at, &mut |_| {
                empty = false;
                false
            });
            (!empty).then_some(ErrorKind::DirectoryNotEmpty)
        }
    }
}

/// What is `below` something, in the way that its path was typed.
fn typed(path: &Path, below: &str) -> PathBuf {
    match below.trim_start_matches('/') {
        "" => path.into(),
        below => path.join(below),
    }
}

/// What is `below` the place `at`.
fn under(at: &Place, below: &str) -> Result<Place, BadPlace> {
    let root = Place::root();
    Place::parse(&format!("{}/{below}", at.as_str()), &root, &root)
}

/// Said of a source.
const A_VOLUME: &str = "a volume itself is not moved, only what is in it";
/// Said of a source when `run` found something else than it expected. It does not say on which side:
/// a copy that is shorter than its source was can be the fault of the target's file service too.
const NOT_THE_SAME: &str = "changed while it was moved, or its copy is not whole";
/// Said of a target whose volume does not do what a move needs.
const NOT_TAKEN: &str = "its volume cannot take this";
/// Said of a target where the copy was, and is not any more, or not all of it.
const NOT_KEPT: &str = "the copy is not all there any more";

/// What is said if it is about the source, or if both sides have the same words for it.
fn words(why: Why) -> String {
    let kind = match why {
        Why::Trouble(Trouble::NotAllowed) => ErrorKind::PermissionDenied,
        Why::Trouble(Trouble::Gone) => ErrorKind::NotFound,
        Why::Trouble(Trouble::Exists) => ErrorKind::AlreadyExists,
        Why::Trouble(Trouble::Full) => ErrorKind::StorageFull,
        _ => {
            return match why {
                Why::Trouble(Trouble::NotAnswered) => "its file service does not answer",
                Why::Trouble(Trouble::Damaged) => "the disk has an error",
                Why::Trouble(_) => "cannot be moved to another volume",
                Why::Changed => "changed while it was moved",
                Why::Lost => NOT_KEPT,
                Why::IntoItself => "cannot move a folder into itself",
                // The other reason for it, a folder that holds the target, was looked for before.
                Why::Protected => "this name is kept for the Trash",
                // The copy has a longer name at first.
                Why::Bad(Bad::TooLong) => "its path, or that of its copy, is too long",
                Why::Bad(_) => "no name for a file",
                Why::TooMany => "too many files for one move, move it in parts",
                Why::Skipped => "not moved",
            }
            .into();
        }
    };
    reason(&kind.into())
}

/// Nobody is asked: no name is ever taken.
struct Nobody;

impl Asker for Nobody {
    fn ask(&self, _: &Clash) -> Option<(Answer, bool)> {
        None
    }
}

/// Where something went wrong.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Side {
    Source,
    Target,
    /// One of the two, and nobody can say which.
    Either,
}

/// A call that failed. `run` names only the entry of the source and the reason. Which disk it was
/// is known here.
struct Failed {
    /// The entry of the source that it was about, itself or its copy.
    entry: Place,
    why: Why,
    side: Side,
    /// What to say of it, if it is not what [`words`] says.
    words: Option<String>,
}

/// What `run` sees for a file whose time is 0. That is how a service says that it has none, so `run`
/// takes each such file for one that changed. But a file can really have it: files from an archive
/// often do. So it gets another time here, and [`Target::again`] looks for changes in the contents.
/// No file can have this one: for the services it means "now".
const NO_TIME: u64 = u64::MAX;

/// How many of them are kept: more than `run` names. The last one always is.
const FAILED: usize = 2_000;

/// The disk as `run` is to see it for one move. The thing keeps its name there and goes to `shown`,
/// where nothing is until it has got that name. What is meant is the place `real`.
struct Target<'a> {
    disk: &'a dyn Disk,
    replace: Replace<'a>,
    same: Same<'a>,
    from: Place,
    /// What the source was at first, if it is a single file.
    file: Option<Meta>,
    folder: Place,
    folder_id: Identity,
    /// `folder`, as `run` sees it. See [`shown`].
    shown_in: Place,
    shown: Place,
    real: Place,
    /// Whether `real` has got the copy, so that it can be looked at.
    given: Cell<bool>,
    /// Whether `real` got the copy for sure: the rename said so, or the copy was seen there.
    renamed: Cell<bool>,
    /// The copy, once it was seen.
    copy: Cell<Option<Identity>>,
    failed: RefCell<Vec<Failed>>,
}

impl Target<'_> {
    /// Where `at` is on the disk.
    fn place(&self, at: &Place) -> Result<Place, BadPlace> {
        let below = |from: &Place| &at.as_str()[from.as_str().len()..];
        if self.shown.holds(at) {
            under(&self.real, below(&self.shown))
        } else if self.shown_in.holds(at) {
            under(&self.folder, below(&self.shown_in))
        } else {
            Ok(at.clone())
        }
    }

    /// The same for a call of `run`.
    fn real(&self, at: &Place) -> Result<Place, Trouble> {
        self.place(at).map_err(|_| {
            let words = Some("the path is too long".into());
            self.note(at, Side::Target, Trouble::NotPossible, words);
            Trouble::NotPossible
        })
    }

    /// The entry of the source that `at` is, or is the copy of. For a folder around it, it is all.
    fn entry(&self, at: &Place) -> Place {
        if self.from.holds(at) {
            return at.clone();
        }
        if !self.shown_in.holds(at) {
            return self.from.clone();
        }
        let below = at.as_str()[self.shown_in.as_str().len()..].trim_start_matches('/');
        // The first name is that of the copy, which has two.
        let below = below.split_once('/').map_or("", |(_, below)| below);
        under(&self.from, below).unwrap_or_else(|_| self.from.clone())
    }

    fn note(&self, at: &Place, side: Side, why: impl Into<Why>, words: Option<String>) {
        let mut failed = self.failed.borrow_mut();
        if failed.len() == FAILED {
            failed.pop();
        }
        failed.push(Failed {
            entry: self.entry(at),
            why: why.into(),
            side,
            words,
        });
    }

    /// Notes a failure of something that was done at `at` alone.
    fn at<T>(&self, at: &Place, done: Result<T, Trouble>) -> Result<T, Trouble> {
        if let Err(trouble) = done {
            let side = match self.from.holds(at) {
                true => Side::Source,
                false => Side::Target,
            };
            self.note(at, side, trouble, None);
        }
        done
    }

    /// Notes a failure of a copy from `from` to `to`, which can be about both. One more look at each
    /// says which it is, if it can be known.
    fn between(&self, from: &Place, to: &Place, done: Result<(), Trouble>) -> Result<(), Trouble> {
        let Err(trouble) = done else { return done };
        let source = || self.disk.look(from).is_err();
        let target = || to.parent().is_some_and(|to| self.disk.look(&to).is_err());
        let side = match trouble {
            Trouble::Full | Trouble::Exists => Side::Target,
            Trouble::NotPossible | Trouble::OtherVolume | Trouble::Cancelled => Side::Source,
            // What can be looked at can be read, and is there.
            Trouble::NotAllowed | Trouble::Gone if source() => Side::Source,
            Trouble::NotAllowed | Trouble::Gone => Side::Target,
            Trouble::Damaged | Trouble::NotAnswered => match (source(), target()) {
                (true, false) => Side::Source,
                (false, true) => Side::Target,
                _ => Side::Either,
            },
        };
        self.note(from, side, trouble, None);
        done
    }

    /// The entry `at` of the source, as `run` is to see it. Without a time nobody can see that a file
    /// changed. So once it has its copy it is compared with that, and if it is another one, its time
    /// is as it is, which `run` takes for a change.
    fn again(&self, at: &Place, found: (Kind, Meta)) -> Result<(Kind, Meta), Trouble> {
        let (kind, now) = found;
        if kind != Kind::File || now.mtime_ns != 0 {
            return Ok(found);
        }
        if self.given.get() {
            let below = &at.as_str()[self.from.as_str().len()..];
            let copy = under(&self.real, below).map_err(|_| Trouble::NotPossible)?;
            match (self.same)(at, &copy) {
                // The comparison can take long. What was written to a part that was read already is
                // seen by one more look, as far as it left a sign.
                Ok(true) => {
                    let again = self.at(at, self.disk.look(at))?;
                    if state(&again.1) != state(&now) {
                        return Ok(again);
                    }
                }
                Ok(false) => return Ok(found),
                Err(_) => {
                    self.note(at, Side::Either, Trouble::Damaged, None);
                    return Err(Trouble::Damaged);
                }
            }
        }
        Ok((kind, timed(now)))
    }

    /// Whether the source is a file that is not any more what it was when `copy` was made. If nobody
    /// can say, it is not: then the copy is all that is sure.
    fn file_changed(&self, copy: &Place) -> bool {
        let Some(old) = self.file else { return false };
        let Ok((kind, now)) = self.disk.look(&self.from) else {
            return false;
        };
        let no_time = kind == Kind::File && now.mtime_ns == 0;
        state(&now) != state(&old) || no_time && matches!((self.same)(&self.from, copy), Ok(false))
    }

    /// Notes what a look at `at`, which is not in the source, says about the copy or its folder.
    fn seen(&self, at: &Place, found: Result<(Kind, Meta), Trouble>) {
        let is_copy = at.parent().as_ref() == Some(&self.shown_in);
        let other = match found {
            Err(Trouble::Gone) if self.shown_in.holds(at) && *at != self.shown_in => {
                // After a copy that failed there is nothing, and why was noted.
                let failed = self.failed.borrow();
                let noted = failed.last().is_some_and(|last| {
                    last.why == Trouble::Gone.into() && last.entry == self.entry(at)
                });
                drop(failed);
                if !noted {
                    self.note(at, Side::Target, Trouble::Gone, Some(NOT_KEPT.into()));
                }
                return;
            }
            Err(trouble) => return self.note(at, Side::Target, trouble, None),
            Ok((_, now)) if *at == self.shown_in => {
                (now.id != self.folder_id).then_some("its folder is another one now")
            }
            // Once it has its name, `run` says that it is lost, and not that it changed.
            Ok((_, now)) if is_copy && *at != self.shown => {
                let copy = self.copy.get().unwrap_or(now.id);
                self.copy.set(Some(copy));
                (now.id != copy).then_some(NOT_KEPT)
            }
            // The answer to the rename can have been lost.
            Ok((_, now)) if *at == self.shown && Some(now.id) == self.copy.get() => {
                self.renamed.set(true);
                None
            }
            Ok(_) => None,
        };
        if let Some(words) = other {
            self.note(at, Side::Target, Why::Changed, Some(words.into()));
        }
    }

    /// The line for `at`, an entry of the source, which is left because of `why`. It has the path of
    /// the side that the reason is about, as it was typed.
    fn told(&self, from: &Path, to: &Path, at: &Place, why: Why) -> (PathBuf, String) {
        let failed = self.failed.borrow();
        let mut same = failed.iter().filter(|failed| failed.why == why);
        // What ends the whole move is the last thing that failed, wherever that was. One entry is
        // left for the first thing. What fails after that is the removal of the copy.
        let whole = *at == self.from;
        let noted = match whole {
            true => same.next_back(),
            false => same.find(|failed| failed.entry == *at),
        };
        let below = at.as_str().strip_prefix(self.from.as_str());
        let below = below.unwrap_or_default();
        let (from, to) = (typed(from, below), typed(to, below));
        let (no_answer, gone) = (Trouble::NotAnswered.into(), Trouble::Gone.into());
        match noted {
            _ if why == Why::Lost => (to, words(why)),
            // The removal of a copy looks until it is gone, so the source has the first word.
            _ if whole
                && why == gone
                && matches!(self.disk.look(&self.from), Err(Trouble::Gone)) =>
            {
                (from, words(why))
            }
            // No service was silent. `run` says this if it cannot know what is in the copy.
            None if why == no_answer => (to, "the copy could not be finished".into()),
            None if why == Why::Changed => (from, NOT_THE_SAME.into()),
            None => (from, words(why)),
            Some(Failed {
                side,
                words: Some(words),
                ..
            }) => match side {
                Side::Target => (to, words.clone()),
                _ => (from, words.clone()),
            },
            Some(Failed { side, .. }) => match (side, why) {
                (Side::Source, _) => (from, words(why)),
                (
                    Side::Target,
                    Why::Trouble(Trouble::NotPossible | Trouble::OtherVolume | Trouble::Cancelled),
                ) => (to, NOT_TAKEN.into()),
                (Side::Target, _) => (to, words(why)),
                (Side::Either, _) => {
                    let what = match why == no_answer {
                        true => "a file service does not answer",
                        false => "a disk has an error",
                    };
                    (from, format!("{what}, here or at {}", to.display()))
                }
            },
        }
    }
}

impl Disk for Target<'_> {
    /// Files puts what was in the home into the Trash. `mv` has none, and removes it: nothing that
    /// goes to another volume is on the one of this folder.
    fn home(&self) -> &Place {
        &self.folder
    }

    fn random(&self) -> Result<u64, Trouble> {
        let number = self.disk.random();
        if let Err(trouble) = number {
            // It is no fault of a disk.
            let words = Some("the system has no random number".into());
            self.note(&self.from, Side::Source, trouble, words);
        }
        number
    }

    fn look(&self, at: &Place) -> Result<(Kind, Meta), Trouble> {
        if *at == self.shown && !self.given.get() {
            return Err(Trouble::Gone);
        }
        // `run` asks whether the copy could go to the Trash one day. Here is none, and what the disk
        // has at that place is a folder like any other. Asked, it could give a false reason.
        if trash::protects_target(&self.folder, at) && !self.from.holds(at) {
            return Err(Trouble::NotPossible);
        }
        let found = self.disk.look(&self.real(at)?);
        if self.from.holds(at) {
            return self.again(at, self.at(at, found)?);
        }
        self.seen(at, found);
        let (kind, now) = found?;
        match kind {
            Kind::File if now.mtime_ns == 0 => Ok((kind, timed(now))),
            _ => Ok((kind, now)),
        }
    }

    fn names(&self, at: &Place, each: &mut dyn FnMut(&str) -> bool) -> Result<(), Trouble> {
        self.at(at, self.disk.names(&self.real(at)?, each))
    }

    fn make_folder(&self, at: &Place, mode: u16) -> Result<(), Trouble> {
        self.at(at, self.disk.make_folder(&self.real(at)?, mode))
    }

    fn copy_file(
        &self,
        from: &Place,
        to: &Place,
        cancel: &AtomicBool,
        moved: &mut dyn FnMut(u64),
    ) -> Result<(), Trouble> {
        let to = self.real(to)?;
        self.between(from, &to, self.disk.copy_file(from, &to, cancel, moved))
    }

    fn copy_link(&self, from: &Place, to: &Place) -> Result<(), Trouble> {
        let to = self.real(to)?;
        self.between(from, &to, self.disk.copy_link(from, &to))
    }

    /// The one call that replaces something, and the only name that is given. For any other one the
    /// answer is that of Sumi's services, so that a test on a Mac does not pass with it.
    fn rename_new(&self, from: &Place, to: &Place) -> Result<(), Trouble> {
        if *to != self.shown {
            return Err(Trouble::NotPossible);
        }
        let part = self.real(from)?;
        // A file that was written meanwhile can have a copy with something old and something new in
        // it. It must not take the place of a good one.
        if self.file_changed(&part) {
            let words = Some(words(Why::Changed));
            self.note(&self.from, Side::Source, Trouble::NotPossible, words);
            return Err(Trouble::NotPossible);
        }
        // From here on `real` can have the copy, also if no answer comes.
        self.given.set(true);
        (self.replace)(&part, &self.real).map_err(|e| {
            let (trouble, side) = match e.kind() {
                ErrorKind::PermissionDenied => (Trouble::NotAllowed, Side::Target),
                ErrorKind::StorageFull => (Trouble::Full, Side::Target),
                ErrorKind::NotFound => (Trouble::Gone, Side::Target),
                // The two do not fit. Within one volume this is said of the source.
                // Not `Exists`: for that `run` would try again and again.
                ErrorKind::AlreadyExists
                | ErrorKind::DirectoryNotEmpty
                | ErrorKind::IsADirectory
                | ErrorKind::NotADirectory
                | ErrorKind::InvalidInput
                | ErrorKind::CrossesDevices
                | ErrorKind::Unsupported => (Trouble::NotPossible, Side::Source),
                _ => (Trouble::NotAnswered, Side::Target),
            };
            self.note(&self.from, side, trouble, Some(reason(&e)));
            trouble
        })?;
        self.renamed.set(true);
        Ok(())
    }

    fn set(&self, at: &Place, mode: Option<u16>, mtime_ns: Option<u64>) -> Result<(), Trouble> {
        let time = mtime_ns.map(|ns| if ns == NO_TIME { 0 } else { ns });
        self.at(at, self.disk.set(&self.real(at)?, mode, time))
    }

    /// Only the Trash needs this and [`read`](Disk::read): for its records.
    fn write_new(&self, _: &Place, _: &[u8]) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    fn read(&self, _: &Place, _: usize) -> Result<Vec<u8>, Trouble> {
        Err(Trouble::NotPossible)
    }

    fn sync(&self, at: &Place) -> Result<(), Trouble> {
        self.at(at, self.disk.sync(&self.real(at)?))
    }

    fn remove_file(&self, at: &Place) -> Result<(), Trouble> {
        self.at(at, self.disk.remove_file(&self.real(at)?))
    }

    fn remove_folder(&self, at: &Place) -> Result<(), Trouble> {
        self.at(at, self.disk.remove_folder(&self.real(at)?))
    }
}

#[cfg(test)]
mod tests;
