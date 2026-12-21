//! `accountd`, the accounts service (consoles spec §16.2; plan 7d Task 2). `init` starts it with
//! its own Kura volume (phase 10 stage 3, `storage = own`), added to its view at
//! `/var/private/accountd` and given as the start handle `storage`. Since KuraFS 6M-2 it takes
//! nothing from `/boot`: no boot module holds account files or hashes (invariant K-R6).
//!
//! 1. **Its record** (phase 10 stage 3, decision C5; [`store`]): the four files `passwd`,
//!    `group`, `hashes` and `retired` in its storage are loaded ([`Accounts::load`], and
//!    `Accounts::with_retired` of the retired numbers) after the start's recovery of a change
//!    cut short (C4; `store::start`): `{n} users, {m} groups (from storage)`. Then it asks
//!    `kurafsd` the installation state (`INSTALL_STATE` on its storage connection; KuraFS
//!    6M-3b, [`setup::start`]); one it cannot ask exits 5.
//!    - A record on a writable pool not marked provisioned (a cut between the first
//!      administrator's save and the mark, or a pool made before 6M-3a): its public copies,
//!      then `PROVISION` (`provisioning completed from the saved record`; a failure exits 5),
//!      then served.
//!    - A record on a read-only fresh installation (that cut, booted read-only): exit 6, as
//!      login waits for the mark; on a read-only pool from before 6M-3a, served unmarked
//!      (owner ruling Q5: a read-only pool boots normally).
//!    - No record on a writable fresh installation: the **setup mode** (item 3).
//!    - No record otherwise: `accountd` makes, restores or imports none (KuraFS 6M-2; recovery
//!      spec, "First boot": a missing database on an existing system is never a first boot):
//!      it logs `no account record in /var/private/accountd: not a first boot` (on a read-only
//!      fresh one, that it cannot create the first administrator) and exits 6, `restart =
//!      always` starts it again until its supervisor gives up, and `init` then starts the
//!      recovery console for missing accounts (K-R3).
//!
//!    Without the `storage` handle it exits 1. A file it cannot load is logged with its line (never
//!    the line's text; a user in more than 16 groups by its uid) and `accountd` exits; so does a
//!    storage it cannot read or write at start, or one holding part of a record. It writes the
//!    public copies `/etc/passwd` and `/etc/group` (`0o644`) at start, when it has a record (before
//!    any `PROVISION`). After each change it renders its record ([`Record`]), saves it by C4's
//!    sequence (one commit), writes the copies, and only then answers. A save that fails is
//!    answered `IO` (ruling R76) and the change undone at once (the accounts are loaded again from
//!    the last record saved), so no later answer sees it: one that failed before its marker is
//!    logged; one that failed at or after it leaves the disk holding the old record or the new one,
//!    so `accountd` logs it and exits, and its restart loads whichever it is. When its storage's
//!    server is gone (`kurafsd` restarted: the start handle `storage` is closed, and the volume in
//!    its view is dead), it logs it once and exits, so that `restart = always` starts it again with
//!    the volume `kurafsd` serves now (ruling R75).
//! 2. Serves on `outgoing` (`serve::Server`), as `init` published it: an open of `""` is a
//!    query connection (`/svc/accounts`); the nodes `verify`, `admin` and `setup` (`NODE`
//!    opens, only from its supervisor) and an open of `""` on such a node's connection are a
//!    verify connection (`/admin/accounts/verify`), an admin connection
//!    (`/admin/accounts/admin`) and a setup connection (`/admin/accounts/setup`, which only
//!    `logind` keeps: a `sumi-config` rule). What a connection may do is decided by how it was
//!    opened, never by a uid (N10).
//! 3. **The setup mode** (KuraFS 6M-3b; invariant K-R7; [`setup`]): it serves no accounts,
//!    writes no copies, and answers `VERIFY` and every admin request `UNAVAILABLE`, so nobody
//!    logs in. On a setup connection `SETUP_STATE` answers whether the first administrator is
//!    wanted, being made, or made, and `CREATE_FIRST_ADMIN` is taken only while it is wanted
//!    (`BUSY` while another is made, `EXISTS` after, `Invalid` for a name, full name or
//!    password it cannot have). It hashes the password on the worker, builds the record
//!    (`Accounts::first_admin`: root, the groups root and admin, and the administrator, uid
//!    1000, in admin), saves it by C4's sequence with its copies (a copy that cannot be
//!    written is logged, as after any change), reads it back, and sends `PROVISION` (the
//!    homes it can make, a commit, the mark). The order is `setup::Setup::create`'s,
//!    host-tested. Only then is login enabled and the request
//!    answered `OK` (`first administrator <name> created`). A save that fails before its
//!    marker wants an administrator again; any later failure exits 5, and the restart finds
//!    the record and completes the mark: a saved record is never created again. `PROVISION`
//!    answering `IO` is no answer (the mark may be durable), so `accountd` exits and asks
//!    again at its restart.
//!
//! The requests:
//! - query: `LOOKUP_NAME`, `LOOKUP_UID`, `GROUPS_OF`, `GROUP`, `ME` (the stamp's uid) answer at
//!   once; `CHANGE_OWN` checks the old password of the stamp's uid's user and sets the new one.
//! - verify: `VERIFY` checks a name's password and answers the user and its groups, or
//!   `AccessDenied`.
//! - setup: `SETUP_STATE`, `CREATE_FIRST_ADMIN` (item 3), plus `LOGIN_HISTORY` and
//!   `RECORD_LOGIN` only once established (K-R7).
//! - admin: `ADD_USER` (answered by the `UserReply` of the user as stored: uid 0 is picked,
//!   ruling 76-C8 K1), `REMOVE_USER`, `SET_GROUPS`, `SET_PASSWORD`; an admin connection makes
//!   at most one change (`privd` hands out one-use connections, plan 7d Task 5), then
//!   `AccessDenied`. A system account (uid below 1000, or 65534) is never a target
//!   (`Invalid`, ruling 76-C8 I4): `sumi_accounts` refuses it, whoever asks.
//!
//! Password checks (`VERIFY`, `CHANGE_OWN`) go through the rate limit per user name
//! (`Gate`, invariant A2): a name with no account shares one key (`sumi_accounts::limit_key`,
//! host-tested) and verifies a dummy hash, so it takes the time a wrong password takes. Argon2
//! runs on a worker thread, one check at a time for the whole service, so lookups are answered
//! meanwhile, all in one working memory (`Memory`, `PARAMS`' 19 MiB) made at start: a check or
//! a new hash never allocates it, so a system short of memory cannot abort `accountd` through
//! a login or a `CHANGE_OWN` (review I1); if it cannot be made, `accountd` exits at start. The
//! worker wakes the loop with a user packet (`KEY_DONE`), and a timer (`KEY_TIMER`) wakes it
//! when a delay ends. A new hash is stored only if the user it was computed for still exists
//! with the same uid (`Accounts::set_hash_for`, phase 7.6 Task 2b): a user removed, and perhaps
//! added again under the name, while Argon2 ran keeps no password meant for the old one. Each
//! check logs `verify took N ms` (the time of Argon2 alone; ruling K12 bounds it). No reply
//! carries a hash, and no line logs a password or a hash. Passwords are cleared from memory
//! once checked (`Zeroizing`).
//!
//! Exit codes: 1 a bootstrap handle is missing (`outgoing` or `storage`); 2 the files would not
//! load; 3 no port, timer, server, worker or Argon2 memory; 4 the port failed; 5 the storage
//! could not be read or written at start or holds part of a record, its server is gone, a save
//! failed at or after its marker, the last record saved would not load back, the installation
//! state could not be asked, or a first administrator's record did not read back or its
//! provisioning could not be marked complete (KuraFS 6M-3b); 6 the storage holds no record
//! and the installation is not a writable fresh one, or holds one on a read-only fresh
//! installation (KuraFS 6M-2, 6M-3b).
//!
//! [`Accounts::load`]: sumi_accounts::Accounts::load
//! [`Record`]: sumi_accounts::Record
// `std::os::sumi::fs::OpenOptionsExt` (a storage file is private from its first instant).
#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

#[cfg(target_os = "sumi")]
mod program;
// The independent binary owns this worker. Exercise it with the other
// accountd tests without linking it into the installed service.
#[cfg(test)]
mod recovery;
#[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
mod setup;
#[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
mod store;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `accountd` runs only on Sumi; on the host its storage ([`store`]) is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("accountd runs on Sumi");
}
