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
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError, sync_channel},
    },
    thread,
};
use sumi_bundle::{
    catalogue::{Catalogue, Origin},
    types::{HEAD, Types},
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

/// What a worker brings back.
pub struct Look<F> {
    pub file: Option<Seen<F>>,
    /// Read afresh. A folder that could not be read is not online.
    pub apps: List,
    /// None if the system's table could not be read.
    pub types: Option<Arc<Types>>,
}
/// All that a worker does. `apps` and `types` end by the deadline as well. What
/// there was no time for then looks as if it could not be read, so a worker
/// that is late says only that.
pub fn search<F: File>(
    file: Option<F>,
    stop: &AtomicBool,
    until: u64,
    now: impl Fn() -> u64,
    apps: impl FnOnce() -> List,
    types: impl FnOnce() -> Option<Arc<Types>>,
) -> Result<Look<F>, Answer> {
    let found = (|| {
        let file = file.map(|f| look(f, until)).transpose()?;
        if stop.load(Ordering::Acquire) {
            // Nobody waits for the rest.
            return Err(Answer::Expired);
        }
        Ok(Look {
            apps: apps(),
            types: file.as_ref().and_then(|_| types()),
            file,
        })
    })();
    if now() >= until {
        return Err(Answer::Expired);
    }
    found
}

/// The answer if a worker could not even be started.
pub fn no_worker() -> Answer {
    Answer::Broken {
        reason: "The desktop could not start this, try again".into(),
    }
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
    /// `Busy` if all of them are at work. `wake` runs once the result is there.
    pub fn start<T: Send + 'static>(
        &self,
        until: u64,
        work: impl FnOnce(&AtomicBool) -> T + Send + 'static,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<Job<T>, Answer> {
        self.start_with(STACK, until, work, wake)
    }
    pub(super) fn start_with<T: Send + 'static>(
        &self,
        stack: usize,
        until: u64,
        work: impl FnOnce(&AtomicBool) -> T + Send + 'static,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<Job<T>, Answer> {
        if Arc::strong_count(&self.0) > WORKERS {
            return Err(Answer::Busy);
        }
        let slot = self.0.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (send, result) = sync_channel(1);
        thread::Builder::new()
            .stack_size(stack)
            .spawn(move || {
                let _ = send.send(work(&stopped));
                drop(slot);
                wake();
            })
            .map_err(|_| no_worker())?;
        Ok(Job {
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

/// Numbers the lists of apps, on the main loop and in the workers.
#[derive(Clone, Default)]
pub struct Numbers(Arc<AtomicU64>);
/// A list of apps, with its number.
pub struct List {
    number: u64,
    apps: Catalogue,
}
impl Numbers {
    /// Read the folders with `how`. The number is taken just before that, so a list
    /// with a higher number began to be read later, and it takes the other's place.
    /// If the two readings overlap, the later one can still lack an app that the
    /// other saw. That app is then gone until the next reading. Keeping the other
    /// list would be worse, since the later request may be for an app that was
    /// copied in just before it.
    pub fn read(&self, how: impl FnOnce() -> Catalogue) -> List {
        let number = self.0.fetch_add(1, Ordering::Relaxed);
        List {
            number,
            apps: how(),
        }
    }
}
/// The newest list of apps. Reading the folders takes a while, so an older list
/// can be ready after a newer one. It must not bring back an app that is gone.
#[derive(Default)]
pub struct Scans {
    numbers: Numbers,
    held: Option<(u64, Rc<Catalogue>)>,
}
impl Scans {
    pub fn numbers(&self) -> Numbers {
        self.numbers.clone()
    }
    /// The newest list, now that this one is there. A list without one of the
    /// folders is refused, or its apps would seem to be gone.
    pub fn finish(&mut self, List { number, apps }: List) -> Result<Rc<Catalogue>, Answer> {
        for (root, name) in [
            (Origin::System, "/applications"),
            (Origin::Home, "~/applications"),
        ] {
            if !apps.online(root) {
                return Err(Answer::Broken {
                    reason: format!("{name} cannot be read"),
                });
            }
        }
        Ok(match &self.held {
            Some((newer, list)) if *newer > number => list.clone(),
            _ => {
                let apps = Rc::new(apps);
                self.held = Some((number, apps.clone()));
                apps
            }
        })
    }
    pub fn newest(&self) -> Option<Rc<Catalogue>> {
        self.held.as_ref().map(|(_, list)| list.clone())
    }
}
