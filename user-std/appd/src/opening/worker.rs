//! What happens away from the main loop: looking at the file and reading the
//! folders of apps. The caller controls what answers behind the file, so it can
//! be slow, silent or a stranger's program. The main loop only takes what a
//! worker has found, and stops waiting for it at the deadline.
//!
//! On Sumi a panic ends all of `appd`, and the session with it. So nothing that
//! runs in a worker may panic, whatever the file or a manifest holds.
use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError, sync_channel},
    },
    thread,
};
use sumi_bundle::{
    catalogue::{Catalogue, Origin},
    types::HEAD,
};
use sumi_exchange::open::Answer;

/// Workers at a time, including those that nobody waits for any more.
pub const WORKERS: usize = 4;
/// What a worker has for all of its work.
pub const TIME: u64 = 5_000_000_000;
/// How long a finished worker may go unnoticed if its wake-up was lost.
const FALLBACK: u64 = 250_000_000;
/// Enough for the deepest manifest that the parser accepts.
const STACK: usize = 2 << 20;

/// An opened file. Every call ends by its deadline.
pub trait File: Send + 'static {
    fn is_file(&self, until: u64) -> Option<bool>;
    /// Reduce the connection to reading this one file, for good.
    fn limit(&self, until: u64) -> bool;
    fn read(&self, at: u64, b: &mut [u8], until: u64) -> Option<usize>;
}
/// A file whose connection can only read this one file. Only `look` makes one.
#[derive(Debug)]
pub struct Limited<F>(F);
impl<F> Limited<F> {
    pub fn into_inner(self) -> F {
        self.0
    }
}
#[derive(Debug)]
pub struct Seen<F> {
    pub file: Limited<F>,
    pub head: Vec<u8>,
    /// Whether `head` is all of it.
    pub whole: bool,
}
/// Limit the file, and only then read its start.
pub fn look<F: File>(file: F, until: u64) -> Result<Seen<F>, Answer> {
    let unreadable = || Answer::Broken {
        reason: "The file cannot be read".into(),
    };
    if !file.is_file(until).ok_or_else(unreadable)? || !file.limit(until) {
        return Err(Answer::Refused);
    }
    let mut head = vec![0; HEAD];
    let mut len = 0;
    while len < HEAD {
        let n = file.read(len as u64, &mut head[len..], until);
        match n.ok_or_else(unreadable)? {
            0 => break,
            // Never more than was asked for, whatever the service says.
            n => len += n.min(HEAD - len),
        }
    }
    head.truncate(len);
    Ok(Seen {
        file: Limited(file),
        whole: len < HEAD,
        head,
    })
}

/// The slots for workers.
#[derive(Default)]
pub struct Workers(Arc<()>);
/// One worker. Dropping this tells it to stop, and drops what it finds.
pub struct Job<T> {
    result: Receiver<T>,
    stop: Arc<AtomicBool>,
    until: u64,
}
impl Workers {
    /// None if all of them are at work. `wake` runs once the result is there.
    pub fn start<T: Send + 'static>(
        &self,
        until: u64,
        work: impl FnOnce(&AtomicBool) -> T + Send + 'static,
        wake: impl FnOnce() + Send + 'static,
    ) -> Option<Job<T>> {
        if Arc::strong_count(&self.0) > WORKERS {
            return None;
        }
        let slot = self.0.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (send, result) = sync_channel(1);
        thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                let _ = send.send(work(&stopped));
                drop(slot);
                wake();
            })
            .ok()?;
        Some(Job {
            result,
            stop,
            until,
        })
    }
}
impl<T> Job<T> {
    /// What it found, or why nothing will come. None: wait.
    pub fn poll(&self, now: u64) -> Option<Result<T, Answer>> {
        // First, since the main loop can be late for a result that was in time.
        match self.result.try_recv() {
            Ok(found) => Some(Ok(found)),
            Err(TryRecvError::Empty) => (now >= self.until).then_some(Err(Answer::Expired)),
            Err(TryRecvError::Disconnected) => Some(Err(Answer::Broken {
                reason: "The desktop could not finish this, try again".into(),
            })),
        }
    }
    /// When to poll next, at the latest.
    pub fn deadline(&self, now: u64) -> u64 {
        self.until.min(now.saturating_add(FALLBACK))
    }
}
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// The newest list of apps. Reading the folders takes a while, so an older list
/// can be ready after a newer one. It must not bring back an app that is gone.
#[derive(Default)]
pub struct Scans {
    started: u64,
    held: Option<(u64, Rc<Catalogue>)>,
}
impl Scans {
    /// A number for a list that is about to be read.
    pub fn start(&mut self) -> u64 {
        self.started += 1;
        self.started
    }
    /// The newest list, now that this one is there. A list without one of the
    /// folders is refused, or its apps would seem to be gone.
    pub fn finish(&mut self, scan: u64, list: Catalogue) -> Result<Rc<Catalogue>, Answer> {
        for (root, name) in [
            (Origin::System, "/applications"),
            (Origin::Home, "~/applications"),
        ] {
            if !list.online(root) {
                return Err(Answer::Broken {
                    reason: format!("{name} cannot be read"),
                });
            }
        }
        Ok(match &self.held {
            Some((newer, list)) if *newer > scan => list.clone(),
            _ => {
                let list = Rc::new(list);
                self.held = Some((scan, list.clone()));
                list
            }
        })
    }
    pub fn newest(&self) -> Option<Rc<Catalogue>> {
        self.held.as_ref().map(|(_, list)| list.clone())
    }
}
