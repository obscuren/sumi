//! Accounts (consoles spec §16.2, §16.3): the pure parts `accountd` and xtask share.
//!
//! - [`files`]: the passwd, group and hash files.
//! - Hashing: Argon2id through RustCrypto's `argon2` (the plan's decision), written as PHC
//!   strings (`$argon2id$v=19$m=…,t=…,p=…$salt$hash`) that keep their costs, so [`PARAMS`] can
//!   be raised later and old hashes still verify. [`hash`] makes one from a salt the caller
//!   brings ([`SALT_LEN`] bytes: `random_get` on Sumi, the Mac's `OsRng` in xtask, ruling K11);
//!   [`verify`] checks one, refusing costs past [`M_KIB_MAX`] and [`T_MAX`] (a hash file holds
//!   nothing else, but `accountd` would not run out of memory on one).
//! - [`check_password`]: a name with no hash (no account, or root's empty one) costs the same
//!   as a wrong password: a fixed dummy hash ([`dummy_hash`]) is verified and the answer is
//!   no.
//! - [`Accounts`]: the users, groups and hashes `accountd` keeps in memory (changes last until
//!   reboot, spec §16.3), with the queries and the admin changes.
//! - [`limit`]: the rate limit of verifications, per user name.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod files;
pub mod limit;

#[cfg(test)]
mod tests;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use sumi_abi::MAX_GROUPS;

pub use files::{Group, User};
pub use zeroize::{Zeroize, Zeroizing};

/// Argon2id's costs: memory in KiB, passes, lanes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

/// The costs new hashes are made with (plan 7d Task 2, ruling K12): never below OWASP's
/// minimum for Argon2id, m = 19 456 KiB, t = 2, p = 1. Measured under TCG in the login boot
/// (`accountd  verify took N ms`, three checks, 3 boots at once, 2026-12-08): t = 2 took
/// 166–187 ms, t = 8 674–702 ms, t = 9 758–788 ms. The plan raises t to the largest under
/// 800 ms: t = 9 passes by 12 ms, within the noise, so t = 8 (about 100 ms to spare; the boot
/// fails past 1000 ms). The plan raises t first, then m; t alone reaches the bound, so m
/// stays at the minimum.
pub const PARAMS: Cost = Cost {
    m_kib: 19_456,
    t: 8,
    p: 1,
};

/// The most memory a hash may ask for (KiB): `accountd`'s cap holds one verification of it.
pub const M_KIB_MAX: u32 = 32 * 1024;
/// The most passes a hash may ask for.
pub const T_MAX: u32 = 16;
/// The bytes of a salt.
pub const SALT_LEN: usize = 16;
/// The longest password (protocol `accounts`' limit too).
pub const PASSWORD_MAX: usize = 256;

/// Why a hash could not be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashError {
    /// Costs Argon2 refuses.
    Cost,
    /// A password longer than [`PASSWORD_MAX`].
    TooLong,
    /// The hash failed (out of memory, among others).
    Failed,
}

fn argon2(cost: Cost) -> Result<Argon2<'static>, HashError> {
    let params = Params::new(cost.m_kib, cost.t, cost.p, None).map_err(|_| HashError::Cost)?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// The PHC string of `password` hashed with [`PARAMS`] and `salt`.
pub fn hash(password: &[u8], salt: &[u8; SALT_LEN]) -> Result<String, HashError> {
    hash_with(PARAMS, password, salt)
}

/// The PHC string of `password` hashed with `cost` and `salt` (tests make hashes with other
/// costs; everything else uses [`hash`]).
pub fn hash_with(cost: Cost, password: &[u8], salt: &[u8; SALT_LEN]) -> Result<String, HashError> {
    if password.len() > PASSWORD_MAX {
        return Err(HashError::TooLong);
    }
    let salt = SaltString::encode_b64(salt).map_err(|_| HashError::Failed)?;
    let hash = argon2(cost)?
        .hash_password(password, &salt)
        .map_err(|_| HashError::Failed)?;
    Ok(hash.to_string())
}

/// The costs `phc` asks for, if it is an Argon2id hash of version 19 with one lane within
/// [`M_KIB_MAX`] and [`T_MAX`]; `None` for anything else.
pub fn cost_of(phc: &str) -> Option<Cost> {
    let hash = PasswordHash::new(phc).ok()?;
    if hash.algorithm.as_str() != "argon2id" || hash.version != Some(0x13) {
        return None;
    }
    let params = Params::try_from(&hash).ok()?;
    let cost = Cost {
        m_kib: params.m_cost(),
        t: params.t_cost(),
        p: params.p_cost(),
    };
    (cost.m_kib <= M_KIB_MAX && cost.t <= T_MAX && cost.p == 1 && hash.hash.is_some())
        .then_some(cost)
}

/// Whether `password` matches the PHC string `phc`, with the costs `phc` keeps. False for a
/// hash [`cost_of`] refuses, a password longer than [`PASSWORD_MAX`], or any failure.
pub fn verify(phc: &str, password: &[u8]) -> bool {
    if password.len() > PASSWORD_MAX || cost_of(phc).is_none() {
        return false;
    }
    let Ok(hash) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default().verify_password(password, &hash).is_ok()
}

/// A hash no password matches, with [`PARAMS`]' costs, so that verifying it takes as long as
/// a real one: a fixed salt and a fixed output (an all-zero Argon2 output is as likely as any
/// other, 2⁻²⁵⁶).
pub fn dummy_hash() -> String {
    alloc::format!(
        "$argon2id$v=19$m={},t={},p={}$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        PARAMS.m_kib,
        PARAMS.t,
        PARAMS.p
    )
}

/// Checks `password` against `stored` (a user's PHC string) with `verify`; a name with no hash
/// (`None`: no such account; or root's empty hash) verifies [`dummy_hash`] instead and is a
/// no whatever that says, so it takes the same path and time as a wrong password.
pub fn check_password(
    stored: Option<&str>,
    password: &[u8],
    verify: impl FnOnce(&str, &[u8]) -> bool,
) -> bool {
    match stored {
        Some(phc) if !phc.is_empty() => verify(phc, password),
        _ => {
            let _ = verify(&dummy_hash(), password);
            false
        }
    }
}

/// Why `accountd` refused a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No such user or group.
    NotFound,
    /// A name or uid that exists already.
    Exists,
    /// A field that breaks the files' rules.
    Invalid,
    /// Past a limit ([`files::USERS_MAX`], [`MAX_GROUPS`], [`files::MEMBERS_MAX`]).
    Full,
}

impl Refused {
    /// The status `accountd` answers it with (ruling K5): `NOT_FOUND`, `EXISTS`, the kernel's
    /// `Invalid`, `NO_SPACE`.
    pub const fn status(self) -> sumi_proto::Status {
        match self {
            Refused::NotFound => sumi_proto::NOT_FOUND,
            Refused::Exists => sumi_proto::EXISTS,
            Refused::Invalid => sumi_proto::from_error(sumi_abi::Error::Invalid),
            Refused::Full => sumi_proto::NO_SPACE,
        }
    }
}

/// The users, groups and hashes `accountd` keeps (see the crate docs).
#[derive(Clone, Debug, Default)]
pub struct Accounts {
    users: Vec<User>,
    groups: Vec<Group>,
    /// `(name, PHC string)`; empty for an account that cannot log in.
    hashes: Vec<(String, String)>,
}

/// A file that would not load: which, and its first bad line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadError {
    pub file: &'static str,
    pub line: files::Line,
}

impl Accounts {
    /// The accounts of the three files' text. A hash for a name with no user is refused (on
    /// its line); a user without a hash cannot log in.
    pub fn load(passwd: &str, group: &str, hashes_text: &str) -> Result<Accounts, LoadError> {
        let users = files::parse_passwd(passwd).map_err(|line| LoadError {
            file: "passwd",
            line,
        })?;
        let groups = files::parse_group(group).map_err(|line| LoadError {
            file: "group",
            line,
        })?;
        let hashes = files::parse_hashes(hashes_text).map_err(|line| LoadError {
            file: "hashes",
            line,
        })?;
        if let Some((name, _)) = hashes
            .iter()
            .find(|(name, _)| !users.iter().any(|u| &u.name == name))
        {
            // The line of its record (the parser accepted the file, so it is there).
            let line = hashes_text
                .lines()
                .position(|l| l.split(':').next() == Some(name.as_str()))
                .map_or(u32::MAX, |i| u32::try_from(i + 1).unwrap_or(u32::MAX));
            return Err(LoadError {
                file: "hashes",
                line: files::Line {
                    line,
                    why: "a hash for no user",
                },
            });
        }
        Ok(Accounts {
            users,
            groups,
            hashes,
        })
    }

    pub fn users(&self) -> &[User] {
        &self.users
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    pub fn user_by_name(&self, name: &str) -> Option<&User> {
        self.users.iter().find(|u| u.name == name)
    }

    pub fn user_by_uid(&self, uid: u32) -> Option<&User> {
        self.users.iter().find(|u| u.uid == uid)
    }

    pub fn group_by_gid(&self, gid: u32) -> Option<&Group> {
        self.groups.iter().find(|g| g.gid == gid)
    }

    pub fn group_by_name(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.name == name)
    }

    /// The groups of the user `uid`: its primary group first, then every group that lists it,
    /// in file order, at most [`MAX_GROUPS`] (what an identity holds). `None` if no user has
    /// that uid.
    pub fn groups_of(&self, uid: u32) -> Option<Vec<u32>> {
        let user = self.user_by_uid(uid)?;
        let mut gids = alloc::vec![user.gid];
        for g in &self.groups {
            if gids.len() == MAX_GROUPS {
                break;
            }
            if g.gid != user.gid && g.members.contains(&user.name) {
                gids.push(g.gid);
            }
        }
        Some(gids)
    }

    /// The PHC string of `name`'s password: `None` if there is no such user or it cannot log
    /// in (no hash, or an empty one).
    pub fn hash_of(&self, name: &str) -> Option<&str> {
        self.hashes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, phc)| phc.as_str())
            .filter(|phc| !phc.is_empty())
    }

    /// Sets `name`'s hash to the PHC string `phc`.
    pub fn set_hash(&mut self, name: &str, phc: String) -> Result<(), Refused> {
        if self.user_by_name(name).is_none() {
            return Err(Refused::NotFound);
        }
        if phc.is_empty() || !phc.starts_with('$') || phc.len() > files::PHC_LEN_MAX {
            return Err(Refused::Invalid);
        }
        match self.hashes.iter_mut().find(|(n, _)| n == name) {
            Some((_, old)) => *old = phc,
            None => self.hashes.push((name.to_string(), phc)),
        }
        Ok(())
    }

    /// Adds `user` (with no password: it cannot log in until one is set), and a group of its
    /// own name and gid if no group has that gid.
    pub fn add_user(&mut self, user: User) -> Result<(), Refused> {
        let passwd = files::write_passwd(core::slice::from_ref(&user));
        if files::parse_passwd(&passwd).is_err() {
            return Err(Refused::Invalid);
        }
        if self.user_by_name(&user.name).is_some() || self.user_by_uid(user.uid).is_some() {
            return Err(Refused::Exists);
        }
        if self.users.len() >= files::USERS_MAX {
            return Err(Refused::Full);
        }
        let own_group = self.group_by_gid(user.gid).is_none();
        if own_group {
            if self.group_by_name(&user.name).is_some() {
                return Err(Refused::Exists);
            }
            if self.groups.len() >= files::GROUPS_MAX {
                return Err(Refused::Full);
            }
            self.groups.push(Group {
                name: user.name.clone(),
                gid: user.gid,
                members: Vec::new(),
            });
        }
        self.users.push(user);
        Ok(())
    }

    /// Removes the user `name`, its hash, and its name from every group's members.
    pub fn remove_user(&mut self, name: &str) -> Result<(), Refused> {
        let at = self
            .users
            .iter()
            .position(|u| u.name == name)
            .ok_or(Refused::NotFound)?;
        self.users.remove(at);
        self.hashes.retain(|(n, _)| n != name);
        for g in &mut self.groups {
            g.members.retain(|m| m != name);
        }
        Ok(())
    }

    /// Makes `name` a member of exactly the groups named `groups` (besides its primary group,
    /// which needs no listing): listed in those, removed from every other.
    pub fn set_groups(&mut self, name: &str, groups: &[&str]) -> Result<(), Refused> {
        let user = self.user_by_name(name).ok_or(Refused::NotFound)?;
        let primary = user.gid;
        let mut extra = 0;
        for (i, g) in groups.iter().enumerate() {
            let group = self.group_by_name(g).ok_or(Refused::NotFound)?;
            if groups[..i].contains(g) {
                return Err(Refused::Invalid);
            }
            if group.gid != primary {
                extra += 1;
            }
        }
        if extra + 1 > MAX_GROUPS {
            return Err(Refused::Full);
        }
        for g in &self.groups {
            let wanted = groups.contains(&g.name.as_str());
            let listed = g.members.iter().any(|m| m == name);
            if wanted && !listed && g.members.len() >= files::MEMBERS_MAX {
                return Err(Refused::Full);
            }
        }
        for g in &mut self.groups {
            let wanted = groups.contains(&g.name.as_str());
            let listed = g.members.iter().any(|m| m == name);
            if wanted && !listed {
                g.members.push(name.to_string());
            } else if !wanted && listed {
                g.members.retain(|m| m != name);
            }
        }
        Ok(())
    }
}
