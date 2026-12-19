//! Frozen versions (KuraFS spec §7.3; R87, R88, R89): what a version is, which requests get
//! one and from which budget, and the cache that keeps one handle per version.
//!
//! - **A version** ([`VersionKey`]) is a file's bytes as they are at one data generation: the
//!   volume, the object and its `data_gen` (R87). A write or a size change makes a new one;
//!   a rename does not.
//! - **The request rules** ([`Fs::version_of`](crate::Fs::version_of), R89):
//!   - [`Ask::Slice`] (`GET_SLICE`) answers on the served system only (`/sys`: the volume the
//!     installation record selects, [`Fs::serve_system`](crate::Fs::serve_system), not the
//!     name `sys`, since KuraFS 6L-2b), for any file the asker may read
//!     (no x bit, as the system image's service before it: N11); a refusal by the rule is `ACCESS_DENIED`; off it, or
//!     on a directory, `UNSUPPORTED` (`GET_SNAPSHOT` serves those).
//!   - [`Ask::Snapshot`] (`GET_SNAPSHOT`) answers on every volume under F1's x rule
//!     ([`Fs::snapshot_allowed`](crate::Fs::snapshot_allowed), unchanged).
//! - **Budgets** ([`Budget`], R88): `kurafsd` pays for shared versions out of two quotas on its
//!   own job: the served system's ([`SYS_VERSION_FRAMES`], at most [`SYS_VERSIONS_MAX`] versions, never
//!   evicted) and every other volume's ([`SHARED_VERSION_FRAMES`], at most
//!   [`SHARED_VERSIONS_MAX`] versions, least recently used evicted). The kernel enforces the
//!   frames; this cache bounds the entries.
//! - **The cache** ([`Versions`]) maps a version to its handle. It never closes a handle
//!   itself: every handle it lets go is returned for `kurafsd` to close (a program that maps
//!   the version keeps it alive through its own handle).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use sumi_kurafs::{ObjId, VolId};

/// The frames of `sys`'s versions (32 MiB): never evicted.
pub const SYS_VERSION_FRAMES: u64 = 8192;
/// The frames of every other volume's versions (8 MiB): least recently used evicted.
pub const SHARED_VERSION_FRAMES: u64 = 2048;
/// The most `sys` versions the cache holds.
pub const SYS_VERSIONS_MAX: usize = 1536;
/// The most versions of other volumes the cache holds; one more evicts the least recently
/// used.
pub const SHARED_VERSIONS_MAX: usize = 256;
/// The frames the pool works in (B-tree cache, dirty blocks, heap).
pub const POOL_WORKING_FRAMES: u64 = 4096;

/// A version of a file's bytes: the volume, the object and its data generation (R87).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct VersionKey {
    pub vol: VolId,
    pub obj: ObjId,
    pub data_gen: u64,
}

/// Which quota a version is charged to (R88).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Budget {
    /// `sys`'s: never evicted.
    Sys,
    /// Every other volume's: least recently used evicted.
    Shared,
}

/// What the asker wants of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// `GET_SLICE`: `sys` only, the read rule.
    Slice,
    /// `GET_SNAPSHOT`: any volume, the x rule.
    Snapshot,
}

/// A version a request may have: which, from which budget, and its size in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub key: VersionKey,
    pub budget: Budget,
    pub size: u64,
}

/// One cached version: its handle, its budget and when it was last used.
struct Held<H> {
    handle: H,
    budget: Budget,
    used: u64,
}

/// The versions handed out so far, one handle each (module docs).
pub struct Versions<H> {
    held: BTreeMap<VersionKey, Held<H>>,
    /// The shared versions by last use, oldest first.
    shared_by_use: BTreeMap<u64, VersionKey>,
    /// How many `sys` versions are held.
    sys: usize,
    /// The use counter: each `get` hit and `insert` takes the next value.
    clock: u64,
}

impl<H> Default for Versions<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H> Versions<H> {
    /// An empty cache.
    pub fn new() -> Self {
        Versions {
            held: BTreeMap::new(),
            shared_by_use: BTreeMap::new(),
            sys: 0,
            clock: 0,
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// The handle of the version `key`, if held; it becomes the most recently used.
    pub fn get(&mut self, key: &VersionKey) -> Option<&H> {
        let now = self.tick();
        let held = self.held.get_mut(key)?;
        if held.budget == Budget::Shared {
            self.shared_by_use.remove(&held.used);
            self.shared_by_use.insert(now, *key);
        }
        held.used = now;
        Some(&held.handle)
    }

    /// Takes the version `key` out of the cache, returning its handle.
    fn take(&mut self, key: &VersionKey) -> Option<H> {
        let held = self.held.remove(key)?;
        match held.budget {
            Budget::Sys => self.sys = self.sys.saturating_sub(1),
            Budget::Shared => {
                self.shared_by_use.remove(&held.used);
            }
        }
        Some(held.handle)
    }

    /// Holds `handle` as the version `v`, the most recently used. Returns the handles to
    /// close: any other generation of the same file (and a handle held before for `v`
    /// itself), and the least recently used shared versions beyond [`SHARED_VERSIONS_MAX`].
    /// A `sys` version is never evicted: ask [`Versions::full`] first.
    pub fn insert(&mut self, v: &Version, handle: H) -> Vec<H> {
        let first = VersionKey {
            data_gen: 0,
            ..v.key
        };
        let last = VersionKey {
            data_gen: u64::MAX,
            ..v.key
        };
        let same_file: Vec<VersionKey> = self.held.range(first..=last).map(|(k, _)| *k).collect();
        let mut closed: Vec<H> = same_file.iter().filter_map(|k| self.take(k)).collect();
        let used = self.tick();
        match v.budget {
            Budget::Sys => self.sys += 1,
            Budget::Shared => {
                self.shared_by_use.insert(used, v.key);
            }
        }
        self.held.insert(
            v.key,
            Held {
                handle,
                budget: v.budget,
                used,
            },
        );
        while self.shared_by_use.len() > SHARED_VERSIONS_MAX {
            match self.evict_shared() {
                Some(h) => closed.push(h),
                None => break,
            }
        }
        closed
    }

    /// Lets go of the least recently used shared version, returning its handle to close;
    /// `None` if no shared version is held. A `sys` version is never returned.
    pub fn evict_shared(&mut self) -> Option<H> {
        let (_, key) = self.shared_by_use.pop_first()?;
        let held = self.held.remove(&key)?;
        Some(held.handle)
    }

    /// Whether a version of `budget` must not be added: `sys` at [`SYS_VERSIONS_MAX`]
    /// versions; shared never (it evicts).
    pub fn full(&self, budget: Budget) -> bool {
        match budget {
            Budget::Sys => self.sys >= SYS_VERSIONS_MAX,
            Budget::Shared => false,
        }
    }
}
