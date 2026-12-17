//! Disposable image only. Fude creates two incomplete bundles around a
//! burst of changes. Report progress through their existing diagnostic
//! field so that omitting the probe cannot yield a passing guest run.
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
        invalid: &mut [(Location, &'static str)],
        until: u64,
    ) {
        let home = |at: &Location, name: &str| at.origin == Origin::Home && at.directory == name;
        let done = invalid.iter().any(|(at, _)| home(at, "WatchDone.app"));
        let Some((_, reason)) = invalid
            .iter_mut()
            .find(|(at, _)| home(at, "WatchProbe.app"))
        else {
            *self = Self::Idle;
            return;
        };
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
        *reason = match self {
            Self::Armed(_) => "WatchArmed",
            Self::Recovered => "WatchRecovered",
            _ => "WatchFailed",
        };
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
