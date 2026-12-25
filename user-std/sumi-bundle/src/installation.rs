//! Installation continuity is decided by the broker. A scan alone cannot
//! prove a move. An unverified replacement always gets a fresh record.
use crate::{
    Error, Result,
    catalogue::{Entry, Location, MAX_ENTRIES, Origin},
    code::{Bound, CodeSet, Digest, Frozen},
};
use std::collections::BTreeMap;

/// How many apps come with the system and start sealed from the boot image. The table of
/// the broker (`appd::system::APPS`) has this many.
pub const SYSTEM_APPS: usize = 2;
/// Both mutable catalogue roots, and the apps of the system, which are in neither. So full
/// folders leave room for these.
pub const MAX_INSTALLATIONS: usize = 2 * MAX_ENTRIES + SYSTEM_APPS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub installation: Digest,
    pub code: Digest,
    pub manifest: Digest,
    pub id: String,
}
#[derive(Clone)]
pub struct Registry {
    user: u32,
    namespace: Digest,
    next: u64,
    records: BTreeMap<Location, Record>,
}
impl Registry {
    /// A persistent issuer must atomically save the counter with its records
    /// or supply a fresh broker namespace on recovery. Never use an app ID.
    pub fn new(user: u32, namespace: Digest) -> Result<Self> {
        if namespace == [0; 32] {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            user,
            namespace,
            next: 0,
            records: BTreeMap::new(),
        })
    }
    pub fn issuer(&self) -> (u32, Digest, u64) {
        (self.user, self.namespace, self.next)
    }
    pub fn entries(&self) -> impl Iterator<Item = (&Location, &Record)> {
        self.records.iter()
    }
    /// Input must come from the broker's private store. Reject recovery
    /// that could alias two installations or reuse a previously issued ID.
    pub fn restore(
        user: u32,
        namespace: Digest,
        next: u64,
        records: Vec<(Location, Record)>,
    ) -> Result<Self> {
        if records.len() > MAX_INSTALLATIONS || next < records.len() as u64 {
            return Err(Error::Limit);
        }
        let mut reg = Self::new(user, namespace)?;
        reg.next = next;
        let mut seen = std::collections::BTreeSet::new();
        for (at, r) in records {
            if r.id.len() > 128
                || !r.id.contains('.')
                || !r.id.split('.').all(crate::token)
                || r.installation == [0; 32]
                || !seen.insert(r.installation)
                || Location::new(at.origin, &at.directory)? != at
                || reg.records.insert(at, r).is_some()
            {
                return Err(Error::Invalid("installation record"));
            }
        }
        Ok(reg)
    }
    pub fn get(&self, at: &Location) -> Option<&Record> {
        self.records.get(at)
    }
    pub fn remove(&mut self, at: &Location) -> Option<Record> {
        self.records.remove(at)
    }
    /// Returns the new issuer key and the record whose live rights must be retired.
    pub fn install<F: Frozen>(
        &mut self,
        entry: &Entry,
        set: &CodeSet<F>,
    ) -> Result<(Digest, Option<Record>)> {
        if entry.source != set.source() {
            return Err(Error::Changed);
        }
        if self.records.len() >= MAX_INSTALLATIONS && !self.records.contains_key(&entry.location) {
            return Err(Error::Limit);
        }
        self.next = self.next.checked_add(1).ok_or(Error::Limit)?;
        let mut h = blake3::Hasher::new_derive_key("org.sumi.sab.installation.v1");
        h.update(&self.namespace);
        h.update(&self.user.to_le_bytes());
        h.update(&self.next.to_le_bytes());
        h.update(&[match entry.location.origin {
            Origin::System => 1,
            Origin::Home => 2,
        }]);
        h.update(&set.digest());
        h.update(entry.manifest.application.id.as_bytes());
        let installation = *h.finalize().as_bytes();
        let record = Record {
            installation,
            code: set.digest(),
            manifest: entry.source,
            id: entry.manifest.application.id.clone(),
        };
        Ok((
            installation,
            self.records.insert(entry.location.clone(), record),
        ))
    }
    /// Called only as part of an authenticated move or metadata update.
    /// A different code set requires a new installation and a fresh review.
    pub fn relocate<F: Frozen>(
        &mut self,
        from: &Location,
        expected: Digest,
        entry: &Entry,
        set: &CodeSet<F>,
    ) -> Result<()> {
        let old = self.records.get(from).ok_or(Error::Missing)?;
        if old.installation != expected
            || entry.location.origin != from.origin
            || old.id != entry.manifest.application.id
            || old.code != set.digest()
            || entry.source != set.source()
        {
            return Err(Error::Changed);
        }
        if from != &entry.location && self.records.contains_key(&entry.location) {
            return Err(Error::Ambiguous);
        }
        let mut moved = self.records.remove(from).ok_or(Error::Missing)?;
        moved.manifest = entry.source;
        self.records.insert(entry.location.clone(), moved);
        Ok(())
    }
    pub fn launch_bound<F: Frozen>(
        &self,
        at: &Location,
        expected: &Record,
        set: CodeSet<F>,
    ) -> Result<Bound<F>> {
        let live = self.get(at).ok_or(Error::Missing)?;
        if live != expected {
            return Err(Error::Changed);
        }
        set.into_bound(live.manifest, live.code)
    }
    pub fn launch_static<F: Frozen>(
        &self,
        at: &Location,
        expected: &Record,
        set: CodeSet<F>,
    ) -> Result<F> {
        let live = self.get(at).ok_or(Error::Missing)?;
        if live != expected {
            return Err(Error::Changed);
        }
        set.into_static(live.manifest, live.code)
    }
}
