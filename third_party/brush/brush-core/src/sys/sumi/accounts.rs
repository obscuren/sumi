//! The embedder's accounts service (Sumi patch 16): accounts made while the system runs were not in
//! `/boot/etc`, the image's (which holds no accounts since patch 22), so Sumi's `users` asks the
//! embedder first. brush itself speaks no Sumi protocol (patch 2: `std` alone); Fude installs a
//! lookup over `/svc/accounts` with [`set_accounts`], as it installs its launcher and, in patch 18,
//! its own ids.
//!
//! The lookup answers `None` when it cannot say (no service, no answer): `users` then reads
//! `/etc`'s files ([`super::etc`], patch 22: no `/boot/etc` fallback). [`Answer::Missing`] is the
//! service saying there is no such account: `users` does not look in the files then (a removed
//! account stays removed).

use std::sync::{Arc, PoisonError, RwLock};

/// What `users` asks the lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Query<'a> {
    /// The user named so (`~bob`).
    UserByName(&'a str),
    /// The user with this uid (the shell's own account).
    UserByUid(u32),
    /// The groups of the user with this uid, the primary group first (`$GROUPS`).
    GroupsOf(u32),
}

/// A user, as the accounts file holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    /// The login name.
    pub name: String,
    /// The user number.
    pub uid: u32,
    /// The primary group's number.
    pub gid: u32,
    /// The home directory.
    pub home: String,
    /// The login shell.
    pub shell: String,
}

/// What the lookup answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The user asked for.
    User(User),
    /// The group numbers asked for.
    Groups(Vec<u32>),
    /// The service says there is no such account.
    Missing,
}

type Lookup = dyn Fn(Query<'_>) -> Option<Answer> + Send + Sync;

static LOOKUP: RwLock<Option<Arc<Lookup>>> = RwLock::new(None);

/// Installs `lookup` as the accounts service, in place of any before it. It runs on whichever
/// thread brush asks from, so it must be safe to call from several.
pub fn set_accounts(lookup: impl Fn(Query<'_>) -> Option<Answer> + Send + Sync + 'static) {
    *LOOKUP.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(lookup));
}

/// Removes the lookup: `users` reads the files alone again.
pub fn clear_accounts() {
    *LOOKUP.write().unwrap_or_else(PoisonError::into_inner) = None;
}

/// What the installed lookup answers to `query`; `None` if none is installed or it could not
/// say. The lock is not held while it runs.
pub(crate) fn ask(query: Query<'_>) -> Option<Answer> {
    let lookup = LOOKUP
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()?;
    lookup(query)
}
