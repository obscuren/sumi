//! Disposable image only. Fude creates two incomplete bundles around a
//! burst of changes. Report progress in `~/watch-probe`, which the script
//! waits for, so that omitting the probe cannot yield a passing guest run.
//! It also makes `~/bundles-read` once it finds `ReadSince.app`. The script
//! adds that folder to learn that all bundles were read after a change.
use super::{Dirty, follow, guest::reopen};
use std::cell::{Cell, RefCell};
use sumi_bundle::catalogue::{Location, Origin};
use sumi_proto::dir::watch::OVERFLOW;
use sumi_rt::{Handle, clock_get, watch::Watch};

#[derive(Default)]
pub(crate) enum Probe {
    #[default]
    Idle,
    Armed(Watch),
    Recovered,
    Failed,
}

impl Probe {
    pub(crate) fn check(
        &mut self,
        view: Handle,
        path: &str,
        invalid: &[(Location, &'static str)],
        until: u64,
    ) {
        let home = |at: &Location, name: &str| at.origin == Origin::Home && at.directory == name;
        let found = |name| invalid.iter().any(|(at, _)| home(at, name));
        // The reports are beside the watched folder, so that they are no change in it.
        let beside = |name| std::path::Path::new(path).with_file_name(name);
        // `check` runs after the bundles of the same listing were registered.
        if found("ReadSince.app") {
            let _ = std::fs::File::create_new(beside("bundles-read"));
        }
        let done = found("WatchDone.app");
        if !found("WatchProbe.app") {
            *self = Self::Idle;
            return;
        }
        let before = std::mem::discriminant(self);
        // Leave this stream unread while the regular worker keeps running.
        *self = match (std::mem::take(self), done) {
            (Self::Idle, false) => Watch::open(view, path, until).map_or(Self::Failed, Self::Armed),
            (Self::Armed(watch), true) => {
                if recover(watch, view, path, until) {
                    Self::Recovered
                } else {
                    Self::Failed
                }
            }
            (Self::Idle, true) => Self::Failed,
            (state, _) => state,
        };
        if std::mem::discriminant(self) == before {
            return;
        }
        let state = match self {
            Self::Armed(_) => "WatchArmed",
            Self::Recovered => "WatchRecovered",
            _ => "WatchFailed",
        };
        // Whole, as the script can read it at any time.
        let new = beside("watch-probe.new");
        let _ =
            std::fs::write(&new, state).and_then(|()| std::fs::rename(new, beside("watch-probe")));
    }
}

fn recover(first: Watch, view: Handle, path: &str, until: u64) -> bool {
    let changes = Dirty::default();
    let wakes = Cell::new(0);
    let listing = RefCell::new(None);
    let mut recovered = false;
    follow(
        Some(first),
        |delay| {
            if delay != 50 || wakes.get() != 3 || !changes.take() || clock_get() >= until {
                return None;
            }
            // Refuse the indefinite parent wait if the root disappeared.
            reopen(view, path, || false).ok()
        },
        |watch| match wakes.get() {
            0 => watch
                .wait(until)
                .ok()
                .filter(|e| e.op == OVERFLOW)
                .map(|e| e.op),
            2 => {
                // Consume the post-ACK invalidation and inject stream loss.
                // follow drops this connection before calling reopen.
                if !changes.take() {
                    listing.take();
                }
                None
            }
            4 => {
                // The new registration must invalidate the gap and yield
                // the same complete listing, including Kura object IDs.
                if let Some(previous) = listing.take() {
                    recovered = changes.take() && watch.scan(until).ok() == Some(previous);
                }
                None
            }
            _ => None,
        },
        |watch| {
            if wakes.get() != 1 || !changes.take() {
                return false;
            }
            let Ok(entries) = watch.scan(until) else {
                return false;
            };
            if !entries.contains_key("WatchDone.app")
                || !(1..=33).all(|i| entries.contains_key(&format!("w{i}")))
            {
                return false;
            }
            listing.replace(Some(entries));
            true
        },
        || {
            // Count actual wakes, including both sides of the rescan
            // and of the disconnect. End follow after the fresh scan.
            changes
                .signal(|| {
                    wakes.set(wakes.get() + 1);
                    Ok::<_, ()>(())
                })
                .is_ok()
                && wakes.get() <= 4
        },
    );
    recovered
}
