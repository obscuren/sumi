//! `privd`, the privilege service (consoles spec §16.5; plan 7d Task 5). It holds the identity
//! authority (invariant A3: only it and `logind`), the process list (phase 7.6: it alone) and
//! a view of `/boot`, `/sys`, `/bin`, `/svc`,
//! `/tmp`, `/home`, `/dev` (what a session's view keeps, since phase 7.6 Task 1: it derives each
//! root program's view from its own), `/admin/devices`, `/admin/accounts/verify` and
//! `/admin/accounts/admin` (each by itself since KuraFS 6M-3b: `/admin/accounts` whole would
//! hold the setup node, which only `logind`'s view keeps), `/admin/homes`
//! (phase 7.6: the homes node, `ramfsd`'s then and `kurafsd`'s since phase 10 stage 3, in its
//! view alone), `/admin/sessions`, `/admin/net` (phase 11: `netd`'s grants) and
//! `/admin/display/prompt`; it serves `/svc/privilege` ([`sumi_proto::privilege`]).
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
//!    `LOOKUP_UID` its user's name; `GROUPS_OF` the user's groups now, which the policy's
//!    group test needs besides the stamp's (phase 7.6 Task 1, ruling 76-C8 I10; no answer
//!    passes no group test); the policy decides ([`privd::Privilege`]); unless the
//!    session's grant is remembered, `dispd` shows the admin box (`PROMPT` on
//!    `/admin/display/prompt`) on that session's screen; the password is checked with
//!    `VERIFY` of the **requester's** name on `/admin/accounts/verify`; then the grant:
//!    - `devices.restart <driver>`: `devd`'s `GRANT { driver, ACTION_RESTART, app }` on
//!      `/admin/devices`, counted for the requester's app (ruling K4), handed over;
//!    - `net.listen tcp:<port>` / `udp:<port>` ("allow listening on tcp port 8080") and
//!      `net.configure <iface>` ("change the network settings of net0"), phase 11 spec §5.4:
//!      `netd`'s `GRANT { action, app }` on `/admin/net`, counted for the requester's app,
//!      handed over: the client end of a grant channel whose other end `netd` keeps (a listen
//!      grant is shown in `Bind` on the requester's sockets and handed back; a configure grant
//!      takes `Configure` for its interface), good until it is closed;
//!    - `accounts.change <user>` ("set the password of <user>", ruling T5-I2), and since
//!      phase 7.6 `accounts.add <user>`, `accounts.remove <user>` (or `<user> -r`) and
//!      `accounts.groups <user> <list>` (spec §5.2): a connection `privd` serves itself
//!      ([`privd::AccountGrant`]), counted for the requester's app, that takes one request of
//!      the kind, the user and the fields the box named and refuses anything else
//!      (`AccessDenied`; rulings 76-C8 K1, I3). `SET_PASSWORD` and `SET_GROUPS` are passed on
//!      to `/admin/accounts/admin`. For an add, `privd` builds its own `ADD_USER` from the
//!      name and the full name, checks `/home/<user>` is not there, adds, and makes the home
//!      (`MAKE_HOME` on `/admin/homes`), removing the user again if that fails. For a removal
//!      it looks the user up (a system account is `Invalid`), refuses one with a session
//!      (`SESSIONS_OF_UID` on `/admin/sessions`: `BUSY`), removes the home (`REMOVE_HOME`:
//!      `NOT_EMPTY` without `-r` unless it is the skeleton alone), then the user, making the
//!      home again if that fails, and then has `logind` look each of the uid's sessions up
//!      again (`END_SESSIONS_OF_UID`), so a login that raced the removal ends. One account
//!      change at a time ([`privd::AccountChanges`]): once the policy allows one, a second is
//!      `BUSY` before any box, until the first's grant is spent or closed (a refused request
//!      holds nothing). An account change whose box line (`<program> wants to …`) would not
//!      fit `dispd`'s three rows is refused before any box (`NO_SPACE`, `… refused (too long
//!      to show in the box)`),
//!      and an `ADD_USER` whose full name holds `:` or a control character is refused on the
//!      grant;
//!    - `run-as-root <program>` (the box shows the command line, cut to at most
//!      [`privd::BOX_COMMAND_MAX`] characters, so that the box's three rows show it whole): the program started as uid 0, gid 0, groups
//!      `[0]` in the caller's job with the caller's `tty` and `fd:0`–`fd:2`, the caller's
//!      arguments and directory, in a view `privd` derives from its own with the session keep
//!      list (the caller's `ns` is closed unread) and with an environment `privd` builds
//!      ([`privd::root_environment`]: `PATH=/bin:/usr/local/bin:/usr/bin`, root's `HOME`, the caller's `TERM`, `LANG`,
//!      `LC_*` and a `TZ` naming no file); the reply carries the process and the child's
//!      `ctl` (ruling K17). At most [`privd::ROOT_PROGRAMS_PER_APP`] live views of root programs
//!      per requesting app (`BUSY` past that): a place is held until the program's view has
//!      ended, which may be long after the program (its background children hold the view);
//!      `privd` reads it from the view's quota (phase 7.6 Task 1, final fix wave ruling
//!      76-final-A, invariants A6 and A8). Nothing `privd` opened goes with it but `/sys` (A8's `sys`): a view is
//!      not an open directory, and an open through it carries the program's stamp (carried
//!      note O1). A root program gets no `session` (ruling 76-C8 m2): under `sudo fude` a `ps`
//!      lists the requester's job, not the session;
//!    - `processes.list` (phase 7.6 spec §5.4, `ps -a`; no target, "list every process"): a
//!      snapshot of every process through the process list (`init`'s grant `process_list`, a
//!      `READ`-only handle on the root job that only `privd` holds): `job_list`, then
//!      `process_info` of each pid (one that ended meanwhile is left out), written as
//!      `ProcessesPart`s on a fresh channel whose other end is the grant, nothing after the
//!      part marked last; `privd` holds its own end, watched for `PEER_CLOSED`, until the
//!      reader closes the grant (at most [`privd::SNAPSHOTS_PER_APP`] unread per requesting
//!      app). Never the handle: one look, which is what the box asked about.
//!    - `net.sockets` (phase 11 milestone 4, plan decision 5, `net sockets -a`; no target,
//!      "list every program's network connections"): `privd` asks `netd` for `Sockets` on
//!      `/admin/net` (its own connection, opened for the one call and closed; it holds no
//!      grant; a refusal's status is the requester's answer, as for `netd`'s grants) and
//!      writes the answer as one `SocketList` message, nothing after it, on a fresh channel
//!      whose other end is the grant; `privd` holds its own end, watched for `PEER_CLOSED`,
//!      until the reader closes the grant. Never a connection to `/admin/net`. It counts with
//!      the process lists: at most [`privd::SNAPSHOTS_PER_APP`] unread of both per requesting
//!      app (`BUSY` past that, before any box).
//! 3. Every decision is logged at `LOG_INFO` (`devices.restart i8042 for test: granted
//!    (password)`, `… refused (policy)`, `… cancelled`), each password set through a grant
//!    (`the password of guest: OK`) and each account change (`add user bob: OK`, `remove user
//!    bob: NOT_EMPTY`); never a password.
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
