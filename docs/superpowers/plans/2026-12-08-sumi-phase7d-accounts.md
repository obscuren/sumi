# Sumi Phase 7d (accounts, RAM files, login, privilege) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Users log in on every console: `accountd` keeps users, groups and password hashes to itself, `ramfsd` serves `/tmp` and home folders in RAM, `logind` runs the dialogue and starts each session as its own app, and `privd` grants one action at a time behind an admin box that `dispd` draws.

**Architecture:**
- **Task 1** fixes the open gap left by the hardening round, before anything hands out `/admin/devices`: a connection a service accepts on a node connection that `nsd` alone holds counts for the opener's app, as on `outgoing`.
- **Task 2:** `accountd` with its three connections; the host hashes the first account into the ramdisk; a node's private files.
- **Task 3:** `ramfsd` and the write side of the file protocol and of `std::fs`.
- **Task 4:** `logind`: the dialogue on each console, sessions as apps, the session's namespace, `■ login`.
- **Task 5:** `privd`: the policy file, requests, the admin box in `dispd`, one-use grants; `devctl`, `passwd`, `sudo`.
- **Task 6** closes the stage.

**Tech Stack:** the `std` toolchain of plan 7b for `accountd`, `ramfsd`, `logind`, `privd` and the three commands; the RustCrypto `argon2` crate (Task 2's decision), on the target and in xtask.

**Spec:** `docs/superpowers/specs/2026-12-07-sumi-consoles-design.md` §14.3, §16, §17, §19, §21; the follow-ups' "Left open by the hardening round". Plans 7a–7c must be done.

## Global Constraints

All Global Constraints of plans 7a, 7b and 7c apply. In addition:

- **Never a root check as a gate** (N10): `accountd`, `logind` and `privd` decide who may use a connection by how it was reached (the path, and so the view that holds it), never by uid. Only `privd` decides by user and group, from its policy file; files (`ramfsd`) are the planned exception, by owner, group and mode from the stamp.
- **Paths** (each in exactly the views named; the configs below are the only place they are granted):
  - `/svc/accounts` (query; every view), `/admin/accounts/verify` (`logind`, `privd`), `/admin/accounts/admin` (`privd`).
  - `/tmp`, `/home` (`ramfsd`; sessions and the test programs).
  - `/admin/login` (`logind`, opened by the consoles), `/admin/sessions` (`logind`; `privd` only).
  - `/svc/privilege` (`privd`; sessions), `/admin/display/prompt` (`dispd`; `privd` only), `/admin/display/marks` (`dispd`; `logind` and `privd`).
  - `/admin/devices` (`devd`; `privd` only in the normal config).
- **Protocols** (`sumi-proto`, each with round-trip, truncation and 10 000-input random tests): `accounts` 0xB00–0xB3F, `privilege` 0xC00–0xC0F, `sessions` 0xD00–0xD0F, `dispd`'s prompt 0x830–0x83F, the file protocol's write side 0x13–0x1F and directory changes 7–10.
- **Accounts files** (spec §16.2): `etc/passwd` (`name:uid:gid:full name:home:shell`), `etc/group` (`name:gid:member,member`) in the ramdisk under `/boot`, readable by anyone (no secrets); the hash file is a **private file** (Task 2), never under `/boot`. Uids: 0 root, 1–999 system, 1000 and up people. Root's line exists with no hash: root cannot log in.
- **Host prerequisites:** `conf/accounts.local` (git-ignored) for a normal image with the owner's account; without it xtask builds the normal image with root only and logs `xtask: no conf/accounts.local; nobody can log in` (the test images always carry the test user). The `argon2` crate and its dependencies are fetched by cargo (network on first build; `cargo fetch` before going offline).
- **The test user:** `test` (uid 1000, gid 1000, groups `test`, `admin`), password `sumi-test-password`, in `user/testconf/accounts` (committed: a test fixture, never in a normal image). A second test user `guest` (uid 1001, not in `admin`), same password, for refusals.
- **A login boot** (new in `cargo xtask test`): the consoles boot of plan 7c grows into it: its config now runs `accountd`, `ramfsd`, `logind`, `privd` in place of `termtest`; at most 300 s.

## Review Focus

1. **A password guessed through the verify connection by many requests at once** (several logins in parallel, or a loop from one console) must meet the delay per user, not per connection: `accountd` keeps one failure count and one verification at a time per user name. Test: host `rate_limit_per_user_not_per_connection` (Task 2).
2. **A session's shell crashing, or killed, while a program in it holds the console** (in raw mode, or borrowing) must end the whole session and bring back the login prompt in canonical mode: `logind` kills the session's job, `consoled` restores the terminal on the hang-up. Test: login boot `shell_crash_returns_login` (Task 4).
3. **A program writing a fake `sumi login:` prompt** must not get `■ login`: only `logind` sets the mark, and only while its own dialogue holds the input. Test: login boot `fake_prompt_has_no_mark` (Task 4).
4. **A grant asked for by one session's program must not be shown on, or answered from, another screen**: `privd` picks the screen from `logind`'s answer for the requester's stamped app, never from anything the requester sent. Test: host `screen_from_session_not_request` and login boot `prompt_on_requesters_screen` (Task 5).
5. **A `ramfsd` user filling memory** must hit their own limit (`NoSpace` to them) and leave room for others and for `/tmp`'s other users. Test: login boot `ramfs_user_limit` (Task 3).

---

### Task 1: Node connections count for their opener's app (the `/admin/devices` allowance)

**Files:**
- Modify: `crates/sumi-ns/src/lib.rs` (`Admission::open` takes `trusted: bool` instead of deriving it from `from.is_none()`), `crates/sumi-ns/src/tests.rs`, `user/sumi-rt/src/serve.rs`, `user/sumi-rt/src/supervise.rs` (`publish_node`), `user/testprogs/src/bin/selftest.rs`, `user/testconf/services.conf`, `docs/invariants.md`.

**Interfaces:**
- Today (follow-ups, "Left open by the hardening round"): a `/admin/devices` control connection reaches `devd` as an `Open("")` that `nsd` forwarded on the `admin` node connection; `serve::Server` trusts `on_behalf_of` only on `outgoing`, so every control connection counts for `nsd`'s app: 64 in all, whoever opened them.
- **Decided: trust `on_behalf_of` on node connections `nsd` alone holds** (the sketch's first option; the second, `privd` opening directly, leaves every other node connection with the same fault, `logind`'s and `accountd`'s included). A connection is such a node connection when it was accepted from an `Open` with `dir::NODE` that arrived on `outgoing` itself: only `nsd` writes on `outgoing`, and `nsd` keeps the client end it opened. `Server` keeps `node_conns: BTreeSet<u64>` of those; `dispatch` passes `trusted = from.is_none() || node_conns.contains(&from)`. A node connection opened any other way (a client opening a `NODE` on its own connection) is not trusted.
- The supervisor's side: `supervise::publish_node` writes the `NODE` open on the service's `outgoing` before that end goes to `nsd`, then `ns::bind` moves the node's client end to `nsd`. The trust rests on nobody else keeping that end: Step 3 makes `publish_node` close its client end when `bind` fails before the message went out (encoding or a full queue leave the handle with the caller) and adds the host-checkable part, `publish_node_moves_client` (the handle is in the bind message's handle list and in no other list).
- `Server`'s per-app count then uses the trusted `on_behalf_of`'s app for opens on node connections, so control connections count for each opener.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-rt` `supervise`): `publish_node_moves_client`.
  - Host (`sumi-ns`): `admission_trusts_given_flag` (an open with `on_behalf_of` and `trusted = true` passes it to the handler; `trusted = false` drops it).
  - Host (`sumi-rt`, `serve.rs`'s pure part, extracted as `fn trusted(from: Option<u64>, node_conns: &BTreeSet<u64>) -> bool` with the record kept on `OnOpen` of a `NODE` from `outgoing`): `node_conn_from_outgoing_trusted`, `node_conn_from_client_not_trusted`, `plain_conn_not_trusted`.
  - `selftest` check `admin_devices_per_app` (RED before): `selftest` (in its own app) opens 64 control connections on `/admin/devices` (all OK) and a 65th (`NO_MEMORY`); then `tests`, another app holding `/admin/devices` in the test config, opens one (`OK`; before this task, `NO_MEMORY`). Logs `selftest  admin_devices_per_app passed`.
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test`. Expected: FAIL (`admin_devices_per_app`).
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both. Expected: PASS.
- [ ] **Step 5: Invariants.** N4 adds: `on_behalf_of` is also trusted on a node connection accepted from a `NODE` open on `outgoing` (`serve::trusted`; `node_conn_from_outgoing_trusted`, `admin_devices_per_app`). Remove the "every holder of `/admin/devices` shares one allowance" item from "Open gaps" (N5, D6 lose their note).
- [ ] **Step 6:** Commit (`fix: node connections count for their opener's app`).

### Task 2: `accountd` and the first account

**Files:**
- Create: `crates/sumi-accounts/{Cargo.toml,src/{lib.rs,files.rs,limit.rs},src/tests.rs}` (`no_std` + `alloc`, the pure parts, shared with xtask), `crates/sumi-proto/src/accounts.rs`, `user-std/accountd/{Cargo.toml,src/main.rs}`, `user/testconf/accounts`, `xtask/src/accounts.rs`.
- Modify: `Cargo.toml`, `user-std/Cargo.toml`, `.gitignore` (`conf/accounts.local`), `crates/sumi-config/src/lib.rs` (`Grant::Private`), `user/init/src/main.rs` (private files), `xtask/src/{image.rs,user.rs,main.rs}`, `xtask/Cargo.toml` (`argon2`), `user/conf/services.conf`, `user/testconf/{services.conf,consoles.conf}`, `docs/invariants.md`.

**Interfaces:**
- **Decision: the Argon2id implementation is RustCrypto's `argon2` crate** (Apache-2.0/MIT; `default-features = false`, features `alloc`, `password-hash`): Argon2 is easy to get subtly wrong and this is the one place a mistake leaks every password, the crate is widely used and reviewed, it is `no_std` with `alloc` so the same code hashes on the Mac (xtask) and checks on Sumi, and it reads and writes PHC strings (`$argon2id$v=19$m=…,t=…,p=…$salt$hash`), which keep the parameters with each hash as the spec asks. Writing our own was rejected: no gain, real risk.
- **Parameters (decided, then measured):** start at m = 19 456 KiB, t = 2, p = 1 (OWASP's minimum for Argon2id); Step 4 measures one verification under TCG in the login boot (`accountd  verify took N ms`) and raises t (then m) to the largest that stays under 800 ms, leaving room under the spec's one second for the rest of the login. xtask hashes with the chosen numbers (`sumi_accounts::PARAMS`), salt 16 bytes from the Mac's OS random source (`OsRng` from `password-hash`'s `rand_core` re-export).
- **Rate limit (decided, spec §23):** per user name: the first 3 failures cost nothing extra; then each failure adds a delay before the next verification of that name of 1, 2, 4, 8, 16 then 30 s (capped); a success resets it. One verification per name at a time; at most 16 waiting per name, beyond that `BUSY` at once. The delay is per name whatever the connection (Review Focus 1). A name with no account takes the same time as a wrong password (a fixed dummy hash is verified).
- **Private files (decided):** the hash file must be in `accountd`'s namespace only, and everything in the ramdisk is served under `/boot`. So xtask puts `private/<node>/<file>` entries in the ramdisk, `init`'s `/boot` server never serves `private/`, and the new grant `private` makes `init` hand the node a read-only memory object per file of `private/<node>/`, named `private:<file>` in its bootstrap. `sumi-config`: `private` only for `init`'s direct children.
- `sumi_accounts::files`: `parse_passwd(&str) -> Result<Vec<User>, Line>`, `parse_group`, `parse_hashes` (`name:phc`), and `write_*` for each; `User { name, uid, gid, full_name, home, shell }`; names `[a-z_][a-z0-9_-]{0,31}`; duplicate names or uids are an error with the line number.
- `sumi_accounts::limit::Limiter::{check(name, now) -> Decision::{Go, WaitUntil(t), Busy}, done(name, ok, now)}`.
- `sumi-proto::accounts`: query: `LOOKUP_NAME 0xB00 { name }` → `User`, `LOOKUP_UID 0xB01 { uid }`, `GROUPS_OF 0xB02 { uid }` → gids, `GROUP 0xB03 { gid | name }` → `{ name, gid, members }`, `ME 0xB04` (from the stamp's uid); verify: `VERIFY 0xB10 { name, password ≤ 256 }` → `OK` (with the `User` and its groups) or `ACCESS_DENIED`, after the delay; own password: `CHANGE_OWN 0xB11 { old, new }` on the query connection, checked against the stamp's uid's hash (spec: a user changes their own password with no admin); admin: `ADD_USER 0xB20`, `REMOVE_USER 0xB21`, `SET_GROUPS 0xB22`, `SET_PASSWORD 0xB23 { name, new }`. Admin requests answer `OK` at most once per admin connection (`privd` hands out a one-use connection; Task 5).
- `accountd` (bootstrap `debug_log`, `ns`, `outgoing`, `private:hashes`): reads `/boot/etc/passwd`, `/boot/etc/group` and its private hash file; keeps all in memory (changes last until reboot, spec §16.3); publishes `"" verify admin` as `/svc/accounts`, `/admin/accounts/verify`, `/admin/accounts/admin`. A hash is never in any reply.
- Configs: `[service accountd] parent = init, program = /boot/bin/accountd, restart = always, grants = private, ns = /boot, publish = /svc/accounts verify:/admin/accounts/verify admin:/admin/accounts/admin, limits = max_priority:16 reserve_frames:2048 reserve_kernel_bytes:512K` (Argon2's 19 MiB per verification: `max_frames` cap 16384).
- `xtask/src/accounts.rs`: reads `conf/accounts.local` (`name:uid:gid:full name:shell:groups:password`, one user per line; groups comma-separated; home is `/home/<name>`), or `user/testconf/accounts` for test images; writes `etc/passwd`, `etc/group` (with `root:0:`, `admin:10:<members>`, one group per user) and `private/accountd/hashes`; root's hash empty. Never prints a password or a hash.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-accounts`): `passwd_round_trips`, `bad_name_rejected_with_line`, `duplicate_uid_rejected`, `phc_keeps_params` (a hash made with t=3 verifies after `PARAMS` changes to t=2), `limiter_free_then_doubling` (3 free, then 1, 2, 4 … 30 s), `limiter_success_resets`, Review Focus 1 `rate_limit_per_user_not_per_connection` (failures for `test` from two connections share one count), `limiter_busy_past_16`, `unknown_name_takes_same_path` (the dummy hash is verified).
  - Host (`sumi-proto`): the `accounts` messages.
  - Host (xtask): `accounts_local_writes_three_files`, `no_password_in_public_files` (the password and hash strings appear nowhere under `etc/`).
  - Host (`sumi-config`): `private_only_for_init_children`.
  - Login boot (Task 2's part, with `termtest` still standing in for `logind` and holding the verify connection): `termtest` verifies `test` with the right password (`termtest  verify ok uid 1000`) and a wrong one (`termtest  verify denied`); `accountd  verify took N ms` is logged and xtask fails the boot if N > 1000; `termtest` opens `/boot/private/accountd/hashes` and `/boot/private` and logs `termtest  hashes hidden` when both are `NOT_FOUND`; `guest` asking `CHANGE_OWN` with a wrong old password: `ACCESS_DENIED`.
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run both. Expected: PASS. Measure as in Interfaces and set `PARAMS`; record the numbers in the commit message.
- [ ] **Step 5: Invariants.** A new section **A. Accounts and login**, after N. New **A1. Password hashes never leave `accountd`, root included** (spec §19) (`accountd`'s replies carry no hash; the hash file is a private file, never served under `/boot`; `no_password_in_public_files`, `hashes hidden`) **tested**. New **A2. Verification is rate-limited per user name, whatever the connection** (`Limiter`; `rate_limit_per_user_not_per_connection`) **tested**. Trust assumption: the Mac's random source for salts, and `argon2`'s correctness.
- [ ] **Step 6:** Commit (`feat: accountd, Argon2id hashes, the first account from the host`).

### Task 3: `ramfsd`: `/tmp` and `/home` in RAM, and writing files

**Files:**
- Create: `crates/sumi-ramfs/{Cargo.toml,src/{lib.rs,tests.rs}}` (the tree, modes and limits, no system calls), `user-std/ramfsd/{Cargo.toml,src/main.rs}`, `user/testprogs/src/bin/filler.rs` (or `user-std/filler`).
- Modify: `crates/sumi-proto/src/{dir.rs,file.rs,tests.rs}`, `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/fs.rs` (writes), `user/conf/services.conf`, `user/testconf/consoles.conf`, `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-proto`): `Open` flags gain `WRITE 2`, `CREATE 4`, `EXCLUSIVE 8`, `TRUNCATE 16`, `DIRECTORY 32` (`OPEN_FLAGS` all of them; `nsd` forwards flags unchanged; `/boot` answers `ACCESS_DENIED` to `WRITE`/`CREATE`); file `WRITE 0x13 { offset: u64, bytes ≤ 32 KiB }` → `{ written: u32 }`, `SET_SIZE 0x14 { size }`, `SYNC 0x15` (no-op), `STAT` reply gains `{ uid, gid, mode: u16, mtime_ns }` (old servers send zeros); directory `MKDIR 7 { path, mode }`, `UNLINK 8 { path }` (file or empty directory), `RENAME 9 { from, to }` (same server only, else `UNSUPPORTED`), `SET_MODE 10 { path, mode }`. Statuses gain `NO_SPACE (−108)`, `EXISTS (−109)`, `NOT_EMPTY (−110)`.
- `sumi-ramfs::Fs`: inodes with `uid`, `gid`, `mode` (rwx for owner, group, others), data in 4 KiB pages; `check(stamp_uid, stamp_groups, inode, want) -> bool` (Unix rules; the sticky bit on `/tmp`: only the owner removes or renames); **per-user limit (decided, spec §23):** each uid may use at most a quarter of `ramfsd`'s memory cap and 65 536 inodes; past it `NO_SPACE` (Review Focus 5). Root (uid 0) is no exception, since root is not special (N10): its own quarter.
- `ramfsd` (bootstrap `debug_log`, `ns`, `outgoing`): publishes `tmp:/tmp home:/home`; on start reads accounts with `/svc/accounts` (lists via `LOOKUP_UID` from 1000 up to the first gap of 100, plus `LOOKUP_NAME root`) and makes `/home/<name>` owned by the user, mode 0700, seeded with `.config/fude/init` from `/boot/share/skel/` if present; `/tmp` mode 1777. Identity of each request: the trusted `on_behalf_of` (Task 1 makes it trusted on node connections too; on `outgoing` already); a request without one (a direct connection) is treated as uid 65534 `nobody`.
- `std`: `File::create`, `OpenOptions` (write, append, create, create_new, truncate), `write`, `set_len`, `fs::create_dir(_all)`, `remove_file`, `remove_dir`, `rename`, `set_permissions` (`PermissionsExt::mode` under `std::os::sumi::fs`), `Metadata` with owner, group, mode and modified time.
- Config: `[service ramfsd] parent = init, program = /boot/bin/ramfsd, restart = always, ns = /boot /svc/accounts, publish = tmp:/tmp home:/home, limits = max_priority:16 max_frames:65536 reserve_frames:1024 reserve_kernel_bytes:2M` (256 MiB cap under QEMU's 512 MiB; a quarter, 64 MiB, per user). Its job pays for every page (spec §14.3).

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-proto`): new messages and flags round-trip; random inputs.
  - Host (`sumi-ramfs`): `owner_rw_others_denied_0700`, `group_read_0750`, `sticky_tmp_only_owner_removes`, `per_user_limit_no_space` (user A at a quarter gets `NO_SPACE`; user B still writes), `inode_limit`, `rename_over_existing_file`, `unlink_non_empty_dir_refused`, `root_has_its_own_quarter`.
  - Login boot: a test program run as `test` (spawned by `termtest` with the identity authority in the test config until Task 4) runs `stdfs` cases: create, write 100 KiB, read back, rename, remove under `/home/test`; `/home/guest` open is `PERMISSION_DENIED`; logs `stdfs  all passed`. Review Focus 5 `ramfs_user_limit`: `filler` as `guest` writes `/tmp/fill` until `NoSpace`, logs `filler  stopped at N MiB` (N ≤ 64), and then `stdfs` as `test` writes `/tmp/after` and logs `stdfs  wrote after filler`.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, the `user-std` tests and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** A new section **F. Files in RAM**, after A. New **F1. `ramfsd` checks owner, group and mode against the trusted stamp of each request; a request without one acts as `nobody`** (`sumi_ramfs::check`; the host mode tests, `stdfs`) **tested**. New **F2. Each user may use at most a quarter of `ramfsd`'s memory and 65 536 inodes** (`ramfs_user_limit`) **tested**. N10 notes `ramfsd` as the planned file exception.
- [ ] **Step 6:** Commit (`feat: ramfsd: /tmp and /home in RAM; std writes files`).

### Task 4: `logind`: login on every console, sessions as apps

**Files:**
- Create: `crates/sumi-proto/src/sessions.rs`, `user-std/logind/{Cargo.toml,src/{main.rs,dialogue.rs,session.rs}}`, `user-std/sessiontest/{Cargo.toml,src/main.rs}` (the test session's shell until plan 7e), `user-std/fakelogin/{Cargo.toml,src/main.rs}`, `user-std/checker/{Cargo.toml,src/main.rs}`.
- Modify: `user/conf/services.conf`, `user/testconf/consoles.conf` (now the login boot: `termtest` removed), `user/testconf/accounts` (`test`'s shell `/boot/bin/sessiontest`), `xtask/src/main.rs`, `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-proto::sessions`, on `/admin/sessions`): `SESSION_OF 0xD00 { app: u64 }` → `{ console: u8, ticket: [u8; 16], uid: u32, session: u32 }` or `NOT_FOUND`.
- Produces (`logind`; bootstrap `debug_log`, `ns`, `outgoing`, `job` (with `APP`), `identity_authority`; holds the verify connection and the marks connection):
  - publishes `""` as `/admin/login` (sessions from consoles: `ATTACH_CONSOLE`) and `sessions` as `/admin/sessions`.
  - the dialogue on the session connection (spec §16.4, desktop §7.3): `SET_MARK login` with the console's ticket before the first prompt; `sumi login: ` (cooked, echo), `password: ` (echo off); a failure prints `login incorrect` after a 2 s delay (decided; plus `accountd`'s own) and asks again; success: `SET_MARK none`, `SET_USER <name>`. Ctrl+C during the dialogue clears it and asks again. While its dialogue runs, `logind` holds the input (Review Focus 3: the mark only then).
  - a session (spec §16.4, §17): `job_create(job, JOB_NEW_APP, limits)` (the session's app), inside it a leaf job for the shell with `reserve_frames:512 reserve_kernel_bytes:256K` (decided; as the supervisors' reserves) and the rest of the session cap free for pipelines, which the shell makes in the session job (the shell's handle to it has `JOB_RIGHTS`, no `APP`); the shell spawned with `SpawnIdentity { uid, gid, groups }` from `VERIFY`'s reply, the handles `tty` (the session connection), `fd:0`–`fd:2` from a first `OPEN_JOB`, `tty:job`, `job` (the session job), `ns`; the start-up message with `HOME=/home/<name>`, `USER`, `LOGNAME`, `SHELL`, `PATH=/boot/bin`, `TERM=xterm-256color`, `COLORTERM=truecolor`, cwd `/home/<name>`. **No `debug_log` handle** to anything in a session.
  - the session's view (spec §16.4 [builder], decided): a fresh view derived from `logind`'s with keep `/boot /svc/accounts /svc/privilege /svc/devices /svc/log /tmp /home /dev/rtc0`. `/home` is kept whole, not `/home/<name>` (a keep inside a mount is `NOT_FOUND`, `crates/sumi-ns/src/lib.rs:887`; the 0700 mode keeps others out). Programs are under `/boot/bin`, not `/bin` (no alias exists in the namespace; the passwd shell field says `/boot/bin/fude`).
  - when the shell exits or is killed: `logind` kills the session job (every pipeline with it), closes the session connection (the hang-up: `consoled` restores and asks for a new session), and the console shows the login again (Review Focus 2). At most five sessions per user (spec §17): the sixth login prints `too many sessions` and asks again.
  - logs (`LOG_OK`): `logind  test logged in on 2 (session 1)`, `logind  session 1 ended`; (`LOG_WARN`): `logind  login incorrect for test on 2`.
- Configs (normal and login boot): `[service logind] parent = init, program = /boot/bin/logind, restart = always, grants = job app identity_authority, ns = /boot /svc /tmp /home /dev/rtc0 /admin/accounts/verify /admin/display/marks, publish = /admin/login sessions:/admin/sessions, limits = max_priority:20 reserve_frames:1024 reserve_kernel_bytes:1M`. `consoles` keeps `/admin/login` in its view as in 7c.
- `sessiontest` (the test user's shell in the login boot): prints `$ `, reads lines (cooked), runs `whoami`-like checks itself and answers: `env` prints its environment; `log` tries `startup::take("debug_log")` and prints `no log handle`; `app` tries to make an app; `logcheck` asks `checker` to read the log; `crash` crashes; `fake` runs `/boot/bin/fakelogin` in front; `exit` exits 0.
- `fakelogin`: prints `sumi login: ` and reads a line.
- Task 2's and Task 3's boot cases, run by `termtest` until now, move into the session: `sessiontest` runs `stdfs` itself as `test`, and `filler` runs from a `guest` session on console 3; their log lines become `checker` lines (`Expect(checker, "stdfs  all passed")`, …). `verify` cases stay with a small `verifytest` service holding `/admin/accounts/verify` in the login boot's config.
- `checker` (`user-std/checker`, login boot only): `parent = init`, `ns = /boot /tmp /svc/log`, polls `/tmp/sessiontest.out` every 200 ms and logs new lines; on `logcheck` in that file it reads `/svc/log` and logs `checker  no session records` if no record is tagged `sessiontest` or `fakelogin`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`logind`'s `dialogue.rs` as a state machine): `wrong_password_waits_two_seconds`, `ctrl_c_restarts_dialogue`, `mark_only_while_dialogue`, `sixth_session_refused`.
  - Host (`sumi-proto`): `sessions` messages.
  - Login boot (exact lines): `Seen(consoled, "attached")` for 1–5; `Monitor("sendkey ctrl-alt-f2")`, `Expect(dispd, "screen 2 mark login")`; type `test` + ret, `wrong` + ret: `Expect(logind, "login incorrect for test on 2")` (and xtask checks ≥ 2 s between the ret and the line, spec §21 "wrong password delay"); type `test`, `sumi-test-password`: `Expect(logind, "test logged in on 2")`, `Expect(dispd, "screen 2 mark none")`, `Expect(dispd, "screen 2 user test")`; in the session (decided: programs in a session have no log handle, so `sessiontest` appends each answer it prints to `/tmp/sessiontest.out` too, and `checker`, a login-boot test service with a log handle and `/tmp`, logs each new line of that file as `checker  <line>`): `env` → `Expect(checker, "HOME=/home/test")`; `log` → `Expect(checker, "no log handle")`; Review Focus 3 `fake_prompt_has_no_mark`: `fake`, then `Expect(dispd, "front 2 matches its buffer")` and no `screen 2 mark login` after `user test` (`SERVICES_BOOT_FAIL_ON` for the window); Review Focus 2 `shell_crash_returns_login`: `crash` → `Expect(logind, "session 1 ended")`, `Expect(dispd, "screen 2 mark login")`.
  - Spec §21 "F12 sees a system log line and not a session's": with no log handle a session cannot write to the ring at all; `sessiontest`'s `logcheck` line makes `checker` read `/svc/log`: `Expect(checker, "no session records")`, and the same read must hold `logind  test logged in` (checked by `checker`, which otherwise logs `checker  log incomplete`, a fail-on line).
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, the `user-std` tests and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** New **A3. Only `logind` and `privd` hold the identity authority; a console never does** (spec §19) (`sumi-config`: `identity_authority` granted only in their sections; `init` children's grants are checked by `sumi-config`'s `identity_authority_only_logind_privd` host test over `user/conf/*.conf`; test configs may give it to test stand-ins) **tested**. New **A4. No program in a login session holds a debug-log handle** (spec §19) (`logind` session spawn; the `log` case, `checker  no session records`) **tested**. New **A5. Each login session is one app; commands in it share it; the shell's job handle has no `APP`** (`logind` `session.rs`) **tested** (`sessiontest`'s `app` case tries `job_create(job, JOB_NEW_APP)` and prints `no app right`: `Expect(checker, "no app right")`). D8 adds `logind`'s marks.
- [ ] **Step 6:** Commit (`feat: logind: login on every console, sessions as apps`).

### Task 5: `privd`, the admin box, `devctl`, `passwd` and `sudo`

**Files:**
- Create: `crates/sumi-policy/{Cargo.toml,src/{lib.rs,tests.rs}}` (policy file and remember rules, pure), `crates/sumi-proto/src/privilege.rs`, `user-std/privd/{Cargo.toml,src/main.rs}`, `user-std/{devctl,passwd,sudo}/{Cargo.toml,src/main.rs}`, `user/conf/policy.conf`, `user/testconf/policy.conf`, `user-std/fakebox/{Cargo.toml,src/main.rs}`.
- Modify: `crates/sumi-proto/src/screen.rs` (prompt messages), `user-std/dispd/src/{state.rs,status.rs,main.rs}` (the box), `user/conf/services.conf` (`privd`; `/admin/devices` only to `privd`), `user/testconf/{consoles.conf,services.conf}`, `user-std/sessiontest/src/main.rs`, `xtask/src/main.rs`, `docs/invariants.md`.

**Interfaces:**
- Policy file `/boot/etc/policy.conf` (spec §16.5): `action  key=value…` with keys `group=`, `user=`, `password=yes|no`, `remember=0|Ns|Nm`; first matching line wins; no match: refused. `sumi_policy::parse(&str) -> Result<Policy, (line, Error)>`, `Policy::decide(action, uid, groups) -> Option<Rule>`, `Remember::{grant(session, action, now, rule), covers(session, action, now) -> bool}` (per session, decided, as the spec proposes). Shipped: the spec's three lines.
- `sumi-proto::privilege` (on `/svc/privilege`): `REQUEST 0xC00 { action: str8, target: str ≤ 256 }` → `OK` with one handle (the one-use connection) or `ACCESS_DENIED` / `CANCELLED (−111)`; `RUN_AS_ROOT 0xC01 { path }` with handles `job`, `ns`, `tty`, `ctl`, `fd:0`–`fd:2` and the start-up message bytes → `OK { pid }` + the process handle.
- Prompt (`/admin/display/prompt`): `PROMPT 0x830 { ticket: [u8; 16] (zeros: the screen in front), program: str ≤ 64, user: str ≤ 32, action: str ≤ 128 }` → `{ answer: 0 cancelled | 1 password, password ≤ 256 }`. `dispd` draws the box (decided layout: centred, 60 columns × 9 rows of `font_mono` cells, `face` background, `ink` text, a 1-pixel `seal` border, title `Administrator permission`, then `<program> wants to <action>`, `as <user>`, a password field showing `•` per character, `Enter to allow · Esc to cancel`), takes every key until Enter or Esc, brings the status row back with `■ admin` while shown, including over a borrowed screen (spec §16.5); one box at a time, others queue. Ctrl+Alt+Backspace ends a borrow underneath but leaves the box (the user's check).
- `privd` (bootstrap `debug_log`, `ns`, `outgoing`, `identity_authority`; holds `/admin/devices`, `/admin/accounts/verify`, `/admin/accounts/admin`, `/admin/sessions`, `/admin/display/prompt`, `/admin/display/marks`):
  - on `REQUEST`: the requester's uid, groups and app from the stamp; `SESSION_OF app` from `logind` (Review Focus 4: the screen is chosen from that answer only; not in a session: the screen in front); the policy; if `remember` covers it, no prompt; else `PROMPT`, then `VERIFY` of the **requester's** name; then the one-use connection: `devices.restart <name>`: `devd`'s `GRANT { name, ACTION_RESTART }` on `/admin/devices`; `accounts.change`: a fresh `/admin/accounts/admin` connection (one request, then closed by `accountd`).
  - `RUN_AS_ROOT` (spec §16.5 `sudo`, mechanics decided): the same check for action `run-as-root`, then `spawn` into the **caller's job** with `SpawnIdentity { uid: 0, gid: 0, groups: [0] }` and the caller's handles, so Ctrl+C and the session's caps apply; root's only extra power is file ownership (N10).
  - logs every decision at `LOG_INFO`: `privd  devices.restart kbd0 for test: granted (password)`, `… refused (policy)`, `… cancelled`.
- Commands (`std`, simple `std::env::args` parsing here; plan 7e moves them to `sumi-args`): `devctl list | restart <name>` (`/svc/devices` `LIST`; restart via `REQUEST devices.restart <name>` then `RESTART` on the granted connection), `passwd [user]` (own: `CHANGE_OWN`, prompts on the terminal with echo off; another's: `REQUEST accounts.change <user>` then `SET_PASSWORD`), `sudo <cmd> [args…]` (`RUN_AS_ROOT`, then waits for the process and exits with its code).
- `sessiontest` gains `run <path> [args…]`: a pipeline job in the session job (no `APP`), `OPEN_JOB` streams as `fd:0`–`fd:2`, `tty` the job connection, set in front, waits and prints `exit N`.
- `fakebox` (test): borrows the screen and paints a box like `dispd`'s with the text `Administrator permission`, presents, waits.
- Configs: normal: `[service privd] parent = init, program = /boot/bin/privd, restart = always, grants = identity_authority, ns = /boot /svc/accounts /admin/devices /admin/accounts /admin/sessions /admin/display/prompt /admin/display/marks, publish = /svc/privilege`; `dispd` publishes `prompt:/admin/display/prompt` too; `/admin/devices` leaves every other view (it was the test config's `tests` and `selftest`; they keep it in the test config only).

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-policy`): `parse_shipped_policy`, `first_match_wins`, `no_match_refused`, `remember_per_session` (granted in session 1 does not cover session 2), `remember_expires`, `root_asks_too` (uid 0 not in `admin` is refused by the shipped file), bad lines with line numbers.
  - Host (`privd`'s decision core): Review Focus 4 `screen_from_session_not_request` (a request carrying a `tty` handle and a different console still prompts on the session's screen).
  - Host (`dispd`): `box_takes_all_keys`, `box_brings_row_back_over_borrow`, `take_back_leaves_box`.
  - Login boot (after login as `test` on 2): `sessiontest` runs `devctl restart kbd0`: `Expect(dispd, "screen 2 mark admin")` (with `test_log_frames`: `dispd  prompt on 2`), type the password + ret, `Expect(privd, "devices.restart kbd0 for test: granted (password)")`, `Expect(devd, "kbd0 restarted")`; spec §21 "`privd` grant used once": `sessiontest` keeps the granted connection and sends a second `RESTART` on it, and prints `second restart refused`: `Expect(checker, "second restart refused")`; Review Focus 4 `prompt_on_requesters_screen`: a request from the session on 2 while console 3 is in front puts `dispd  prompt on 2` (shown when the user switches to 2), not on 3; `guest` logged in on 3 runs `devctl restart kbd0`: `Expect(privd, "for guest: refused (policy)")`; spec §21 "a fake box drawn by a borrower vanishes on Ctrl+Alt+Backspace while `dispd`'s stays": `sessiontest` runs `fakebox` (`Expect(dispd, "borrow on 2")`), `Monitor("sendkey ctrl-alt-backspace")`, `Expect(dispd, "borrow on 2 ended (taken back)")`, `Expect(dispd, "front 2 matches its buffer")` (the console, no box); then `sudo devctl list` while borrowing `fakebox` again: `Expect(dispd, "prompt on 2")`, `Monitor("sendkey ctrl-alt-backspace")`, `Expect(dispd, "borrow on 2 ended (taken back)")`, `Expect(dispd, "box still shown on 2")`, Esc: `Expect(privd, "run-as-root devctl for test: cancelled")`.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, the `user-std` tests and `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** N10 is now enforced in full: **only `privd` decides by user and group (files excepted)** (spec §19) (`sumi_policy::decide` is the only uid/group decision outside `ramfsd`; a grep test in xtask, `no_uid_gates`, fails on `uid == 0` or `uid() == 0` outside `privd`, `ramfsd`, `logind`'s dialogue and `accountd`'s `ME`) **tested**. New **A6. A grant from `privd` is good for one action** (`devd` grants, the admin connection's one request; `second restart refused`) **tested**. New **A7. The admin box belongs to `dispd`; it survives taking back a borrowed screen and brings the status row back** (the `fakebox` boot cases) **tested**. D8 adds `privd`'s `■ admin`.
- [ ] **Step 6:** Commit (`feat: privd: one-action grants, the admin box, devctl, passwd, sudo`).

### Task 6: Close the stage

- [ ] **Step 1:** Follow-ups: what 7d built (commits); the Argon2id parameters and the measured time; the rate-limit numbers; the session view and the `/boot/bin` and `/home` decisions; the shared `/admin/devices` allowance closed; nsd's per-app allowance is one size for every app (the spec asks sessions' to be sized for heavy use; left as is until a session hits it, recorded); invariants "As of" line.
- [ ] **Step 2:** By eye with `conf/accounts.local`: `cargo xtask run`, log in on console 2, Ctrl+Alt+F3 shows a second login, F12 shows `logind`'s line.
- [ ] **Step 3:** Run `cargo test`, the `user-std` tests and `cargo xtask test` three times. Expected: 3/3 PASS.
- [ ] **Step 4:** Commit (`docs: phase 7d as built`).
