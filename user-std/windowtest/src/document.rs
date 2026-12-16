//! The small editor's model. Binding is a broker reference, never a path.
//! Allocate a fresh non-zero generation for each opened document.
use std::{collections::BTreeSet, sync::Arc};
#[cfg(test)]
mod tests;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Stale,
    Busy,
    Limit,
    Unknown,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    generation: u64,
    serial: u64,
    view: u64,
    revision: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Close {
    Closed,
    Decide(Ticket),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResultCode {
    Saved,
    Failed,
    Cancelled,
    Uncertain,
}
pub struct Save<B> {
    generation: u64,
    serial: u64,
    revision: u64,
    body: Arc<str>,
    replacement: Option<B>,
}
impl<B> Save<B> {
    pub fn text(&self) -> &str {
        &self.body
    }
    pub fn replacement(&self) -> Option<&B> {
        self.replacement.as_ref()
    }
}
pub struct Document<B> {
    generation: u64,
    serial: u64,
    revision: u64,
    saved: u64,
    body: Arc<str>,
    binding: B,
    views: BTreeSet<u64>,
    pending: Option<u64>,
    decision: Option<Ticket>,
    uncertain: bool,
}
impl<B> Document<B> {
    pub fn open(generation: u64, view: u64, text: &str, binding: B) -> Result<Self, Error> {
        if generation == 0 || view == 0 || text.len() > 4096 {
            return Err(Error::Limit);
        }
        Ok(Self {
            generation,
            serial: 0,
            revision: 1,
            saved: 1,
            body: text.into(),
            binding,
            views: BTreeSet::from([view]),
            pending: None,
            decision: None,
            uncertain: false,
        })
    }
    fn next(&mut self) -> Result<u64, Error> {
        self.serial = self.serial.checked_add(1).ok_or(Error::Limit)?;
        Ok(self.serial)
    }
    pub fn dirty(&self) -> bool {
        self.revision != self.saved || self.uncertain
    }
    pub fn uncertain(&self) -> bool {
        self.uncertain
    }
    pub fn saving(&self) -> bool {
        self.pending.is_some()
    }
    pub fn text(&self) -> &str {
        &self.body
    }
    pub fn binding(&self) -> &B {
        &self.binding
    }
    pub fn attach(&mut self, view: u64) -> Result<(), Error> {
        if self.views.is_empty() || view == 0 || self.views.len() >= 16 || !self.views.insert(view)
        {
            return Err(Error::Stale);
        }
        self.decision = None;
        Ok(())
    }
    pub fn replace(&mut self, text: &str) -> Result<(), Error> {
        if self.views.is_empty() {
            return Err(Error::Stale);
        }
        if text.len() > 4096 {
            return Err(Error::Limit);
        }
        if text != self.text() {
            self.revision = self.revision.checked_add(1).ok_or(Error::Limit)?;
            self.body = text.into();
            self.decision = None;
        }
        Ok(())
    }
    pub fn begin(&mut self, replacement: Option<B>) -> Result<Save<B>, Error> {
        if self.views.is_empty() {
            return Err(Error::Stale);
        }
        if self.saving() {
            return Err(Error::Busy);
        }
        if self.uncertain && replacement.is_none() {
            return Err(Error::Unknown);
        }
        let serial = self.next()?;
        self.pending = Some(serial);
        Ok(Save {
            generation: self.generation,
            serial,
            revision: self.revision,
            body: self.body.clone(),
            replacement,
        })
    }
    pub fn finish(&mut self, s: Save<B>, result: ResultCode) -> Result<Option<u64>, Error> {
        if self.generation != s.generation || self.pending != Some(s.serial) {
            return Err(Error::Stale);
        }
        self.pending = None;
        let close = self.decision.take();
        if result != ResultCode::Saved {
            self.uncertain |= result == ResultCode::Uncertain;
            return Ok(None);
        }
        self.uncertain = false;
        self.saved = s.revision;
        if let Some(b) = s.replacement {
            self.binding = b
        }
        if let Some(t) = close
            && !self.dirty()
            && t.revision == s.revision
            && self.views.remove(&t.view)
        {
            return Ok(Some(t.view));
        }
        Ok(None)
    }
    pub fn close(&mut self, view: u64) -> Result<Close, Error> {
        if !self.views.contains(&view) {
            return Err(Error::Stale);
        }
        if self.views.len() > 1 || (!self.dirty() && !self.saving()) {
            self.views.remove(&view);
            return Ok(Close::Closed);
        }
        if let Some(t) = self.decision {
            return Ok(Close::Decide(t));
        }
        let t = Ticket {
            generation: self.generation,
            serial: self.next()?,
            revision: self.revision,
            view,
        };
        self.decision = Some(t);
        Ok(Close::Decide(t))
    }
    pub fn cancel(&mut self, t: Ticket) -> Result<(), Error> {
        if Some(t) != self.decision {
            return Err(Error::Stale);
        }
        self.decision = None;
        Ok(())
    }
    pub fn discard(&mut self, t: Ticket) -> Result<(), Error> {
        if self.saving() {
            return Err(Error::Busy);
        }
        self.cancel(t)?;
        self.views.remove(&t.view);
        Ok(())
    }
}
