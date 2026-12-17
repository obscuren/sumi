//! Split private publication into UI preparation, worker IO and UI completion.
//! Only the worker and its result own the reservation. Dropping either
//! (including a failed thread launch) releases it without touching the model.
use super::{DocumentApp, DocumentId, Entry, Progress, Revisioned, Ticket};
use std::sync::Arc;
use sumi::document::{
    Document, Error, LIMIT, Result,
    selected::{File, Files},
};

impl<M, H> Entry<M, H> {
    pub(super) fn available(&self) -> Result<()> {
        if self.writer.upgrade().is_some() {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
}

struct Target {
    id: DocumentId,
    revision: u64,
    ticket: Option<Ticket>,
    reservation: Arc<()>,
}

pub struct PreparedSave {
    target: Target,
    bytes: Vec<u8>,
    source: Option<Document<File>>,
}

pub struct SaveResult {
    target: Target,
    file: Option<Document<File>>,
    outcome: Result<()>,
}

impl PreparedSave {
    /// For Save As, choose the fresh private destination on this worker's
    /// provider before calling run. Private saves never replace on Save As.
    pub fn run(self, files: &mut Files) -> SaveResult {
        let (file, outcome) = if let Some(mut file) = self.source {
            let outcome = file.save(files, &self.bytes);
            // Preserve Uncertain in the binding even on a lost reply.
            (Some(file), outcome)
        } else {
            // The private picker always requires exclusive creation.
            match Document::save_as(files, None, &self.bytes, |_| true) {
                Ok(file) => (Some(file), Ok(())),
                Err(error) => (None, Err(error)),
            }
        };
        SaveResult {
            target: self.target,
            file,
            outcome,
        }
    }
}

impl<M: Revisioned> DocumentApp<M, File> {
    /// Capture one revision without borrowing a UI object across threads.
    /// A ticket authorises only the document currently awaiting a close vote.
    pub fn prepare_save(
        &mut self,
        id: DocumentId,
        pick: bool,
        ticket: Option<Ticket>,
    ) -> Result<PreparedSave> {
        match ticket {
            Some(t)
                if self.pending.as_ref().map(|p| p.progress()) != Some(Progress::Prompt(t, id)) =>
            {
                return Err(Error::Stale);
            }
            None => self.idle()?,
            _ => {}
        }
        let entry = self.docs.get_mut(&id).ok_or(Error::Stale)?;
        entry.available()?;
        if entry.model.bytes().len() > LIMIT {
            return Err(Error::TooLarge);
        }
        let source = if pick {
            None
        } else {
            Some(
                entry
                    .file
                    .as_ref()
                    .ok_or(Error::Invalid)?
                    .private_snapshot()?,
            )
        };
        let reservation = Arc::new(());
        entry.writer = Arc::downgrade(&reservation);
        Ok(PreparedSave {
            target: Target {
                id,
                revision: entry.model.revision(),
                ticket,
                reservation,
            },
            bytes: entry.model.bytes().to_owned(),
            source,
        })
    }

    /// Complete once on the originating UI. Close decisions still require
    /// the original ticket. A stale completion cannot advance a later prompt.
    pub fn finish_save(&mut self, result: SaveResult) -> Result<()> {
        let SaveResult {
            target,
            file,
            outcome,
        } = result;
        if let Some(t) = target.ticket
            && self.pending.as_ref().map(|p| p.progress()) != Some(Progress::Prompt(t, target.id))
        {
            return Err(Error::Stale);
        }
        let entry = self.docs.get(&target.id).ok_or(Error::Stale)?;
        if !entry.writer.ptr_eq(&Arc::downgrade(&target.reservation)) {
            return Err(Error::Stale);
        }
        if let Some(file) = file {
            if self
                .find(file.identity())
                .is_some_and(|other| other != target.id)
            {
                return Err(Error::Conflict);
            }
            self.docs.get_mut(&target.id).unwrap().file = Some(file);
        }
        outcome?;
        self.docs
            .get_mut(&target.id)
            .unwrap()
            .model
            .mark_saved(target.revision);
        Ok(())
    }
}
