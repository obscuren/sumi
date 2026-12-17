//! One blocking Kura stream per application root. The broker owns all
//! catalogue state. Workers can only signal that its choices are stale.
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Default)]
struct Dirty(AtomicU8);
impl Dirty {
    const CLEAN: u8 = 0;
    const RETRY: u8 = 1;
    const QUEUED: u8 = 2;
    /// Coalesce bursts. If notification fails, the next packet (including
    /// Open) still sees the invalidation and a later change can retry.
    fn signal<E>(&self, wake: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
        if self.0.swap(Self::QUEUED, Ordering::AcqRel) != Self::QUEUED {
            wake().inspect_err(|_| {
                // A concurrent take may have drained the change already.
                // Never clear a newer invalidation from the other worker.
                let _ = self.0.compare_exchange(
                    Self::QUEUED,
                    Self::RETRY,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            })?;
        }
        Ok(())
    }
    fn take(&self) -> bool {
        self.0.swap(Self::CLEAN, Ordering::AcqRel) != Self::CLEAN
    }
}

/// Registering successfully does not prove the stream works. Only a
/// usable change (including a completed overflow scan) resets backoff.
/// Stop after consecutive failures until an explicit listing restarts us.
fn follow<W>(
    mut stream: Option<W>,
    mut reconnect: impl FnMut(u64) -> Option<W>,
    mut wait: impl FnMut(&mut W) -> Option<u8>,
    mut rescan: impl FnMut(&mut W) -> bool,
    mut signal: impl FnMut() -> bool,
) {
    const DELAYS_MS: [u64; 3] = [50, 250, 1000];
    let mut delays = DELAYS_MS.into_iter();
    loop {
        if let Some(mut watch) = stream.take() {
            while let Some(op) = wait(&mut watch) {
                if !signal() {
                    return;
                }
                if op == sumi_proto::dir::watch::OVERFLOW {
                    // Invalidate before scanning and again after ACK: a
                    // listing started during recovery may have raced a write.
                    if !rescan(&mut watch) {
                        break;
                    }
                    if !signal() {
                        return;
                    }
                }
                delays = DELAYS_MS.into_iter();
            }
            if !signal() {
                return;
            }
        }
        stream = delays.find_map(&mut reconnect);
        if stream.is_none() || !signal() {
            return;
        }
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
fn notification_failure_cannot_resurrect_stale_choices() {
    let changes = Dirty::default();
    assert_eq!(changes.signal(|| Err(1)), Err(1));
    assert!(changes.take());
    assert!(!changes.take());
    assert_eq!(
        changes.signal(|| {
            assert!(changes.take());
            changes.signal(|| Ok::<_, u8>(())).unwrap();
            Err(2)
        }),
        Err(2)
    );
    assert!(changes.take());
    assert_eq!(changes.signal(|| Err(3)), Err(3));
    let mut retried = false;
    changes
        .signal(|| {
            retried = true;
            Ok::<_, u8>(())
        })
        .unwrap();
    assert!(retried && changes.take());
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

#[cfg(all(target_os = "sumi", feature = "application-check"))]
mod probe;

#[cfg(target_os = "sumi")]
pub(super) use guest::Watches;

#[cfg(target_os = "sumi")]
mod guest {
    use super::{Dirty, follow};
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
        #[cfg(feature = "application-check")]
        pub(crate) probe: super::probe::Probe,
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
                    let signal = || {
                        dirty.signal(|| {
                            // Full means another user packet is already queued.
                            // The broker drains invalidations before dispatching it.
                            match port_queue(raw(&write), &Packet::default()) {
                                Err(sumi_rt::Error::ShouldWait) => Ok(()),
                                result => result,
                            }
                        })
                    };
                    follow(
                        first.ok(),
                        |delay| {
                            thread::sleep(Duration::from_millis(delay));
                            let root = own(sumi_rt::ns::root()?);
                            reopen(raw(&root), &path, || signal().is_ok()).ok()
                        },
                        |watch| watch.wait(WAIT_FOREVER).ok().map(|event| event.op),
                        // Watch::scan retries a raced page or ACK only
                        // within this absolute deadline.
                        |watch| watch.scan(deadline_after(SECOND)).is_ok(),
                        || signal().is_ok(),
                    );
                })
                .ok();
        }
    }

    const SECOND: u64 = 1_000_000_000;

    pub(super) fn reopen(
        view: Handle,
        path: &str,
        invalidate: impl Fn() -> bool,
    ) -> Result<Watch, Status> {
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
                    // A directory may have appeared during the broker's
                    // listing and disappeared before parent registration.
                    // Invalidate that listing before the indefinite wait.
                    if !invalidate() {
                        return Err(sumi_proto::UNAVAILABLE);
                    }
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

#[test]
fn reconnect_budget_bounds_repeated_disconnects_and_failed_overflow_scans() {
    use sumi_proto::dir::watch::OVERFLOW;
    for event in [None, Some(OVERFLOW)] {
        let mut delays = Vec::new();
        let mut scans = 0;
        let dirty = Dirty::default();
        follow(
            Some(()),
            |ms| {
                delays.push(ms);
                Some(())
            },
            |_| event,
            |_| {
                scans += 1;
                false
            },
            || dirty.signal(|| Ok::<_, ()>(())).is_ok(),
        );
        assert_eq!(delays, [50, 250, 1000]);
        assert_eq!(scans, if event.is_some() { 4 } else { 0 });
        assert!(dirty.take());
    }
}

#[test]
fn overflow_invalidates_a_racing_listing_and_restart_invalidates_the_gap() {
    use sumi_proto::dir::watch::{CHANGE, CREATE, OVERFLOW, REMOVE, RENAME};
    let changes = Dirty::default();
    let mut events = [CREATE, CHANGE, REMOVE, RENAME, OVERFLOW].into_iter();
    let mut delays = Vec::new();
    let mut scans = 0;
    follow(
        None,
        |ms| {
            delays.push(ms);
            match delays.len() {
                1 => None,
                2 => Some(()),
                3 => {
                    // Consume the wake issued on stream loss. The next open
                    // must still report changes missed across disconnection.
                    assert!(changes.take());
                    Some(())
                }
                _ => None,
            }
        },
        |_| {
            // Each registration, change, and completed overflow scan
            // invalidates any listing made before it.
            assert!(changes.take());
            events.next()
        },
        |_| {
            scans += 1;
            assert!(changes.take()); // listing raced overflow recovery
            true
        },
        || changes.signal(|| Ok::<_, ()>(())).is_ok(),
    );
    assert_eq!(scans, 1);
    // Usable events reset the budget; opening and immediately failing does not.
    assert_eq!(delays, [50, 250, 50, 250, 1000]);
    assert!(changes.take());
}
