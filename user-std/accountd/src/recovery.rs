//! Password checks inside recovery's verification-only accountd (A1–A3, K9).
//!
//! A private storage connection supplies the current account record. There
//! is no filesystem path here, no way to finish an interrupted save and no
//! fallback to setup, public account copies or older roots. The caller must
//! discard the snapshot on any change of source or loss of the connection.
//!
//! Retain the worker across console sessions and rescans. Losing its
//! limiter must disable verification for this boot, since creating a new
//! worker on every reconnect would defeat the per-name delay (A2).

use sumi_accounts::limit::{Decision, Limiter};
use sumi_accounts::{
    Accounts, Memory, PARAMS, Record, Zeroize, check_password, files, limit_key, new_password_ok,
    system_account,
};

/// Parsed accounts at one pinned, provisioned, read-only root. The private
/// adapter is responsible for read bounds, file metadata, save-marker
/// exclusion and wiping its input buffers. No account data leaves this type.
pub(super) struct Snapshot(Accounts);

impl Snapshot {
    /// Parse the same four inputs as normal accountd. Even though a password
    /// check does not allocate IDs, a malformed retirement file means the
    /// record as a whole cannot be accepted.
    pub(super) fn load(record: &Record) -> Option<Self> {
        // A damaged group file must fail before member strings can
        // exhaust the verifier and disable protected actions for this boot.
        if !files::recovery_memberships_fit(&record.group) {
            return None;
        }
        let retired = files::parse_retired(&record.retired).ok()?;
        let accounts = Accounts::load(&record.passwd, &record.group, &record.hashes).ok()?;
        // The normal parser also accepts an empty database during setup.
        // Recovery must have a person to authenticate and group information.
        if accounts.groups().is_empty() || !accounts.users().iter().any(|u| !system_account(u.uid))
        {
            return None;
        }
        Some(Self(accounts.with_retired(retired)))
    }

    /// Only storage names the expected account. Keep unknown names on
    /// the ordinary password and rate-limit path. UID 0 is never a
    /// person and therefore cannot yield an owner verdict.
    pub(super) fn owner_scope(&self, name: &str) -> Scope<'static> {
        Scope::Owner(self.0.user_by_name(name).map_or(0, |user| user.uid))
    }
}

/// Borrow the original secret buffer. Even dropping an attempt before
/// verification wipes the input. The transport must clear its own envelope.
pub(super) struct Attempt<'a> {
    name: &'a str,
    password: &'a mut [u8],
}

impl<'a> Attempt<'a> {
    pub(super) fn new(name: &'a str, password: &'a mut [u8]) -> Self {
        Self { name, password }
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// Only the private service can select a scope. System policy comes from
/// the trusted boot module. For a personal request storage determines the
/// owner and must still bind the exact home volume, root and selection.
pub(super) enum Scope<'a> {
    System(&'a str),
    Owner(u32),
}

/// One serialized verifier with one preallocated Argon2 workspace. The
/// limiter retains counts across requests, never passwords or approvals.
pub(super) struct Worker {
    memory: Memory,
    limiter: Limiter,
    last_now: u64,
}

impl Worker {
    pub(super) fn new() -> Option<Self> {
        Some(Self {
            memory: Memory::new(PARAMS.m_kib)?,
            limiter: Limiter::new(),
            last_now: 0,
        })
    }

    /// Check one password for one active operation. The caller checks the
    /// exact challenge and its monotonic deadline (nanoseconds) in `live`.
    /// Return only the matching uid to the private handler. Storage must
    /// recheck the operation and current root before using that result.
    pub(super) fn prove_password(
        &mut self,
        snapshot: &Snapshot,
        attempt: Attempt<'_>,
        scope: Scope<'_>,
        mut clock: impl FnMut() -> u64,
        mut live: impl FnMut(u64) -> bool,
    ) -> Option<u32> {
        let start = clock();
        if start < self.last_now {
            return None;
        }
        self.last_now = start;
        if attempt.name.len() > files::NAME_LEN_MAX
            || !new_password_ok(attempt.password)
            || !live(start)
        {
            return None;
        }

        let accounts = &snapshot.0;
        let user = accounts.user_by_name(attempt.name);
        // Unknown names share both a limiter key and a dummy password
        // check. A rescan can change the set of names. Bound the table
        // to the maximum number of users plus the unknown key without
        // evicting any outstanding delays.
        let key = limit_key(user);
        if self.limiter.names() > files::USERS_MAX && self.limiter.failures(key) == 0 {
            return None;
        }
        match self.limiter.check(key, start) {
            Decision::Go => {}
            Decision::WaitUntil(_) => {
                self.limiter.gave_up(key);
                return None;
            }
            Decision::Busy => return None,
        }
        let ok = check_password(
            accounts.hash_of(attempt.name),
            attempt.password,
            |phc, bytes| self.memory.verify(phc, bytes),
        );
        drop(attempt);
        self.memory.clear();
        let end = clock();
        self.last_now = start.max(end);
        // A started check counts even if the request disappeared while
        // hashing. Measure the next delay from completion, never admission.
        self.limiter.done(key, ok, self.last_now);
        if end < start || !live(end) || !ok {
            return None;
        }

        let user = user?;
        if system_account(user.uid) {
            return None;
        }
        accounts.group_by_gid(user.gid)?;
        match scope {
            // A name alone is not a home mapping. Only the canonical
            // per-person path grants a personal operation. If another
            // account claims that same path, fail closed. The storage
            // service must additionally prove volume identity and uid.
            Scope::Owner(uid) => (user.uid == uid
                && user.home.strip_prefix("/home/") == Some(user.name.as_str())
                && !accounts
                    .users()
                    .iter()
                    .any(|u| u.uid != uid && u.home == user.home))
            .then_some(uid),
            Scope::System(boot_policy) => {
                // A resolved policy retains IDs, which may name different
                // people on another mount. Always resolve in this record.
                // Online password exemptions and remembered approvals have
                // no effect on a recovery check.
                let mut policy = sumi_policy::parse(boot_policy).ok()?;
                policy.resolve(
                    |name| accounts.user_by_name(name).map(|u| u.uid),
                    |name| accounts.group_by_name(name).map(|g| g.gid),
                );
                let groups = accounts.groups_of(user.uid)?;
                policy.decide("kura.maintenance", user.uid, &groups)?;
                Some(user.uid)
            }
        }
    }
}

#[cfg(test)]
mod tests;
