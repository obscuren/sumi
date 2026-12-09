//! Users on Sumi, from `std` alone (Sumi patch 2; ruling L6): who the shell runs as is its
//! environment's (`USER`, `HOME`, `SHELL` from the login service; `UID` and `EUID`, which the
//! embedder sets from the accounts service), and other accounts and groups are
//! `/boot/etc/passwd`'s and `/boot/etc/group`'s ([`etc`]). Nothing here compares a uid with
//! root's: on Sumi no rule is a root check, and the prompt's `#` is not shown.

use std::path::PathBuf;

use super::etc;
use crate::error;

/// A number from the environment variable `name`.
fn env_number(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.parse().ok()
}

/// `f` of the shell's own account in the accounts file: `UID`'s, else `USER`'s.
fn own_account<T>(f: impl FnOnce(etc::Account<'_>) -> T) -> Option<T> {
    let passwd = etc::read(etc::PASSWD);
    let uid = env_number("UID");
    let user = std::env::var("USER").ok();
    let account = etc::accounts(&passwd).find(|a| match uid {
        Some(uid) => a.uid == uid,
        None => user.as_deref() == Some(a.name),
    })?;
    Some(f(account))
}

fn not_known(what: &'static str) -> error::Error {
    error::ErrorKind::NotSupportedOnThisPlatform(what).into()
}

pub(crate) fn get_user_home_dir(username: &str) -> Option<PathBuf> {
    let passwd = etc::read(etc::PASSWD);
    etc::accounts(&passwd)
        .find(|a| a.name == username)
        .map(|a| PathBuf::from(a.home))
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
    env_number("UID")
        .or_else(|| own_account(|a| a.uid))
        .ok_or_else(|| not_known("getting current uid"))
}

pub(crate) fn get_current_gid() -> Result<u32, error::Error> {
    own_account(|a| a.gid).ok_or_else(|| not_known("getting current gid"))
}

pub(crate) fn get_effective_uid() -> Result<u32, error::Error> {
    env_number("EUID").map_or_else(get_current_uid, Ok)
}

pub(crate) fn get_effective_gid() -> Result<u32, error::Error> {
    get_current_gid()
}

pub(crate) fn get_current_username() -> Result<String, error::Error> {
    std::env::var("USER")
        .ok()
        .or_else(|| own_account(|a| a.name.to_owned()))
        .ok_or_else(|| not_known("getting current username"))
}

pub(crate) fn get_user_group_ids() -> Result<Vec<u32>, error::Error> {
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
