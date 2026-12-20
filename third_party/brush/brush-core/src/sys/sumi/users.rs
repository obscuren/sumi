//! Users on Sumi, from `std` alone (Sumi patch 2; ruling L6): who the shell runs as is its
//! embedder's word for its uid and euid ([`set_own_ids`], Sumi patch 18: Fude reads them from
//! the kernel's stamp on a message it sends itself) and its environment's (`USER`, `HOME`,
//! `SHELL` from the login service; `UID` and `EUID` only when the embedder said nothing), and
//! other accounts and groups are the embedder's accounts service's if it installed one (Sumi
//! patch 16: [`accounts`], so accounts made while the system runs are seen), else
//! `/etc/passwd`'s and `/etc/group`'s, with no fallback (patch 22: no boot module holds them)
//! ([`etc`]).
//! brush makes `UID` and `EUID` shell variables from these, read-only and not exported, as
//! bash does. Nothing here compares a uid
//! with root's: on Sumi no rule is a root check, and the prompt's `#` is not shown.

use std::path::PathBuf;
use std::sync::{PoisonError, RwLock};

use super::accounts::{self, Answer, Query, User};
use super::etc;
use crate::error;

/// A number from the environment variable `name`.
fn env_number(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.parse().ok()
}

/// The shell's own uid and euid as the embedder gave them ([`set_own_ids`]), if it did.
static OWN_IDS: RwLock<Option<(u32, u32)>> = RwLock::new(None);

/// Tells brush the shell's own uid and euid (Sumi patch 18), in place of any told before.
/// Call it before the shell is built: brush reads them for `UID` and `EUID` then, before the
/// environment, which they replace. An embedder seam as patch 16's [`accounts::set_accounts`]:
/// brush speaks no Sumi protocol, and the embedder reads them from the kernel.
pub fn set_own_ids(uid: u32, euid: u32) {
    *OWN_IDS.write().unwrap_or_else(PoisonError::into_inner) = Some((uid, euid));
}

/// Forgets the ids [`set_own_ids`] gave: the environment answers again.
#[cfg(test)]
fn clear_own_ids() {
    *OWN_IDS.write().unwrap_or_else(PoisonError::into_inner) = None;
}

/// The ids [`set_own_ids`] gave, if any.
fn own_ids() -> Option<(u32, u32)> {
    *OWN_IDS.read().unwrap_or_else(PoisonError::into_inner)
}

impl From<etc::Account<'_>> for User {
    fn from(a: etc::Account<'_>) -> Self {
        Self {
            name: a.name.to_owned(),
            uid: a.uid,
            gid: a.gid,
            home: a.home.to_owned(),
            shell: a.shell.to_owned(),
        }
    }
}

/// The user `query` (`UserByName` or `UserByUid`) names: the embedder's accounts service
/// first, then `passwd` (the accounts file's text) if it is not installed or cannot say. If it
/// says there is no such user, there is none: a removed account is not read from the files.
fn find_user(query: Query<'_>, passwd: &str) -> Option<User> {
    match accounts::ask(query) {
        Some(Answer::User(user)) => return Some(user),
        Some(Answer::Missing) => return None,
        Some(Answer::Groups(_)) | None => {}
    }
    etc::accounts(passwd)
        .find(|a| match query {
            Query::UserByName(name) => a.name == name,
            Query::UserByUid(uid) => a.uid == uid,
            Query::GroupsOf(_) => false,
        })
        .map(User::from)
}

/// `f` of the shell's own account: its uid's ([`get_current_uid`]'s ways), else `USER`'s.
fn own_account<T>(f: impl FnOnce(User) -> T) -> Option<T> {
    let uid = own_ids().map(|(uid, _)| uid).or_else(|| env_number("UID"));
    let user = std::env::var("USER").ok();
    let query = match (uid, user.as_deref()) {
        (Some(uid), _) => Query::UserByUid(uid),
        (None, Some(name)) => Query::UserByName(name),
        (None, None) => return None,
    };
    find_user(query, &etc::read(etc::PASSWD)).map(f)
}

fn not_known(what: &'static str) -> error::Error {
    error::ErrorKind::NotSupportedOnThisPlatform(what).into()
}

pub(crate) fn get_user_home_dir(username: &str) -> Option<PathBuf> {
    find_user(Query::UserByName(username), &etc::read(etc::PASSWD)).map(|a| PathBuf::from(a.home))
}

pub(crate) fn get_current_user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

pub(crate) fn get_current_user_default_shell() -> Option<PathBuf> {
    std::env::var_os("SHELL").map(PathBuf::from)
}

pub(crate) const fn is_root() -> bool {
    false
}

pub(crate) fn get_current_uid() -> Result<u32, error::Error> {
    own_ids()
        .map(|(uid, _)| uid)
        .or_else(|| env_number("UID"))
        .or_else(|| own_account(|a| a.uid))
        .ok_or_else(|| not_known("getting current uid"))
}

pub(crate) fn get_current_gid() -> Result<u32, error::Error> {
    own_account(|a| a.gid).ok_or_else(|| not_known("getting current gid"))
}

pub(crate) fn get_effective_uid() -> Result<u32, error::Error> {
    if let Some((_, euid)) = own_ids() {
        return Ok(euid);
    }
    env_number("EUID").map_or_else(get_current_uid, Ok)
}

pub(crate) fn get_effective_gid() -> Result<u32, error::Error> {
    get_current_gid()
}

pub(crate) fn get_current_username() -> Result<String, error::Error> {
    std::env::var("USER")
        .ok()
        .or_else(|| own_account(|a| a.name))
        .ok_or_else(|| not_known("getting current username"))
}

pub(crate) fn get_user_group_ids() -> Result<Vec<u32>, error::Error> {
    if let Some(Answer::Groups(ids)) = get_current_uid()
        .ok()
        .and_then(|uid| accounts::ask(Query::GroupsOf(uid)))
    {
        return Ok(ids);
    }
    let name = get_current_username()?;
    let mut ids: Vec<u32> = own_account(|a| a.gid).into_iter().collect();
    let group = etc::read(etc::GROUP);
    for g in etc::groups(&group) {
        if g.members.contains(&name.as_str()) && !ids.contains(&g.gid) {
            ids.push(g.gid);
        }
    }
    Ok(ids)
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the signature on other platforms"
)]
pub(crate) fn get_all_users() -> Result<Vec<String>, error::Error> {
    let passwd = etc::read(etc::PASSWD);
    Ok(etc::accounts(&passwd).map(|a| a.name.to_owned()).collect())
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "matches the signature on other platforms"
)]
pub(crate) fn get_all_groups() -> Result<Vec<String>, error::Error> {
    let group = etc::read(etc::GROUP);
    Ok(etc::groups(&group).map(|g| g.name.to_owned()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:0:0:root:/home/root:/bin/fude\n\
                          shelltest:1002:1002:Shell Test:/home/shelltest:/bin/fude\n";

    fn bob() -> User {
        User {
            name: "bob".into(),
            uid: 1003,
            gid: 1003,
            home: "/home/bob".into(),
            shell: "/bin/fude".into(),
        }
    }

    /// Patch 16: an account made while the system runs, which the files lack, comes from the
    /// embedder's service; with none installed, or when it cannot say, the files answer; when it
    /// says there is no such account, none does. (One test: the lookup is the process's.)
    #[test]
    fn other_accounts_come_from_the_service() {
        // None installed: the files.
        clear_for_test();
        assert_eq!(
            find_user(Query::UserByName("shelltest"), PASSWD).map(|u| u.uid),
            Some(1002)
        );
        assert_eq!(find_user(Query::UserByName("bob"), PASSWD), None);
        assert_eq!(find_user(Query::UserByUid(1003), PASSWD), None);

        // Installed, answering for bob only; it cannot say about anyone else.
        accounts::set_accounts(|q| match q {
            Query::UserByName("bob") | Query::UserByUid(1003) => Some(Answer::User(bob())),
            Query::UserByName("ghost") => Some(Answer::Missing),
            Query::GroupsOf(1003) => Some(Answer::Groups(vec![1003, 10])),
            _ => None,
        });
        assert_eq!(find_user(Query::UserByName("bob"), PASSWD), Some(bob()));
        assert_eq!(find_user(Query::UserByUid(1003), PASSWD), Some(bob()));
        // It answers nothing: the files still do.
        assert_eq!(
            find_user(Query::UserByName("shelltest"), PASSWD).map(|u| u.home),
            Some("/home/shelltest".to_owned())
        );
        // It says there is none: a user the files still hold is gone.
        let with_ghost = format!("{PASSWD}ghost:1500:1500::/home/ghost:/bin/fude\n");
        assert_eq!(find_user(Query::UserByName("ghost"), &with_ghost), None);
        assert_eq!(
            get_user_home_dir("bob").as_deref(),
            Some(std::path::Path::new("/home/bob"))
        );
        assert_eq!(
            accounts::ask(Query::GroupsOf(1003)),
            Some(Answer::Groups(vec![1003, 10]))
        );

        // Removed again: the files alone.
        clear_for_test();
        assert_eq!(find_user(Query::UserByName("bob"), PASSWD), None);
        assert!(accounts::ask(Query::UserByUid(1)).is_none());
    }

    fn clear_for_test() {
        accounts::clear_accounts();
    }

    /// Patch 18: the shell's own uid and euid are the ones the embedder read (Fude: the
    /// kernel's stamp) before the shell starts, not the environment's: brush sets `UID` and
    /// `EUID` from them as shell variables it does not export. Without them, the environment
    /// answers as before (a shell started by a starter that does not set them).
    #[test]
    fn own_ids_come_from_the_embedder() {
        set_own_ids(1002, 1002);
        assert_eq!(get_current_uid().ok(), Some(1002));
        assert_eq!(get_effective_uid().ok(), Some(1002));
        // Not the environment's, whatever it says (the host's `UID`, if it exports one).
        set_own_ids(1500, 1501);
        assert_eq!(get_current_uid().ok(), Some(1500));
        assert_eq!(get_effective_uid().ok(), Some(1501));
        clear_own_ids();
        assert_eq!(get_current_uid().ok(), env_number("UID"));
    }
}
