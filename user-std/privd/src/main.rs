//! `privd`, the privilege service (consoles spec §16.5; plan 7d Task 5). It holds the identity
//! authority (invariant A3: only it and `logind`) and a view of `/boot`, `/sys`, `/bin`, `/svc/accounts`,
//! `/admin/devices`, `/admin/accounts`, `/admin/sessions` and `/admin/display/prompt`; it
//! serves `/svc/privilege` ([`sumi_proto::privilege`]).
//!
//! 1. At start it reads `/boot/etc/policy.conf` ([`sumi_policy`]) and finds its users' and
//!    groups' ids on `/svc/accounts`; a file it cannot read or parse refuses everything (its
//!    line is logged, never its text).
//! 2. Each `REQUEST` and `RUN_AS_ROOT` is decided on a thread of its own (at most
//!    [`WORKERS_MAX`] at once), so a box waiting for one user holds no one else up; and at
//!    most one waits per session, that is per requester's app (ruling T5-I1, [`privd::Pending`]:
//!    `BUSY` past that), so one program cannot hold every other user's box away. A request
//!    whose connection closes (its program ended, its job was killed) is withdrawn: its box
//!    comes down at once and nothing is done, whatever it would have answered (`… withdrawn
//!    (the requester left)`). Every refusal of a `RUN_AS_ROOT`, `BUSY` included, gives its
//!    handles back. The requester is the kernel's stamp on the message: its uid, groups and app.
//!    `SESSION_OF` on `/admin/sessions` names the app's session (in none: the screen in front);
//!    `LOOKUP_UID` its user's name; the policy decides ([`privd::Privilege`]); unless the
//!    session's grant is remembered, `dispd` shows the admin box (`PROMPT` on
//!    `/admin/display/prompt`) on that session's screen; the password is checked with
//!    `VERIFY` of the **requester's** name on `/admin/accounts/verify`; then the grant:
//!    - `devices.restart <driver>`: `devd`'s `GRANT { driver, ACTION_RESTART, app }` on
//!      `/admin/devices`, counted for the requester's app (ruling K4), handed over;
//!    - `accounts.change <user>` ("set the password of <user>", ruling T5-I2): a connection
//!      `privd` serves itself ([`privd::PasswordGrant`]), counted for the requester's app,
//!      that passes one `SET_PASSWORD` of that user on to `/admin/accounts/admin` and refuses
//!      anything else (`AccessDenied`); adding or removing users and setting groups are not
//!      reachable through `privd` in 7d;
//!    - `run-as-root <program>`: the program started as uid 0, gid 0, groups `[0]` in the
//!      caller's job with the caller's namespace, `tty` and `fd:0`–`fd:2` and its start-up
//!      message (arguments, environment, directory); the reply carries the process and the
//!      child's `ctl` (ruling K17). Nothing of `privd`'s own goes with it: its view (so no
//!      file connection `privd` opened, carried note O1) stays its own.
//! 3. Every decision is logged at `LOG_INFO` (`devices.restart i8042 for test: granted
//!    (password)`, `… refused (policy)`, `… cancelled`), and each password set through a
//!    grant (`the password of guest: OK`); never a password.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port, view or server; 3 the port failed.

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

#[cfg(target_os = "sumi")]
mod program;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `privd` runs only on Sumi; on the host its library is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("privd runs on Sumi");
}
