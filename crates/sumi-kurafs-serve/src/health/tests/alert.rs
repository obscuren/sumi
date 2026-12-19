//! Immediate pool alerts (6I-11a, owner ruling 2026-12-19 (a), K-I4):
//! state entries and damage raise one alert per class per hour, state
//! repeats are counted and damage repeats never are (`limits`); answers
//! never change what is emitted, and an owner's notice count moves only
//! for a recorded file notice (`answers`); Damage reaches only the
//! administrators' feed, and each audience numbers its own (`audiences`).
mod answers;
mod audiences;
mod limits;

use super::*;
use sumi_proto::kura::{
    Alert, PoolState, Wait, Wake,
    alert::{DAMAGE, DEGRADED, NOWAIT, READ_ONLY, STOPPED},
};

/// The administrators' instance in `IDS`. These tests wait as an
/// administrator unless they say otherwise.
const ADMINS: u64 = 0xfeed;
/// Everyone's instance in `IDS`.
const EVERYONE: u64 = 0xe0e0;
const HOUR: u64 = WINDOW_NS;
use Audience::{Admins, Everyone};
use PoolState::{Degraded, Healthy, ReadOnly, Stopped};

/// The wake a registered client gets, or None when it would park.
fn wake(a: &Alerts, after: u64, notices: u64, uid: u32) -> Option<Wake> {
    let wait = Wait {
        instance: a.instance(Admins),
        after,
        notices,
        flags: 0,
    };
    match a.answer(&wait, uid, Admins) {
        AlertAnswer::Now(w) => Some(w),
        AlertAnswer::Park => None,
    }
}

/// Every alert kept, oldest first, read as a client would.
fn kept(a: &Alerts) -> Vec<Alert> {
    let mut out = Vec::new();
    let mut after = 0;
    // Bounded and strictly forward, so a wrong answer fails, never spins.
    for _ in 0..=RING {
        match wake(a, after, u64::MAX, 1) {
            Some(Wake { alert: Some(x), .. }) if x.seq > after => {
                out.push(x);
                after = x.seq;
            }
            _ => break,
        }
    }
    out
}

fn classes(a: &Alerts) -> Vec<(u8, u32)> {
    kept(a).iter().map(|x| (x.class, x.suppressed)).collect()
}
