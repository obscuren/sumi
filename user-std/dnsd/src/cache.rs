//! The answer cache (phase 11 spec §5.5; milestone 3 plan, decision 5): at most [`CACHE_MAX`]
//! names; a found name kept for its TTL clamped to [`TTL_MIN_S`]–[`TTL_MAX_S`], a name with no
//! address for [`NEGATIVE_TTL_S`]. When full, the entry that expires first makes room.
//!
//! Only the asked name is ever put here, with the addresses the reply gave it (directly or by
//! its CNAME chain): no record of a reply is cached under its own name (Review Focus 5).
//! Times are nanoseconds on the caller's monotonic clock.

use std::collections::HashMap;

use crate::Ipv4;

/// The most names cached.
pub const CACHE_MAX: usize = 512;
/// The shortest time a found name is kept.
pub const TTL_MIN_S: u32 = 5;
/// The longest time a found name is kept.
pub const TTL_MAX_S: u32 = 86_400;
/// How long a name with no address is kept.
pub const NEGATIVE_TTL_S: u32 = 30;

const NS_PER_S: u64 = 1_000_000_000;

/// A TTL as the cache keeps it.
pub fn clamp_ttl(ttl_s: u32) -> u32 {
    ttl_s.clamp(TTL_MIN_S, TTL_MAX_S)
}

/// What the cache knows of a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cached {
    /// Its addresses, and the whole seconds left (at least 1).
    Found { addrs: Vec<Ipv4>, ttl_s: u32 },
    /// It has no address (a negative answer).
    Missing,
}

#[derive(Debug)]
struct Entry {
    addrs: Option<Vec<Ipv4>>,
    expires: u64,
}

/// The cache.
#[derive(Debug)]
pub struct Cache {
    cap: usize,
    entries: HashMap<String, Entry>,
}

impl Cache {
    /// An empty cache of at most `cap` names (at least 1).
    pub fn new(cap: usize) -> Cache {
        Cache {
            cap: cap.max(1),
            entries: HashMap::new(),
        }
    }

    /// What is known of `name` (normalized) at `now`; an expired entry is forgotten.
    pub fn get(&mut self, name: &str, now: u64) -> Option<Cached> {
        let entry = self.entries.get(name)?;
        if now >= entry.expires {
            self.entries.remove(name);
            return None;
        }
        Some(match &entry.addrs {
            Some(addrs) => {
                let left = (entry.expires - now).div_ceil(NS_PER_S);
                Cached::Found {
                    addrs: addrs.clone(),
                    ttl_s: u32::try_from(left).unwrap_or(TTL_MAX_S).max(1),
                }
            }
            None => Cached::Missing,
        })
    }

    /// Keeps `addrs` for `name` for `ttl_s`, clamped.
    pub fn put_found(&mut self, name: &str, addrs: Vec<Ipv4>, ttl_s: u32, now: u64) {
        let expires = now.saturating_add(u64::from(clamp_ttl(ttl_s)) * NS_PER_S);
        self.put(name, Some(addrs), expires);
    }

    /// Keeps "no address" for `name` for [`NEGATIVE_TTL_S`].
    pub fn put_missing(&mut self, name: &str, now: u64) {
        let expires = now.saturating_add(u64::from(NEGATIVE_TTL_S) * NS_PER_S);
        self.put(name, None, expires);
    }

    /// How many names are kept (expired ones included until they are looked up or evicted).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is kept.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn put(&mut self, name: &str, addrs: Option<Vec<Ipv4>>, expires: u64) {
        if !self.entries.contains_key(name) && self.entries.len() >= self.cap {
            let first = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.expires)
                .map(|(n, _)| n.clone());
            if let Some(first) = first {
                self.entries.remove(&first);
            }
        }
        self.entries.insert(name.into(), Entry { addrs, expires });
    }
}
