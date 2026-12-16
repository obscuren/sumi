//! One blocking Kura stream per application root. The broker owns all
//! catalogue state. Workers can only signal that its choices are stale.
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct Dirty(AtomicBool);
impl Dirty {
    /// At most one wakeup is queued, even across simultaneous root changes.
    fn signal<E>(&self, wake: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
        if !self.0.swap(true, Ordering::AcqRel) {
            wake().inspect_err(|_| self.0.store(false, Ordering::Release))?;
        }
        Ok(())
    }
    fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
#[test]
fn bursts_coalesce_but_changes_during_refresh_and_failed_wakes_retry() {
    let changes = Dirty::default();
    assert!(!changes.take());
    changes.signal(|| Ok::<_, ()>(())).unwrap();
    changes.signal(|| Err(())).unwrap();
    assert!(changes.take());
    assert_eq!(changes.signal(|| Err(1)), Err(1));
    changes.signal(|| Ok::<_, ()>(())).unwrap();
    assert!(changes.take());
    assert!(!changes.take());
}

#[test]
fn an_invalidated_choice_is_dead_even_when_the_rescan_finds_identical_bytes() {
    use crate::programs::Book;
    use sumi_bundle::catalogue::{Entry, Location, Origin};
    let entry = Entry::parse(
        Location::new(Origin::Home, "Notes.app").unwrap(),
        include_bytes!("../../../sumi-bundle/fixtures/Notes.app/app.toml"),
    )
    .unwrap();
    let mut book = Book::default();
    let scan = |book: &mut Book| {
        book.publish(vec![(&entry, Some([1; 32]), Some([2; 32]))], vec![])
            .unwrap()[0]
            .id
    };
    let old = scan(&mut book);
    book.invalidate();
    assert!(book.select(old).is_none());
    let current = scan(&mut book);
    assert_ne!(old, current);
    assert!(book.select(old).is_none());
    assert!(book.select(current).is_some());
}

#[cfg(target_os = "sumi")]
pub(super) use guest::Watches;

#[cfg(target_os = "sumi")]
mod guest {
    use super::Dirty;
    use crate::guest::{own, raw};
    use std::{
        sync::Arc,
        thread::{self, JoinHandle},
        time::Duration,
    };
    use sumi_abi::{Packet, rights};
    use sumi_proto::{NOT_FOUND, Status, dir::watch::OVERFLOW};
    use sumi_rt::{
        Handle, WAIT_FOREVER, deadline_after, handle_duplicate, port_queue, watch::Watch,
    };

    #[derive(Default)]
    pub(crate) struct Watches {
        dirty: Arc<Dirty>,
        workers: [Option<JoinHandle<()>>; 2],
    }

    impl Watches {
        pub(crate) fn take(&self) -> bool {
            self.dirty.take()
        }

        // Register before enumeration. A mutation during the first listing
        // is either visible in that listing or queued on the stream.
        pub(crate) fn ensure(
            &mut self,
            view: Handle,
            port: Handle,
            index: usize,
            path: String,
            until: u64,
        ) {
            if self.workers[index]
                .as_ref()
                .is_some_and(|h| !h.is_finished())
            {
                return;
            }
            let Ok(write) = handle_duplicate(port, rights::WRITE) else {
                return;
            };
            let write = own(write);
            let first = Watch::open(view, &path, until);
            let dirty = self.dirty.clone();
            // appd lives for exactly one session. Each worker owns its
            // connections, with no borrowed handles left across waits.
            self.workers[index] = thread::Builder::new()
                .stack_size(128 << 10)
                .spawn(move || {
                    let signal = || dirty.signal(|| port_queue(raw(&write), &Packet::default()));
                    let mut stream = first;
                    loop {
                        if let Ok(mut watch) = stream {
                            while let Ok(event) = watch.wait(WAIT_FOREVER) {
                                if signal().is_err() {
                                    return;
                                }
                                if event.op == OVERFLOW {
                                    // ACK only a complete current listing. Kura retries
                                    // a raced scan within this absolute deadline.
                                    if watch.scan(deadline_after(SECOND)).is_err() {
                                        break;
                                    }
                                    if signal().is_err() {
                                        return;
                                    }
                                }
                            }
                            if signal().is_err() {
                                return;
                            }
                        }
                        // No polling when idle. After bounded reconnect attempts
                        // the next explicit listing can restart a failed worker.
                        let Some(next) = reconnect(&path) else { return };
                        stream = Ok(next);
                        if signal().is_err() {
                            return;
                        }
                    }
                })
                .ok();
        }
    }

    const SECOND: u64 = 1_000_000_000;

    fn reconnect(path: &str) -> Option<Watch> {
        for delay in [50, 250, 1000] {
            thread::sleep(Duration::from_millis(delay));
            let Some(root) = sumi_rt::ns::root().map(own) else {
                continue;
            };
            if let Ok(stream) = reopen(raw(&root), path) {
                return Some(stream);
            }
        }
        None
    }

    fn reopen(view: Handle, path: &str) -> Result<Watch, Status> {
        match Watch::open(view, path, deadline_after(SECOND)) {
            Err(NOT_FOUND) => {
                // A new user's applications directory can be absent. Watch
                // its parent first, then scan to close the creation race.
                let (parent, name) = path.rsplit_once('/').ok_or(NOT_FOUND)?;
                let mut dir = Watch::open(
                    view,
                    if parent.is_empty() { "/" } else { parent },
                    deadline_after(SECOND),
                )?;
                while !dir.scan(deadline_after(SECOND))?.contains_key(name) {
                    loop {
                        let event = dir.wait(WAIT_FOREVER)?;
                        if event.op == OVERFLOW || event.name == name || event.to == name {
                            break;
                        }
                    }
                }
                Watch::open(view, path, deadline_after(SECOND))
            }
            result => result,
        }
    }
}
