//! Taking things away for good: a copy that is not finished, a source that has no Trash, and what a
//! person said may be deleted.
//!
//! Each entry is looked at right before it is removed, and only an empty folder goes. So what comes
//! into a folder meanwhile stays, and the folders that hold it stay too. The removal goes by name:
//! between that look and the removal another program can put something else there, and that is
//! removed instead. A file service has no request yet that closes this gap.
use super::{
    CANCELLED, FULL, Item, Run, Why,
    copy::known,
    is_folder,
    trash::{self, InTrash},
    tree::{Marks, Next, Walk},
};
use crate::{
    list::{Identity, Trouble},
    name::Bad,
    place::Place,
};

/// What its owner needs to empty a folder.
const OPEN_FOLDER: u16 = 0o700;

/// What may be removed.
pub(super) enum Whose<'a> {
    /// The copy, which was made here. Its folders can be closed already, and nothing is told.
    Copy(&'a Marks),
    /// The source of a move.
    Source(&'a Marks),
    /// The thing with this identity and all that is in it on its volume, as a person said so.
    Chosen(Identity),
}

/// How far a removal came.
#[derive(Default)]
pub(super) struct Removed {
    /// Something went, or nobody knows.
    pub went: bool,
    /// Why it was given up.
    end: Option<Why>,
}

impl Run<'_> {
    /// Deletes `item` for good.
    pub(super) fn delete(&mut self, item: &Item) -> Result<(), Why> {
        self.asking(item.id.service, |run| run.delete_it(item))
    }

    fn delete_it(&mut self, item: &Item) -> Result<(), Why> {
        self.movable(item)?;
        let (now, _) = self.same(item)?;
        // It can have a second place, and this is for good.
        if is_folder(now.kind) && self.within(self.disk.home(), item.id)? {
            return Err(Why::Protected);
        }
        self.remove_chosen(item)
    }

    /// Deletes things in the Trash for good. If it is empty then, what else was left there goes too.
    pub(super) fn delete_trashed(&mut self, items: Vec<InTrash>) {
        let home = self.disk.home();
        self.each(
            items,
            |item| item.id.place(home),
            |run, item| run.asking(item.what.service, |run| run.delete_held(item)),
        );
        // What is left there harms nobody, and goes the next time.
        let _ = trash::sweep(self.disk, self.cancel);
    }

    fn delete_held(&mut self, item: &InTrash) -> Result<(), Why> {
        let (held, _) = trash::find(self.disk, item)?;
        let told = self.told();
        self.remove_chosen(&held.item)?;
        if self.told() == told {
            // The item is gone, whatever became of its record.
            let _ = trash::clear(self.disk, item.id);
        }
        Ok(())
    }

    fn remove_chosen(&mut self, item: &Item) -> Result<(), Why> {
        // Then nobody knows how much of it is still there, so the item is told and no part of it.
        let end = self.remove(&item.place, &Whose::Chosen(item.id)).end;
        end.map_or(Ok(()), Err)
    }

    /// Removes what is in `root`, as far as `whose` says that it may go, and then `root`. What may
    /// not stays, and so do the folders that it is in.
    pub(super) fn remove(&mut self, root: &Place, whose: &Whose) -> Removed {
        let mut removed = Removed::default();
        let mut walk = Walk::new(root.clone());
        let mut next = Some(Next::Entry);
        while let Some(now) = next {
            if matches!(whose, Whose::Chosen(_)) && self.cancelled() {
                removed.end = Some(CANCELLED);
                return removed;
            }
            // Whether something in a folder that ends had to stay. That was told already.
            let mut stays = false;
            let gone = match now {
                Next::Entry => self.remove_one(&mut walk, whose, &mut removed.went),
                Next::TooLong if matches!(whose, Whose::Chosen(_)) => Err(Bad::TooLong.into()),
                Next::TooLong => Err(Why::Changed),
                Next::End(open) if open.note => {
                    stays = true;
                    Ok(())
                }
                Next::End(open) => self.remove_folder(&walk.at, open.id, &mut removed.went),
            };
            if let Err(why) = gone {
                stays = true;
                if !matches!(whose, Whose::Copy(_)) {
                    self.leave(walk.at.clone(), why);
                }
                // Every other one would wait for an answer too, or needs the same room.
                if why == Trouble::NotAnswered.into() || why == FULL {
                    removed.end = Some(why);
                    return removed;
                }
            }
            if stays && let Some(folder) = walk.folder() {
                folder.note = true;
            }
            next = walk.next();
        }
        removed
    }

    /// Removes the entry where `walk` is, or goes into it if it is a folder.
    fn remove_one(&self, walk: &mut Walk<bool>, whose: &Whose, went: &mut bool) -> Result<(), Why> {
        let (now, mode) = match self.side(&walk.at) {
            Ok(now) => now,
            // Somebody else was faster.
            Err(Trouble::Gone) => return Ok(()),
            Err(trouble) => return Err(trouble.into()),
        };
        let id = now.item.id;
        match whose {
            Whose::Copy(marks) | Whose::Source(marks) => {
                if !known(walk, marks, &now) {
                    return Err(Why::Changed);
                }
            }
            Whose::Chosen(chosen) => match walk.folder() {
                None if id != *chosen => return Err(Why::Changed),
                // It only shows in this folder, and nobody asked about another volume.
                Some(_) if id.service != chosen.service => {
                    return Err(Trouble::NotPossible.into());
                }
                _ => {}
            },
        }
        if !is_folder(now.kind) {
            return went_away(self.disk.remove_file(&walk.at), went);
        }
        if !matches!(whose, Whose::Source(_)) && mode & OPEN_FOLDER != OPEN_FOLDER {
            match self.disk.set(&walk.at, Some(OPEN_FOLDER), None) {
                // Somebody else's. It can be empty, and then it goes all the same.
                Err(Trouble::NotAllowed) if matches!(whose, Whose::Chosen(_)) => {}
                set => set?,
            }
        }
        walk.enter(self.disk, id, false)
    }

    fn remove_folder(&self, at: &Place, id: Identity, went: &mut bool) -> Result<(), Why> {
        match self.side(at) {
            Ok((now, _)) if now.item.id == id => {}
            Ok(_) => return Err(Why::Changed),
            Err(Trouble::Gone) => return Ok(()),
            Err(trouble) => return Err(trouble.into()),
        }
        match self.disk.remove_folder(at) {
            // Something came into it since.
            Err(Trouble::Exists) => Err(Why::Changed),
            removed => went_away(removed, went),
        }
    }
}

/// Notes in `went` if something was removed, or perhaps.
fn went_away(removed: Result<(), Trouble>, went: &mut bool) -> Result<(), Why> {
    *went |= removed.is_ok_and(|()| true) || removed.is_err_and(super::unsure);
    Ok(removed?)
}
