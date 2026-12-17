//! Document controller for window and lifecycle delegates. One model per
//! identity, with separate view state keyed by (window, document). All close
//! paths prepare first and detach only on commit, including session logout.
use std::collections::{BTreeMap, VecDeque};
use sumi::{
    document::{Document, Error, Identity, Provider, Result},
    lifecycle::{Attempt, Vote},
};

mod publication;
pub use publication::{PreparedSave, SaveResult};

/// Implement on an editor or another document model. Only successful
/// publication may advance the saved revision.
pub trait Model: Sized {
    fn load(bytes: &[u8]) -> Result<Self>;
    fn bytes(&self) -> &[u8];
    fn dirty(&self) -> bool;
    fn saved(&mut self);
}

/// Models supporting edits during publication must remember the exact
/// saved revision, even if a newer edit is already visible.
pub trait Revisioned: Model {
    fn revision(&self) -> u64;
    fn mark_saved(&mut self, revision: u64);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DocumentId(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub window: u64,
    pub document: DocumentId,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close {
    Tab(View),
    /// Close all other tabs in the same window, keeping this view.
    Others(View),
    Window(u64),
    Quit,
    Session(Attempt),
}
impl Close {
    fn includes(self, v: View) -> bool {
        match self {
            Self::Tab(t) => t == v,
            Self::Others(keep) => keep.window == v.window && keep != v,
            Self::Window(w) => v.window == w,
            Self::Quit | Self::Session(_) => true,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Save,
    Discard,
    Cancel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Prompt(Ticket, DocumentId),
    Ready(Ticket),
    Cancelled,
}
impl Progress {
    pub fn vote(self) -> Vote {
        match self {
            Self::Prompt(..) => Vote::Defer,
            Self::Ready(_) => Vote::Allow,
            Self::Cancelled => Vote::Cancel,
        }
    }
}
struct Pending {
    close: Close,
    ticket: Ticket,
    dirty: VecDeque<DocumentId>,
}
impl Pending {
    fn progress(&self) -> Progress {
        match self.dirty.front() {
            Some(&id) => Progress::Prompt(self.ticket, id),
            None => Progress::Ready(self.ticket),
        }
    }
}
struct Entry<M, H> {
    writer: std::sync::Weak<()>,
    model: M,
    file: Option<Document<H>>,
}

pub struct DocumentApp<M, H> {
    docs: BTreeMap<DocumentId, Entry<M, H>>,
    // In focus order, most recently focused last.
    views: Vec<View>,
    serial: u64,
    pending: Option<Pending>,
}
impl<M, H> Default for DocumentApp<M, H> {
    fn default() -> Self {
        Self {
            docs: BTreeMap::new(),
            views: vec![],
            serial: 0,
            pending: None,
        }
    }
}

impl<M: Model, H> DocumentApp<M, H> {
    fn idle(&self) -> Result<()> {
        if self.pending.is_some() {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
    fn next(&mut self) -> Result<u64> {
        self.serial = self.serial.checked_add(1).ok_or(Error::Failed)?;
        Ok(self.serial)
    }
    pub fn focused(&self) -> Option<View> {
        self.views.last().copied()
    }
    pub fn views(&self) -> &[View] {
        &self.views
    }
    pub fn model(&self, id: DocumentId) -> Option<&M> {
        self.docs.get(&id).map(|d| &d.model)
    }
    pub fn model_mut(&mut self, id: DocumentId) -> Result<&mut M> {
        self.idle()?;
        Ok(&mut self.docs.get_mut(&id).ok_or(Error::Stale)?.model)
    }
    pub fn file(&self, id: DocumentId) -> Option<&Document<H>> {
        self.docs.get(&id)?.file.as_ref()
    }
    fn find(&self, key: Identity) -> Option<DocumentId> {
        self.docs.iter().find_map(|(&id, e)| {
            e.file
                .as_ref()
                .is_some_and(|d| d.identity() == key)
                .then_some(id)
        })
    }
    /// A plain launch or reopen. For authorised open and restore, call open
    /// directly for each grant instead, including on cold start.
    pub fn launch(&mut self, window: u64) -> Result<View> {
        self.idle()?;
        match self.focused() {
            Some(v) => Ok(v),
            None => self.untitled(window),
        }
    }
    pub fn untitled(&mut self, window: u64) -> Result<View> {
        self.idle()?;
        self.add(window, None, M::load(&[])?)
    }
    pub fn open(
        &mut self,
        window: u64,
        provider: &mut impl Provider<Handle = H>,
        handle: H,
    ) -> Result<View> {
        self.idle()?;
        self.open_loaded(window, Document::open(provider, handle)?)
    }

    /// Install a worker-loaded file on the UI thread. Deduplicate against
    /// the current views, including files opened while the read was pending.
    pub fn open_loaded(&mut self, window: u64, file: Document<H>) -> Result<View> {
        self.idle()?;
        if let Some(id) = self.find(file.identity()) {
            let existing = self
                .views
                .iter()
                .rev()
                .find(|v| v.document == id)
                .copied()
                .ok_or(Error::Stale)?;
            return self.show(existing);
        }
        let model = M::load(file.version().bytes())?;
        self.add(window, Some(file), model)
    }
    /// One result per grant, in request order. A refused item neither
    /// rolls back earlier opens nor suppresses later ones.
    pub fn open_batch(
        &mut self,
        window: u64,
        provider: &mut impl Provider<Handle = H>,
        handles: impl IntoIterator<Item = H>,
    ) -> Vec<Result<View>> {
        handles
            .into_iter()
            .map(|h| self.open(window, provider, h))
            .collect()
    }

    /// After user confirmation, restore the last opened or committed
    /// snapshot across all views. Keep the original conflict check intact.
    pub fn revert(&mut self, id: DocumentId) -> Result<()> {
        self.idle()?;
        let entry = self.docs.get_mut(&id).ok_or(Error::Stale)?;
        entry.available()?;
        let file = entry.file.as_ref().ok_or(Error::Invalid)?;
        entry.model = M::load(file.version().bytes())?;
        Ok(())
    }

    /// Publish an already bound document while the caller continues editing.
    /// The scope joins the writer before releasing the binding. Save As and
    /// close decisions remain synchronous.
    pub fn save_while(
        &mut self,
        id: DocumentId,
        provider: &mut (impl Provider<Handle = H> + Send),
        edit: impl FnOnce(&mut M),
    ) -> Result<()>
    where
        M: Revisioned,
        H: Send,
    {
        self.idle()?;
        let entry = self.docs.get_mut(&id).ok_or(Error::Stale)?;
        entry.available()?;
        let file = entry.file.as_mut().ok_or(Error::Invalid)?;
        let revision = entry.model.revision();
        let bytes = entry.model.bytes();
        if bytes.len() > sumi::document::LIMIT {
            return Err(Error::TooLarge);
        }
        let snapshot = bytes.to_owned();
        std::thread::scope(|scope| {
            let writer = std::thread::Builder::new()
                .spawn_scoped(scope, move || file.save(provider, &snapshot))
                .map_err(|_| Error::Failed)?;
            edit(&mut entry.model);
            writer.join().map_err(|_| Error::Failed)?
        })?;
        entry.model.mark_saved(revision);
        Ok(())
    }

    fn add(&mut self, window: u64, file: Option<Document<H>>, model: M) -> Result<View> {
        let document = DocumentId(self.next()?);
        self.docs.insert(
            document,
            Entry {
                model,
                file,
                writer: Default::default(),
            },
        );
        self.show(View { window, document })
    }
    /// Attach another view or focus an existing one.
    pub fn show(&mut self, v: View) -> Result<View> {
        self.idle()?;
        if !self.docs.contains_key(&v.document) {
            return Err(Error::Stale);
        }
        self.views.retain(|&old| old != v);
        self.views.push(v);
        Ok(v)
    }
    pub fn save(&mut self, id: DocumentId, provider: &mut impl Provider<Handle = H>) -> Result<()> {
        self.idle()?;
        self.publish(id, provider, false)
    }
    pub fn save_as(
        &mut self,
        id: DocumentId,
        provider: &mut impl Provider<Handle = H>,
    ) -> Result<()> {
        self.idle()?;
        self.publish(id, provider, true)
    }
    fn publish(
        &mut self,
        id: DocumentId,
        provider: &mut impl Provider<Handle = H>,
        pick: bool,
    ) -> Result<()> {
        let entry = self.docs.get(&id).ok_or(Error::Stale)?;
        entry.available()?;
        if pick || entry.file.is_none() {
            let file =
                Document::save_as(provider, entry.file.as_ref(), entry.model.bytes(), |key| {
                    self.find(key).is_some_and(|other| other != id)
                })?;
            self.docs.get_mut(&id).unwrap().file = Some(file);
        } else {
            let entry = self.docs.get_mut(&id).unwrap();
            entry
                .file
                .as_mut()
                .unwrap()
                .save(provider, entry.model.bytes())?;
        }
        self.docs.get_mut(&id).unwrap().model.saved();
        Ok(())
    }

    /// Keep the dispatcher's deferred token until the matching progress is
    /// ready or cancelled. Edits are frozen until commit or cancellation.
    pub fn begin(&mut self, close: Close) -> Result<Progress> {
        self.idle()?;
        if let Close::Others(keep) = close
            && !self.views.contains(&keep)
        {
            return Err(Error::Stale);
        }
        if matches!(close, Close::Tab(_) | Close::Window(_) | Close::Others(_))
            && !self.views.iter().any(|&v| close.includes(v))
        {
            return Err(Error::Stale);
        }
        let dirty = self
            .docs
            .iter()
            .filter_map(|(&id, e)| {
                let survives = self
                    .views
                    .iter()
                    .any(|&v| v.document == id && !close.includes(v));
                (!survives && e.model.dirty()).then_some(id)
            })
            .collect();
        let pending = Pending {
            close,
            ticket: Ticket(self.next()?),
            dirty,
        };
        let result = pending.progress();
        self.pending = Some(pending);
        Ok(result)
    }

    /// A failed save cancels the entire close. Earlier discards have not
    /// destroyed any buffers. Replies from older prompts cannot decide a new one.
    pub fn decide(
        &mut self,
        ticket: Ticket,
        decision: Decision,
        provider: &mut impl Provider<Handle = H>,
    ) -> Result<Progress> {
        self.resolve(ticket, decision, provider, false)
    }

    /// Save to the chosen destination without abandoning earlier decisions.
    pub fn decide_save_as(
        &mut self,
        ticket: Ticket,
        provider: &mut impl Provider<Handle = H>,
    ) -> Result<Progress> {
        self.resolve(ticket, Decision::Save, provider, true)
    }

    fn resolve(
        &mut self,
        ticket: Ticket,
        decision: Decision,
        provider: &mut impl Provider<Handle = H>,
        pick: bool,
    ) -> Result<Progress> {
        let p = self
            .pending
            .as_ref()
            .filter(|p| p.ticket == ticket)
            .ok_or(Error::Stale)?;
        let id = *p.dirty.front().ok_or(Error::Stale)?;
        let mut p = self.pending.take().unwrap();
        match decision {
            Decision::Cancel => return Ok(Progress::Cancelled),
            Decision::Save => self.publish(id, provider, pick)?,
            Decision::Discard => (),
        }
        p.dirty.pop_front();
        p.ticket = Ticket(self.next()?);
        let result = p.progress();
        self.pending = Some(p);
        Ok(result)
    }
    pub fn abort_session(&mut self, attempt: Attempt) -> bool {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.close == Close::Session(attempt))
        {
            self.pending = None;
            true
        } else {
            false
        }
    }
    /// For logout, call only on the matching coordinator commit, never
    /// when merely returning an Allow vote to prepare.
    pub fn commit(&mut self, ticket: Ticket) -> Result<Close> {
        let p = self
            .pending
            .as_ref()
            .filter(|p| p.ticket == ticket && p.dirty.is_empty())
            .ok_or(Error::Stale)?;
        let close = p.close;
        self.pending = None;
        self.views.retain(|&v| !close.includes(v));
        self.docs
            .retain(|&id, _| self.views.iter().any(|v| v.document == id));
        Ok(close)
    }
}

#[cfg(test)]
mod tests;
