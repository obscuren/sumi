//! A single cancellable operation. Only owned bytes and file handles cross
//! the thread boundary. The UI retains the tab identity and close ticket.
use super::*;
use kami::document::SaveResult;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use sumi::document::Document;

pub(crate) enum Output {
    Loaded(Option<Document<File>>),
    Saved(SaveResult),
}
type Work = Box<dyn FnOnce() -> Result<Output> + Send>;
pub(crate) type Token = Arc<AtomicBool>;

pub(super) struct Operation {
    token: Token,
    work: Option<Work>,
    origin: DocumentId,
    ticket: Option<Ticket>,
    restore: bool,
    #[cfg(all(feature = "slow-storage-test", target_os = "sumi"))]
    held: Option<Token>,
    writing: bool,
    close: Option<(Close, kami::CloseReply)>,
}

impl Workspace {
    pub fn has_io(&self) -> bool {
        self.io.is_some()
    }

    pub(super) fn load(&mut self, file: Option<File>) -> Result<()> {
        if self.has_io() {
            return Err(Error::Busy);
        }
        let restore = file.is_none();
        let mut files = self.provider.worker();
        let work = move || {
            let handle = match file {
                Some(f) => Some(f),
                None => files.resume()?,
            };
            let doc = handle.map(|h| Document::open(&mut files, h)).transpose()?;
            Ok(Output::Loaded(doc))
        };
        self.io = Some(Operation {
            token: Arc::new(AtomicBool::new(true)),
            work: Some(Box::new(work)),
            origin: self.active(),
            ticket: None,
            restore,
            #[cfg(all(feature = "slow-storage-test", target_os = "sumi"))]
            held: None,
            writing: false,
            close: None,
        });
        self.panel = Panel::None;
        self.status = "Opening… Esc to cancel".into();
        Ok(())
    }

    pub(super) fn queue_save(
        &mut self,
        id: DocumentId,
        name: Option<String>,
        ticket: Option<Ticket>,
    ) -> Result<()> {
        if self.has_io() {
            return Err(Error::Busy);
        }
        let save = self.docs.prepare_save(id, name.is_some(), ticket)?;
        let mut files = self.provider.worker();
        if let Some(name) = name {
            files.choose_in(&self.folder, &name)?;
        }
        let token = Arc::new(AtomicBool::new(true));
        let cancellable = token.clone();
        #[cfg(all(feature = "slow-storage-test", target_os = "sumi"))]
        let held = Arc::new(AtomicBool::new(false));
        #[cfg(all(feature = "slow-storage-test", target_os = "sumi"))]
        let gate = held.clone();
        let work = move || {
            // The opt-in guest test holds the first write in each process.
            // Only a real edit to the originating tab can release the gate.
            #[cfg(all(feature = "slow-storage-test", target_os = "sumi"))]
            {
                static FIRST: AtomicBool = AtomicBool::new(true);
                if FIRST.swap(false, Ordering::AcqRel) {
                    gate.store(true, Ordering::Release);
                    for _ in 0..65 {
                        if !gate.load(Ordering::Acquire) {
                            std::fs::write("/data/.edit-overlap", b"edited")
                                .map_err(|_| Error::Failed)?;
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
            // Once publication starts we cannot promise cancellation.
            if !cancellable.swap(false, Ordering::AcqRel) {
                return Err(Error::Cancelled);
            }
            Ok(Output::Saved(save.run(&mut files)))
        };
        self.io = Some(Operation {
            token,
            work: Some(Box::new(work)),
            origin: id,
            ticket,
            restore: false,
            #[cfg(all(feature = "slow-storage-test", target_os = "sumi"))]
            held: Some(held),
            writing: true,
            close: None,
        });
        self.panel = if ticket.is_some() {
            Panel::Waiting
        } else {
            Panel::None
        };
        self.status = "Saving…".into();
        Ok(())
    }

    // A close must not capture a dirty list mid-publication. A read
    // has no side effects and can be abandoned even after it started.
    pub(super) fn can_close_tab(&self) -> bool {
        !self.io.as_ref().is_some_and(|op| op.writing)
    }

    #[cfg(all(feature = "slow-storage-test", target_os = "sumi"))]
    pub(super) fn note_input(&self) {
        if let Some(op) = &self.io
            && op.work.is_none()
            && op.origin == self.active()
            && let Some(held) = &op.held
        {
            held.store(false, Ordering::Release);
        }
    }

    pub fn take_io(&mut self) -> Option<(Token, Work)> {
        let op = self.io.as_mut()?;
        Some((op.token.clone(), op.work.take()?))
    }

    pub(super) fn abandon_io(&mut self) {
        if let Some(op) = self.io.take() {
            op.token.store(false, Ordering::Release);
        }
    }

    pub(super) fn close_after_save(&mut self, close: Close, reply: kami::CloseReply) {
        let op = self.io.as_mut().expect("pending publication");
        if op.ticket.is_some() || op.close.is_some() {
            reply(false);
        } else {
            op.close = Some((close, reply));
            self.status = "Waiting for save before closing…".into();
        }
    }

    pub(super) fn abort_waiting_close(&mut self, attempt: sumi::lifecycle::Attempt) {
        if let Some(op) = &mut self.io
            && matches!(op.close, Some((Close::Session(a), _)) if a == attempt)
        {
            op.close = None;
            self.status = "Session termination cancelled".into();
        }
    }

    pub fn cancel_io(&mut self) -> Result<()> {
        let op = self.io.as_ref().ok_or(Error::Stale)?;
        if !op.token.swap(false, Ordering::AcqRel) {
            self.status = "Save already publishing".into();
            return Ok(());
        }
        let op = self.io.take().unwrap();
        if let Some(t) = op.ticket {
            self.resolve(t, Decision::Cancel)?;
        }
        if let Some((_, reply)) = op.close {
            reply(false);
        }
        self.status = "Operation cancelled".into();
        Ok(())
    }

    pub fn complete_io(&mut self, token: Token, result: Option<Result<Output>>) -> Result<()> {
        if !self
            .io
            .as_ref()
            .is_some_and(|op| Arc::ptr_eq(&op.token, &token))
        {
            return Ok(());
        }
        let op = self.io.take().unwrap();
        let outcome = match result.unwrap_or(Err(Error::Failed)) {
            Ok(Output::Loaded(file)) => {
                if self.active() != op.origin
                    || self.panel != Panel::None
                    || self.tabs.keys().len() >= MAX_TABS
                {
                    return Ok(());
                }
                self.status.clear();
                return match file {
                    Some(doc) if op.restore => self.receive_file(doc),
                    Some(doc) => {
                        let view = self.docs.open_loaded(1, doc)?;
                        self.switch(view.document)
                    }
                    None => Ok(()),
                };
            }
            Ok(Output::Saved(save)) => self.docs.finish_save(save),
            Err(error) => Err(error),
        };
        if let Some((close, reply)) = op.close {
            // Recompute the dirty set now. A newer revision still requires
            // an explicit decision even if the earlier snapshot succeeded.
            if outcome.is_ok() {
                self.request_close(close, reply);
            } else {
                reply(false);
            }
        } else if let Some(ticket) = op.ticket {
            // The snapshot is already published. Advance this prompt exactly
            // once without publishing a second time.
            self.resolve(
                ticket,
                if outcome.is_ok() {
                    Decision::Discard
                } else {
                    Decision::Cancel
                },
            )?;
        } else if outcome.is_ok() && self.panel == Panel::None {
            self.status = if self
                .docs
                .model(op.origin)
                .is_some_and(|model| model.dirty())
            {
                "Saved earlier revision. New edits remain unsaved.".into()
            } else {
                format!("Saved {}", self.title(op.origin))
            };
        }
        outcome
    }
}
