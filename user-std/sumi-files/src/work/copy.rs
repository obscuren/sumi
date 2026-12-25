//! Copy and move.
//!
//! A copy is made in the folder that it goes to, under a name of its own, such as
//! `.report.txt.part-5d0c2f19a7e3b846`. The number is a random one: a service that ends can bring an
//! older copy back to the name that it had, and that must not be taken for the new one. The copy
//! gets its real name in one step, and only when all that is in it was looked for on a disk that
//! cannot lose it any more. So half a file never has a real name, whoever ends and whenever. If the
//! machine stops, a `.part-` is left. Nothing here takes one away that it did not make.
//!
//! That look is needed because a service can end and begin again. Then it has lost its last changes,
//! though it said that they were done. `Run::carry` has the order of the steps.
use super::{
    CANCELLED, Done, FULL, Held, Item, Named, Run, Side, TRIES, Why, is_folder,
    remove::Whose,
    trash::InTrash,
    tree::{Marks, Next, Tally, Walk},
};
use crate::{
    list::{Identity, Kind, Trouble},
    name,
    place::Place,
};
use sumi_proto::NAME_MAX;

/// The mode of a folder that is being filled, or emptied again.
const OPEN_FOLDER: u16 = 0o700;
/// What its owner may do with a copy in any case. This user could read the source, perhaps with the
/// right of others, and has to find the copy again.
const READ_FILE: u16 = 0o400;
const READ_FOLDER: u16 = 0o500;

/// The first thing that is copied counts as in this folder and without a name, as the copy gets
/// another one.
const NOWHERE: Identity = Identity {
    service: 0,
    file: 0,
};

/// The name under which the copy of `name` is made. It is cut between two letters so that it fits.
fn part(name: &str, number: u64) -> String {
    let end = format!(".part-{number:x}");
    let start = name.floor_char_boundary(NAME_MAX - 1 - end.len());
    format!(".{}{end}", &name[..start])
}

/// Whether nothing more can be done for this item. After [`Trouble::NotAnswered`] half a file can be
/// in the copy.
fn ends(why: Why) -> bool {
    why == CANCELLED || why == FULL || why == Why::TooMany || why == Trouble::NotAnswered.into()
}

/// What was copied, so that it can be known again: to look whether it changed, to take the source
/// away, or to take the copy away.
struct Copy {
    from: Place,
    /// Where the copy is now, and what it is.
    to: Item,
    /// All that was copied, as it was before. Only a move needs it.
    source: Option<Marks>,
    /// All that was made, and the state in which `to` itself is.
    made: Marks,
    state: u64,
    /// Where a file is below `to`, if there is one, and whether there is something besides folders.
    file: Option<String>,
    only_folders: bool,
    /// Why a file could not be copied. Half of it was removed perhaps, and a service that ends can
    /// bring that back.
    half: Option<Why>,
    /// Whether everything is in it. What is not is in the outcome.
    whole: bool,
    /// What became of the source.
    source_now: Source,
}

/// Where the source of a copy is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Source {
    /// In its place, and nothing of it went.
    Whole,
    Trashed(InTrash),
    /// In the Trash, though it changed and should not be there.
    Elsewhere(InTrash),
    /// It is gone for good, or a part of it, or nobody knows.
    Removed,
}

impl Copy {
    /// Where the first file in it is now.
    fn first_file(&self) -> Result<Option<Place>, Why> {
        let Some(below) = &self.file else {
            return Ok(None);
        };
        Ok(Some(self.to.place.below(below)?))
    }
}

/// A folder that is being filled.
#[derive(Clone, Copy)]
struct Filled {
    id: Identity,
    /// The mode that it gets at the end.
    mode: u16,
    /// What was made in it and is finished.
    made: Tally,
}

/// What was made of an entry.
enum Made {
    /// A folder, which is empty now.
    Folder(Filled),
    /// Anything else, with its state.
    Whole(u64),
}

/// A folder that is looked through once more.
#[derive(Default)]
struct Seen {
    known: Tally,
    /// Something in it was told already.
    told: bool,
}

impl Run<'_> {
    pub(super) fn copy(&mut self, item: &Item, to: &Item) -> Result<(), Why> {
        let (source, mode) = self.source(item, to)?;
        self.carry(item, &source, mode, to, false)
    }

    pub(super) fn move_to(&mut self, item: &Item, to: &Item) -> Result<(), Why> {
        self.movable(item)?;
        let (source, mode) = self.source(item, to)?;
        let own = item.place.name().ok_or(Trouble::NotPossible)?;
        match self.side(&to.place.join(own)?) {
            // It is there already.
            Ok((now, _)) if now.item.id == item.id => return Ok(()),
            // Perhaps it is. The person would be asked whether it may replace itself.
            Err(Trouble::NotAnswered) => return Err(Trouble::NotAnswered.into()),
            _ => {}
        }
        if item.id.service != to.id.service {
            return self.carry(item, &source, mode, to, true);
        }
        let name = self.name_in(&source, &to.place)?;
        let (now, held) = self.give_name(&source, item, to, name)?;
        self.note_renamed(item, &now);
        self.has_new_name(item.place.clone(), &now, held);
        Ok(())
    }

    /// Makes a copy of `item` in the folder `to`. If it `moves`, `item` goes at the end. Each step
    /// relies on those before it, so none can change its place.
    fn carry(
        &mut self,
        item: &Item,
        source: &Side,
        mode: u16,
        to: &Item,
        moves: bool,
    ) -> Result<(), Why> {
        let name = self.name_in(source, &to.place)?;
        self.can_go_later(to, &to.place.join(&name.text)?);
        let mut copy = self.copy_whole(source, mode, to, moves)?;
        let part = copy.to.place.clone();
        // What is there after `make_safe` stays there, so what is looked for then is whole for good.
        let named = self
            .make_safe(&copy)
            .and_then(|()| self.all_there(&copy, true))
            .and_then(|()| self.give_name(source, &copy.to, to, name));
        let (made, held) = match named {
            Ok((made, held)) => {
                copy.to = made.item.clone();
                (made, held)
            }
            Err(why) => {
                self.take_back(&copy);
                let why = self.gone_with(to, why);
                if copy.file.is_none() && copy.half == Some(why) {
                    // Nothing could make the copy safe, and the files that are why were told.
                    let left = &mut self.outcome.left;
                    left.insert(self.first, (item.place.clone(), why));
                    return Ok(());
                }
                return Err(why);
            }
        };
        // From here on the copy is a file of this user like any other. What goes wrong now leaves
        // both.
        let told = self.told();
        let ended = if moves && copy.whole {
            // The name has to be safe too before the source goes.
            self.make_safe(&copy)
                .and_then(|()| self.has_name(&copy))
                .and_then(|()| self.look_again(&mut copy))
                .and_then(|()| self.put_away(item, &mut copy))
        } else {
            self.has_name(&copy)
        };
        if let Err(why) = ended {
            self.leave(item.place.clone(), why);
        }
        let stays = self.told() != told || moves && !copy.whole;
        if stays && !matches!(copy.source_now, Source::Elsewhere(_)) {
            self.tell_both(item, &copy.to);
        }
        if ended != Err(Why::Lost) {
            self.note_copy(item, &copy, made, moves);
        }
        if ended == Err(Why::Lost) {
            self.take_unnamed(&copy, part);
            if let Some(held) = held {
                self.give_back(held, &copy.to.place);
            }
        } else {
            self.named.push(Named {
                item: Some(item.place.clone()),
                number: self.progress.done,
                file: copy.first_file().ok().flatten(),
                now: copy.to,
                before: Some(part),
                held,
                later: None,
                done: true,
            });
        }
        Ok(())
    }

    /// Notes what was done with `item`, as far as it can be undone.
    fn note_copy(&mut self, item: &Item, copy: &Copy, made: Side, moves: bool) {
        match copy.source_now {
            // The copy stays in any case, but then one has to hear of it.
            Source::Trashed(held) | Source::Elsewhere(held) => {
                self.notes.moved = true;
                self.notes.add(self.progress.done, Done::Made(made));
                let from = item.place.clone();
                let done = Done::Trashed { from, item: held };
                self.notes.add(self.progress.done, done);
            }
            // A thing that is in two places was only copied, whatever was asked for.
            Source::Whole if !moves || self.both.get(&copy.to.place) == Some(&item.place) => {
                self.note_made(made);
            }
            // Without the copy, something would be nowhere but in the Trash.
            _ => self.notes.no_way_back(self.progress.done),
        }
    }

    fn tell_both(&mut self, item: &Item, copy: &Item) {
        if self.perhaps(copy) {
            self.both.insert(copy.place.clone(), item.place.clone());
        }
    }

    /// Looks at what is to be copied or moved, and whether it can go into `to`.
    fn source(&self, item: &Item, to: &Item) -> Result<(Side, u16), Why> {
        let (source, mode) = self.same(item)?;
        self.same_folder(to)?;
        if is_folder(source.kind) && self.within(&to.place, item.id)? {
            return Err(Why::IntoItself);
        }
        Ok((source, mode))
    }

    /// Makes a copy of `source` in the folder `to`, under a name for the time being. With `moves`
    /// files keep their time, and only what is on the source's volume is copied.
    ///
    /// What cannot be copied is left out and told. After an error there is no copy, or the outcome
    /// says where it is.
    fn copy_whole(
        &mut self,
        source: &Side,
        mode: u16,
        to: &Item,
        moves: bool,
    ) -> Result<Copy, Why> {
        self.same_folder(to)?;
        let from = &source.item.place;
        let own = from.name().ok_or(Trouble::NotPossible)?;
        let mut tries = 1;
        let place = loop {
            let place = to.place.join(&part(own, self.number()?))?;
            match self.make(source, &place) {
                Err(Why::Trouble(Trouble::Exists)) if tries < TRIES => tries += 1,
                Err(why) => {
                    // Perhaps it was made all the same, or there was no room to take it away. But
                    // what had the name before is somebody else's.
                    if why != Trouble::Exists.into() {
                        self.unfinished(place, None);
                    }
                    return Err(why);
                }
                Ok(()) => break place,
            }
        };
        // Whatever cannot be known again cannot be the copy.
        let id = match self.made_id(&place, to.id.service) {
            Ok(id) => id,
            Err(why) => {
                self.unfinished(place, None);
                return Err(self.gone_with(to, why));
            }
        };
        let mut copy = Copy {
            from: from.clone(),
            to: Item { place, id },
            source: moves.then(|| Marks::new(true)),
            made: Marks::new(false),
            state: 0,
            file: None,
            only_folders: true,
            half: None,
            whole: true,
            source_now: Source::Whole,
        };
        if let Err(why) = self.fill(&mut copy, source, mode) {
            self.take_back(&copy);
            return Err(self.gone_with(to, why));
        }
        Ok(copy)
    }

    /// The number for the name of a copy. No two copies have the same, whoever makes them.
    fn number(&mut self) -> Result<u64, Trouble> {
        self.number.take().map_or_else(|| self.disk.random(), Ok)
    }

    /// The better reason than `why`, if what went is not the source or the copy but the folder `to`
    /// with the copy in it.
    fn gone_with(&self, to: &Item, why: Why) -> Why {
        let gone = why == Trouble::Gone.into() || why == Why::Lost;
        match gone.then(|| self.same_folder(to)) {
            Some(Err(folder)) => folder,
            _ => why,
        }
    }

    /// Makes something new at `to` with what is in `source`. A folder stays empty at first.
    fn make(&mut self, source: &Side, to: &Place) -> Result<(), Why> {
        let from = &source.item.place;
        match source.kind {
            Kind::Folder | Kind::App => self.disk.make_folder(to, OPEN_FOLDER)?,
            Kind::File => {
                let (progress, tell) = (&mut self.progress, &mut self.tell);
                let mut moved = |bytes| {
                    progress.bytes += bytes;
                    tell(*progress);
                };
                self.disk.copy_file(from, to, self.cancel, &mut moved)?;
            }
            Kind::Link => self.disk.copy_link(from, to)?,
            Kind::Other => return Err(Trouble::NotPossible.into()),
        }
        Ok(())
    }

    /// The identity of what was made at `at`, which is to be on the volume `service`. Only a name
    /// that nothing had before says that it is that.
    fn made_id(&self, at: &Place, service: u64) -> Result<Identity, Why> {
        let (new, _) = self.side(at)?;
        if new.item.id.service != service {
            return Err(Trouble::NotPossible.into());
        }
        Ok(new.item.id)
    }

    /// Something is not in the copy as it should be.
    fn miss(&mut self, copy: &mut Copy, at: Place, why: impl Into<Why>) {
        copy.whole = false;
        self.leave(at, why);
    }

    /// Copies everything into the copy that was begun. A folder gets its mode when nothing more
    /// comes into it.
    fn fill(&mut self, copy: &mut Copy, source: &Side, mode: u16) -> Result<(), Why> {
        let mut to = copy.to.place.clone();
        let mut from = Walk::new(copy.from.clone());
        if let Some(marks) = &mut copy.source {
            marks.see(NOWHERE, "", source)?;
        }
        let first = match self.made(copy, NOWHERE, source, mode, &to)? {
            Made::Folder(first) => first,
            Made::Whole(state) => {
                copy.state = state;
                return Ok(());
            }
        };
        from.enter(self.disk, source.item.id, first)?;
        while let Some(next) = from.next() {
            if self.cancelled() {
                return Err(CANCELLED);
            }
            match next {
                Next::Entry => {}
                Next::TooLong => {
                    self.miss(copy, from.at.clone(), name::Bad::TooLong);
                    continue;
                }
                Next::End(open) => {
                    if let Some(source) = &mut copy.source {
                        source.see_all(open.id, open.names.len())?;
                    }
                    let state = self.close(copy, &from.at, &to, open.note)?;
                    match from.folder() {
                        Some(around) => around.note.made.add(state),
                        None => copy.state = state,
                    }
                    to = to.parent().unwrap_or(to);
                    continue;
                }
            }
            let at = from.at.clone();
            let (Some(folder), Some(name)) = (from.folder(), at.name()) else {
                return Err(Trouble::NotPossible.into());
            };
            match self.copy_one(copy, folder.id, &mut folder.note, name, &at, &to) {
                Ok(None) => {}
                Ok(Some((id, new))) => {
                    to = to.join(name)?;
                    if let Err(why) = from.enter(self.disk, id, new) {
                        if ends(why) {
                            return Err(why);
                        }
                        self.miss(copy, at.clone(), why);
                        let state = self.close(copy, &at, &to, new)?;
                        if let Some(around) = from.folder() {
                            around.note.made.add(state);
                        }
                        to = to.parent().unwrap_or(to);
                    }
                }
                Err(why) if ends(why) => return Err(why),
                Err(why) => self.miss(copy, at, why),
            }
        }
        Ok(())
    }

    /// Copies `from`, an entry of `folder`, into the folder `to`. If it is a folder itself, it is
    /// empty now, and what comes back says which one is to be read.
    fn copy_one(
        &mut self,
        copy: &mut Copy,
        folder: Identity,
        into: &mut Filled,
        name: &str,
        from: &Place,
        to: &Place,
    ) -> Result<Option<(Identity, Filled)>, Why> {
        name::check(name)?;
        let (source, mode) = self.side(from)?;
        let id = source.item.id;
        // A mount can show the folder that the copy is made in.
        if id == copy.to.id {
            return Err(Why::IntoItself);
        }
        // Without an identity nobody could say later whether it is still the same. And what is on
        // another volume only shows in this folder: it does not move with it.
        if id.service == 0 || (copy.source.is_some() && id.service != folder.service) {
            return Err(Trouble::NotPossible.into());
        }
        let to = to.join(name)?;
        // What is made has to get its mark, or nobody could take it away again.
        copy.made.room()?;
        if let Some(marks) = &mut copy.source {
            marks.see(folder, name, &source)?;
        }
        match self.make(&source, &to) {
            Ok(()) => {}
            Err(why) if ends(why) || why == Trouble::Exists.into() => return Err(why),
            Err(why) => {
                if source.kind == Kind::File {
                    copy.half = Some(why);
                }
                // What could not be taken away again must not get a name with the rest.
                if self.side(&to) != Err(Trouble::Gone) {
                    return Err(Trouble::NotAnswered.into());
                }
                return Err(why);
            }
        }
        match self.made(copy, into.id, &source, mode, &to)? {
            Made::Folder(new) => Ok(Some((id, new))),
            Made::Whole(state) => {
                into.made.add(state);
                Ok(None)
            }
        }
    }

    /// Writes down what was made of `source` at `to` in the folder `into`, and gives a file its mode
    /// and time.
    fn made(
        &mut self,
        copy: &mut Copy,
        into: Identity,
        source: &Side,
        mode: u16,
        to: &Place,
    ) -> Result<Made, Why> {
        let name = if into == NOWHERE {
            ""
        } else {
            to.name().unwrap_or_default()
        };
        // What is there and cannot be looked at can be half a file, so this is the end too.
        let (new, new_mode) = self.side(to).map_err(|trouble| match trouble {
            Trouble::Gone => trouble,
            _ => Trouble::NotAnswered,
        })?;
        let id = new.item.id;
        if id.service != copy.to.id.service {
            return Err(Trouble::NotPossible.into());
        }
        if is_folder(new.kind) != is_folder(source.kind) {
            // Somebody was faster, and this is not what was made.
            return Err(Why::Changed);
        }
        let from = &source.item.place;
        // A service that ended has perhaps kept half of it, and half a file must not get a name.
        if source.kind == Kind::File && new.size < source.size {
            copy.half = Some(Why::Changed);
            return Err(match self.disk.remove_file(to) {
                Ok(()) | Err(Trouble::Gone) => Why::Changed,
                Err(Trouble::Full) => FULL,
                // This is the end of the whole copy.
                Err(_) => Trouble::NotAnswered.into(),
            });
        }
        copy.made.see(into, name, &new)?;
        copy.only_folders &= is_folder(new.kind);
        if is_folder(new.kind) {
            return Ok(Made::Folder(Filled {
                id,
                mode: mode | READ_FOLDER,
                made: Tally::default(),
            }));
        }
        let moves = copy.source.is_some();
        let mut state = (new_mode, moves.then_some(new.mtime_ns));
        if source.kind == Kind::File {
            if copy.file.is_none() {
                let below = to.as_str().strip_prefix(copy.to.place.as_str());
                copy.file = below.map(str::to_owned);
            }
            if new.size == source.size {
                let time = moves.then_some(source.mtime_ns);
                state = self.set(copy, from, to, mode | READ_FILE, time)?;
            } else {
                // Somebody writes it, a log perhaps. It is of use all the same.
                self.miss(copy, from.clone(), Why::Changed);
            }
        }
        Ok(Made::Whole(copy.made.state(id, state.0, state.1)))
    }

    /// Gives the copy of `from` its mode, and a time if there is one, and says which it has now. If
    /// that cannot be, it is told and not the end.
    fn set(
        &mut self,
        copy: &mut Copy,
        from: &Place,
        to: &Place,
        mode: u16,
        time: Option<u64>,
    ) -> Result<(u16, Option<u64>), Why> {
        match self.disk.set(to, Some(mode), time).map_err(Why::from) {
            Err(why) if ends(why) => Err(why),
            Err(why) => {
                self.miss(copy, from.clone(), why);
                Ok(self.side(to).map_or((mode, time), |(now, mode)| {
                    (mode, time.map(|_| now.mtime_ns))
                }))
            }
            Ok(()) => Ok((mode, time)),
        }
    }

    /// Nothing more comes into `folder`, the copy `to` of `from`. It gets its mode, and what comes
    /// back is its state.
    fn close(
        &mut self,
        copy: &mut Copy,
        from: &Place,
        to: &Place,
        folder: Filled,
    ) -> Result<u64, Why> {
        copy.made.see_all(folder.id, folder.made)?;
        let mut mode = folder.mode;
        if mode != OPEN_FOLDER {
            (mode, _) = self.set(copy, from, to, mode, None)?;
        }
        Ok(copy.made.state(folder.id, mode, None))
    }

    /// Takes a copy away that got no name, but nothing that somebody else put into it.
    fn take_back(&mut self, copy: &Copy) {
        self.remove(&copy.to.place, &Whose::Copy(&copy.made));
        self.unfinished(copy.to.place.clone(), Some(copy.to.id));
    }

    /// The copy had its name, but is not where it was. If the service gave it back the one for the
    /// time being, it is taken away there.
    fn take_unnamed(&mut self, copy: &Copy, part: Place) {
        self.remove(&part, &Whose::Copy(&copy.made));
        self.unfinished(part, Some(copy.to.id));
    }

    /// Tells of the copy `id` if it is still at `at`, or without an `id` of whatever is there.
    pub(super) fn unfinished(&mut self, at: Place, id: Option<Identity>) {
        let there = match id {
            Some(id) => self.perhaps(&Item {
                place: at.clone(),
                id,
            }),
            None => !matches!(self.side(&at), Err(Trouble::Gone)),
        };
        if there {
            self.outcome.unfinished.push(at);
        }
    }

    /// Looks whether the source is still what was copied. A folder tells nothing about what is in
    /// it, so every entry is looked at, and every folder for new ones. What is different is told.
    fn look_again(&mut self, copy: &mut Copy) -> Result<(), Why> {
        let Some(marks) = copy.source.take() else {
            return Ok(());
        };
        let at = copy.from.clone();
        let looked = self.look_through(copy, &marks, &at);
        copy.source = Some(marks);
        looked
    }

    /// Looks whether what is at `at` is what was copied. It is the source, which can be in the Trash
    /// already.
    fn look_through(&mut self, copy: &mut Copy, marks: &Marks, at: &Place) -> Result<(), Why> {
        let mut walk = Walk::new(at.clone());
        let mut next = Some(Next::<Seen>::Entry);
        while let Some(now) = next {
            let wrong = match now {
                Next::Entry => match self.look_in(&mut walk, marks, false) {
                    Ok(Some(_)) => None,
                    Ok(None) => Some(Why::Changed),
                    Err(why) if why == Trouble::NotAnswered.into() => return Err(why),
                    Err(why) => Some(why),
                },
                Next::TooLong if *at == copy.from => Some(Why::Changed),
                // The path of the Trash can be longer than that of the source.
                Next::TooLong => Some(name::Bad::TooLong.into()),
                Next::End(open) => {
                    // Something that was there is not.
                    let less = !open.note.told && !marks.knows_all(open.id, open.note.known.count);
                    less.then_some(Why::Changed)
                }
            };
            if let Some(why) = wrong {
                // A person knows it by its old place, to which it goes back.
                let below = walk
                    .at
                    .as_str()
                    .strip_prefix(at.as_str())
                    .unwrap_or_default();
                let at = copy.from.below(below).unwrap_or_else(|_| walk.at.clone());
                self.miss(copy, at, why);
                if let Some(folder) = walk.folder() {
                    folder.note.told = true;
                }
            }
            next = walk.next();
        }
        Ok(())
    }

    /// Looks at the entry where `walk` is, and goes into it if it is a folder. Its state comes back,
    /// with the time of a file if `times` says so. `None`: it is not in `marks`.
    fn look_in(
        &self,
        walk: &mut Walk<Seen>,
        marks: &Marks,
        times: bool,
    ) -> Result<Option<u64>, Why> {
        let (now, mode) = self.side(&walk.at)?;
        if !known(walk, marks, &now) {
            return Ok(None);
        }
        let folder = is_folder(now.kind);
        let time = (times && !folder).then_some(now.mtime_ns);
        let state = marks.state(now.item.id, mode, time);
        let around = if folder {
            walk.enter(self.disk, now.item.id, Seen::default())?;
            walk.around()
        } else {
            walk.folder()
        };
        if let Some(around) = around {
            around.note.known.add(state);
        }
        Ok(Some(state))
    }

    /// Waits until the copy would be there after a loss of power, and after a restart of its
    /// service. One file is enough, as a service brings all that was done before to the disk with
    /// it. Without one nothing can be done, so then half a file could still come back, and the copy
    /// is of no use.
    fn make_safe(&self, copy: &Copy) -> Result<(), Why> {
        let Some(file) = copy.first_file()? else {
            return copy.half.map_or(Ok(()), Err);
        };
        let safe = self.disk.sync(&file);
        safe.map_err(|trouble| lost(trouble.into()))
    }

    /// Looks whether everything that was made is in the copy, with its mode, and in a move with its
    /// time. What somebody else put there since does not matter, but if half a file was removed, it
    /// can be that.
    fn all_there(&self, copy: &Copy, can_cancel: bool) -> Result<(), Why> {
        let (made, times) = (&copy.made, copy.source.is_some());
        let mut walk = Walk::new(copy.to.place.clone());
        if self.look_in(&mut walk, made, times).map_err(lost)? != Some(copy.state) {
            return Err(Why::Lost);
        }
        while let Some(next) = walk.next() {
            if can_cancel && self.cancelled() {
                return Err(CANCELLED);
            }
            match next {
                Next::Entry => match self.look_in(&mut walk, made, times) {
                    Ok(Some(_)) => {}
                    Err(why) if ends(why) => return Err(why),
                    _ if copy.half.is_some() => return Err(Why::Lost),
                    // If one of ours is not there, the folder has less of them than it should.
                    _ => {}
                },
                Next::TooLong => {}
                Next::End(open) if made.knows_all(open.id, open.note.known) => {}
                Next::End(_) => return Err(Why::Lost),
            }
        }
        Ok(())
    }

    /// Looks whether the copy still has its name. That is all that can be lost by now, as the rest
    /// was safe before. But [`make_safe`](Self::make_safe) does nothing for folders alone, so there
    /// everything is looked for again.
    fn has_name(&self, copy: &Copy) -> Result<(), Why> {
        if copy.file.is_none() {
            return self.all_there(copy, false);
        }
        self.same(&copy.to).map(drop).map_err(lost)
    }

    /// Takes the source away, if it is still what was copied.
    fn put_away(&mut self, item: &Item, copy: &mut Copy) -> Result<(), Why> {
        if !copy.whole {
            return Ok(());
        }
        // A link alone could be lost with the power.
        if copy.file.is_none() && !copy.only_folders {
            return Err(Trouble::NotPossible.into());
        }
        let Some(marks) = copy.source.take() else {
            return Ok(());
        };
        // What was in the home can come back from the Trash.
        let (_, home) = self.disk.look(self.disk.home())?;
        if home.id.service == item.id.service {
            return self.trash_source(item, copy, &marks);
        }
        if self.remove(&item.place, &Whose::Source(&marks)).went {
            copy.source_now = Source::Removed;
        }
        Ok(())
    }

    /// Puts the source into the Trash. While it was looked at, something can have come into a part
    /// that was looked at already. In the Trash nobody finds it any more, so what one more look says
    /// there stays true. If something is different, it goes back.
    fn trash_source(&mut self, item: &Item, copy: &mut Copy, marks: &Marks) -> Result<(), Why> {
        let old = match self.put(item) {
            // It is about the source, and not about the copy.
            Err(Why::Lost) => return Err(Why::Changed),
            old => old?.item,
        };
        let id = self.number_of(&old).ok_or(Trouble::NotPossible)?;
        let held = InTrash { id, what: old.id };
        let told = self.told();
        let looked = self.look_through(copy, marks, &old.place);
        if looked.is_ok() && self.told() == told {
            copy.source_now = Source::Trashed(held);
            return Ok(());
        }
        let old = Held {
            item: old,
            copy_of: None,
        };
        if !self.give_back(old, &item.place) {
            copy.source_now = Source::Elsewhere(held);
        }
        looked
    }
}

/// Whether `now`, which is where `walk` is, is in `marks`.
pub(super) fn known<T>(walk: &mut Walk<T>, marks: &Marks, now: &Side) -> bool {
    match walk.folder().map(|open| open.id) {
        Some(folder) => marks.knows(folder, walk.at.name().unwrap_or_default(), now),
        None => marks.knows(NOWHERE, "", now),
    }
}

/// What it means if the copy, which was there, is not.
pub(super) fn lost(why: Why) -> Why {
    if why == Trouble::Gone.into() || why == Why::Changed {
        Why::Lost
    } else {
        why
    }
}
