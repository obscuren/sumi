# Sumi Phase 7.6 (the `sudo` view, accounts, `ps`, the time zone, and fixes) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `sudo` runs its program in the system's own view with a fresh environment; admins add, remove and regroup users through the box; times are local by a POSIX `TZ` rule; `ps` and `ps -a` show what runs; and the Fude, tool, system and 7.8 faults the follow-ups list are fixed, with every boot under 80 s.

**Architecture:**
- **Task 1:** `privd` derives the root program's view from its own with the session keep list (now in `sumi-config`), builds its environment (Linux's `env_reset`), shows the command line in the box, caps live root programs per app, and reads current groups.
- **Tasks 2a–2c:** `accountd` picks uids and refuses system targets and >16 groups; `ramfsd`'s `/admin/homes` and `privd`'s three account grants; the tools `useradd`, `userdel`, `usermod` and brush patch 16.
- **Task 3:** the `no_std` crate `sumi-tz`; `timezone` in `console.conf` is a POSIX rule filled by xtask; `TZ` in sessions; local times in `dispd`, `ls`, `uptime`, a new `date`. The boot `fude-tools` is born here.
- **Tasks 4a–4c:** the kernel's `READ` on jobs, `process_info` (syscall 78), CPU time, resident pages, command lines; the one `std` overlay task; `ps`, Fude's `session` handle, `processes.list`.
- **Tasks 5a–5d:** Ctrl+D and type-ahead in `consoled` (the boot `fude-jobs` is born here); fds 3 and up, 64 connections, the uid, the `always` line; `wait PID`; `&` lists in a Fude of their own.
- **Task 6:** tools (`-5`, `rm -r`, `touch`, `grep`). **Task 7:** system (idle timeout, wipes, process cap, open flags). **Task 8:** the login boot split and every boot under 80 s. **Task 9:** the Doom floor and the room line. **Task 10:** TCC patch 7. **Task 11:** the close.

**Tech Stack:** Rust (kernel, `sumi-rt`, `std` toolchain at `nightly-2026-12-01` with Sumi's overlay, 1.98 for `no_std`, xtask, Fude and brush), brush (vendored, patches 1–15 today), TCC `mob` 79ba990 (patches 1–6 today), musl 1.2.6 (unchanged), the Mac's C library (for `sumi-tz`'s check only).

**Spec:** `docs/superpowers/specs/2026-12-11-sumi-phase7_6-fixes-design.md` at b0451bd (§5 design, §6 tests, §7 invariants, §10 tasks, §13 decisions and rulings 76-C1–C8, 76-D1–D50). Section numbers below (§5.2) are that document's. The builder check behind each K1/I*/m* mark is `.superpowers/phase7_6-builder-check.md`. Read the follow-ups' sections "Phase 7.6: the editor and TCC" and "Phase 7.8" before Task 1.

## Global Constraints

All Global Constraints of plans 7a–7e, 7.5, 7.5b, 7.7 and 7.8 apply. In addition:

- **Standing rules for implementers.** Never `cargo xtask build` or `cargo xtask run`. Never push, never merge. No network: nothing is downloaded or installed (every dependency is already in a lock file and the local cargo cache; `cargo … --offline` where a lock file changes). Never read, print or copy `conf/accounts.local` or `conf/doom.local`. Never `cargo fmt` at the repository root. Never `git stash`. Work only in the worktree you were given. Never run `cargo xtask` while another session uses it (ask the controller).
- **Test commands** (what the tree has):
  - host, root workspace: `cargo test -p <crate>`; `user-std` crates: `cargo test --manifest-path user-std/Cargo.toml -p <crate> --target-dir target/user-std-host`; Fude: `cargo test --offline --manifest-path fude/Cargo.toml --target-dir target/fude-host`; brush: `cd third_party/brush && cargo +1.98 test --offline -p brush-core -p brush-builtins`;
  - one kernel test: `cargo xtask ktest <name>`; a new or changed concurrency ktest first with `--repeat 20`;
  - the boots: `caffeinate -i cargo xtask test --boots`; everything: `caffeinate -i cargo xtask test`. **One full suite per task**, three in a row only at the close (Task 11).
  - `cargo xtask doom-boot` (prints `doom skipped` when Doom is not configured); `cargo xtask tcc`.
- **Every new test is seen failing once (RED) before it passes**, and the report quotes the failure. Every new boot step is seen failing once with its fix taken out, by hand, and the report says how (§6, last line).
- **Boot time.** No boot over 80 s at a task's end, none ever over 100 s. Steps match only the intended line under the right tag (`checker` reads `/tmp/*.out`, cuts a line at 128 bytes). **Where steps go before Task 8:** Task 1's in `fude-libs` (§6); Tasks 2c, 4c (`ps -a`) and 7 (idle timeout) at the end of `LOGIN_BOOT` (§10, task 2); Tasks 3, 4c (`ps`) and 6 in `fude-tools` (born in Task 3); Tasks 5a–5d and 7 (`not enough memory`) in `fude-jobs` (born in Task 5a). Nothing else is added to `fude`, `fude-pipes`, `fude-start`, `fude-term`, `fude-editor`, `fude-code`, `fude-tcc*` or `fude-kibi`.
- **Authority.** No uid-0 gate anywhere. Every new decision is `privd`'s policy, a capability, or F1. "System account" (uid < 1000, or 65534) is a property of the target account, never of the caller (I4).
- **Paces.** Only Critical and Important review findings block a task; Minors go to the list the close writes (Task 11) and the final fix wave.
- **Invariants.** Each task updates `docs/invariants.md` for what it changes, naming the entries (§7), each entry self-contained with *Where* and *Checked by* naming functions and tests that exist.
- **Vendored trees.** brush changes are numbered patches in `third_party/brush/SUMI.md`; TCC changes are marked `CONFIG_TCC_SUMI` and listed in `third_party/tcc/SUMI.md`; overlay changes in `third_party/rust-std-sumi/SUMI.md`. **No overlay source file changes outside Task 4b.**
- **QEMU keeps `-m 512M`.** If `reserves_fit` or `consoles_fit_the_memory` fail after a re-measure, stop and report; never shrink a reserve on your own.
- **Commits** end with the co-author trailer of the model that wrote them.
- **Fixed names and numbers** (used verbatim in every task):
  - Kernel ABI (`sumi-abi`): `SYS_PROCESS_INFO = 78`: `process_info(job, pid, out: *mut ProcessInfo)`. `SPAWN_CMDLINE_MAX = 256`; `SpawnArgs` gains `cmdline: *const u8` and `cmdline_len: u32` at its end. `ProcessInfo` (`#[repr(C)]`): `pid: u64, app: u64, cpu_ns: u64, resident_pages: u64, uid: u32, gid: u32, state: u32, threads: u32, name_len: u32, cmdline_len: u32, name: [u8; SPAWN_NAME_MAX], cmdline: [u8; SPAWN_CMDLINE_MAX]`; `PROCESS_RUNNING = 0`, `PROCESS_SUSPENDED = 1`, `PROCESS_ENDED = 2`. `rights::READ` on a job = list and describe. `JOB_RIGHTS` and `APP_JOB_RIGHTS` gain `READ`. `SESSION_RIGHTS = READ | DUPLICATE | TRANSFER` (the `session` handle: "READ-only" in the spec's sense, no `MANAGE`, `SPAWN` or `INSPECT`; it must be duplicable and transferable to be handed on). `PROCESS_LIST_RIGHTS = READ | TRANSFER`. `sumi_abi::cmdline_of(args: &[&str], out: &mut [u8; SPAWN_CMDLINE_MAX]) -> usize` (arguments joined by one space, cut on a character boundary, `…` last when cut, at most 256 bytes).
  - `sumi_sys`: `process_info(job: Handle, pid: u64) -> Result<ProcessInfo, Error>`; `spawn` keeps its signature (no command line); `spawn_with_cmdline(…same…, cmdline: &[u8])`.
  - Bootstrap handle names: `session`, `process_list`, `list` (an `&` list's prelude). Grant word `process_list` (`Grant::ProcessList`), for `[service privd]` alone.
  - Privilege actions (`sumi_proto::privilege`): `ACCOUNTS_ADD = "accounts.add"`, `ACCOUNTS_REMOVE = "accounts.remove"`, `ACCOUNTS_GROUPS = "accounts.groups"`, `PROCESSES_LIST = "processes.list"`. Targets: `accounts.add NAME`; `accounts.remove NAME` or `NAME -r`; `accounts.groups NAME LIST` (LIST comma-separated group names, `-` for none); `processes.list` empty. Box words (`Wanted::words`): `add user bob`, `remove user bob`, `remove user bob and his files`, `set the groups of bob to admin, video` (`… to none`), `list every process`, `run env /tmp/evil as root` (the command line cut to `BOX_COMMAND_MAX = 45` characters, `…` last when cut, so the line fits the box's 56: `adminbox::TEXT_MAX`).
  - Protocol ordinals: `privilege::PROCESSES = 0xC02` (`ProcessesPart`); `sessions::SESSIONS_OF_UID = 0xD01` (`SessionsOfUid { uid }`, reply `SessionsCount { count: u32 }`); new module `sumi_proto::homes`: `MAKE_HOME = 0x1000` (`MakeHome { name, uid, gid, again: bool }`), `REMOVE_HOME = 0x1001` (`RemoveHome { name, uid, recursive: bool }`); `term::TAKE_INPUT = 0x916` (`TakeInput`, reply one handle); `file::SET_TIMES = 0x18` (`SetTimes { mtime_ns: u64 }`, `SET_TIMES_NOW = u64::MAX`). `ADD_USER`'s answer is a `UserReply`.
  - Numbers: `privd::ROOT_PROGRAMS_PER_APP = 8`; `VIEW_QUOTA_PAGES = 16` (moves to `sumi_config::session_view`); `privd::PROCESS_LIST_MAX = 4096`; `consoled::CONNS_PER_JOB = 64`; `fude::sumi::launcher::FDS_PASSED_MAX = 32`; remembered statuses 64 (brush); `logind` argument `password_idle` (seconds; default 60; test configuration 5); session caps `processes: 128`, `threads: 512`; `DOOM_ROOT_FRAMES_FLOOR = 91_000`.
  - Patches: brush 16 (accounts from `/svc/accounts`, Task 2c), 17 (`wait PID`, Task 5c), 18 (Fude's own ids without the environment, Task 5b); TCC 7 (Task 10).
  - Time zone: `timezone` in `/boot/etc/console.conf` is a POSIX rule; `user/conf/console.conf` says `timezone = host`; the test configuration `CET-1CEST,M3.5.0,M10.5.0/3`; the override file `conf/timezone.local`.
  - Boots: `fude-tools` (Task 3), `fude-jobs` (Task 5a): `FUDE_BOOTS` 11 → 12 → 13, appended last; `login-admin` (Task 8).
  - Env: `FUDE_SHELL_PID` (the parent's `$$` for an `&` list's Fude, removed by it at start). `fude --list` reads its prelude and list from the handle `list`.
  - Lines a person reads: `userdel: bob is logged in`; `userdel: /home/bob holds files; nothing removed (userdel -r removes them)`; `usermod: bob would be in 17 groups; at most 16, the primary group included`; every account tool's last line `(until the next start: accounts are kept in memory until Kura)`; `fude: PROG: too many open files to pass (at most 32 besides 0 to 2)`; `fude: ls: not run: the rule "always ls = ~/x" cannot be applied: ~/x does not exist` (status 126); `date`: `Fri 11 Dec 2026 14:03:07 CET`; the room line `the heap can grow at least 4096 KiB more`; a start refused for memory: `not enough memory`.

## Review Focus

Five things a person will meet that the spec's test list does not exercise; each has its test in the task named.

1. **`sudo` from a home directory root cannot enter.** An admin in `~` (`0700`, F1 has no root exception) types `sudo ls`: the root program's working directory resolves to nothing. Expected: a plain error naming the directory and a non-zero status, never a hang or a listing of `/`. Task 1: boot step `s15`.
2. **A `TZ` that is not a rule** (`TZ=Europe/Amsterdam`, `TZ=/etc/localtime`, `TZ=junk`): the tools and `date` behave as musl does for C programs, UTC, so `date` and a C program's `localtime` still agree. Task 3: host test `bad_tz_is_utc` and boot step `z5`.
3. **`usermod -G '' bob`** (no supplementary groups): the target is `bob -`, the box reads `set the groups of bob to none`, and the grant passes only an empty list. Task 2b: `groups_grant_passes_only_its_list`; Task 2c: boot step `u9`.
4. **A bad name, or a name a group has, given to `useradd`** (`useradd Bob!`, `useradd admin`): refused with a clear line and status 2 or 1, **before** any box asks for a password. Task 2c: host test `useradd_refuses_before_the_box` and boot step `u10`; Task 2a: `add_refuses_a_name_a_group_has`.
5. **A command line past 256 bytes, cut inside a multibyte character** (`env A=ééé… sleep 2`, long): the kernel accepts what `std` passes, `ps` shows it ending in `…`, never a refused start. Task 4a: host test `cmdline_cut_on_a_char_boundary`; Task 4c: boot step `p4`.

---

## Task 1: The `sudo` view and environment

**Kind: hard** (the phase's first item: the code that runs as root).

**Files:**
- Create: `crates/sumi-config/src/session_view.rs`, `user/c/cfake/cfake.c`
- Modify: `user-std/logind/src/{view.rs,session.rs}`, `user-std/privd/src/{lib.rs,program.rs,tests.rs}`, `crates/sumi-config/src/{lib.rs,tests.rs}`, `user/conf/services.conf`, `user/testconf/login.conf` (and any other configuration with `[service privd]`), `user-std/stacktest/src/bin/stacktest.rs`, `xtask/src/{user.rs,main.rs}` (`cfake` in the login image; `FUDE_LIBS` steps), `docs/invariants.md`

**Interfaces:**
- Consumes: `logind::view::{KEEP, OPTIONAL, keeps}` and `VIEW_QUOTA_PAGES`; `sumi_rt::ns::derive(view, keep, binds, quota, deadline)`; `privd::{Who, Wanted, Privilege::decide, startup_parts, StartupParts, strip_ld, program_path, gives_job, PROGRAM_ROOTS, SHELLS}`; `Shared::run_as_root`; `accounts::{LOOKUP_UID, GROUPS_OF}`; `stacktest`'s `hostile_view` and `secure_sudo`.
- Produces:
  - `sumi_config::session_view::{KEEP, OPTIONAL, VIEW_QUOTA_PAGES, keeps}` (moved unchanged; `logind` uses them from here).
  - `privd::root_environment(asker: &[(String, String)], root: &RootAccount, asker_ids: (u32, u32, &str)) -> Vec<(String, String)>`; `pub struct RootAccount { home: String, shell: String }` (`home` `/` if none). Kept from the asker: `TERM`, `LANG`, every `LC_*`, and `TZ` only without `/` (Task 3 adds `Rule::parse`). Set: `PATH=/bin`, `HOME`, `USER=root`, `LOGNAME=root`, `SHELL`, `SUDO_USER`, `SUDO_UID`, `SUDO_GID`. Nothing else.
  - `privd::box_command(path: &str, args: &[String]) -> Result<String, Status>` (`BAD_MESSAGE` for a control character; cut to `BOX_COMMAND_MAX`); `Wanted::RunAsRoot` carries that text.
  - `privd::RootPrograms` (per requesting app, at most `ROOT_PROGRAMS_PER_APP`): `admit(app) -> Result<(), Status>` (`BUSY` past 8), `ended(app)`. `privd` keeps a `WAIT` duplicate of each root program's process handle on its port and calls `ended` at its end.
  - `Privilege::decide(&self, who: &Who, current: Option<&[u32]>, session, wanted, now_ns)`: `current` is `accountd`'s `GROUPS_OF` of `who.uid` (primary included); the policy's group test sees only groups in both the stamp and `current`; `None` (no answer) passes no group test. Every caller asks `GROUPS_OF` first.
  - `PROGRAM_ROOTS = ["/bin/", "/sys/bin/", "/boot/"]`; `gives_job` maps `/sys/bin/X` to `/bin/X` before comparing with `SHELLS`.
  - `run_as_root`: closes the asker's `ns` unread (`RunAsRoot::HANDLES` stays 6); derives the view with the session keep list filtered by `keeps`, quota `VIEW_QUOTA_PAGES` from `privd`'s own job, gives it as `ns`; keeps the asker's working directory as a path, unchecked.
  - `privd`'s `ns`: `/boot /sys /bin /svc /tmp /home /dev /admin/devices /admin/accounts /admin/sessions /admin/display/prompt` (no `/admin/homes`: Task 2b). The comment above `[service privd]` (O1) rewritten as §5.1 says.
  - `cfake` (login image only, dynamic C): prints `fake: <argv[0]>` and returns 0.

- [ ] **Step 1: Write the failing tests.**
  - Host, `sumi-config`: `session_keeps_sys_and_bin` (moved from `logind`, assertions unchanged) and `privd_view_covers_the_session_keep_list` (both configurations: every `KEEP` path is at or below a path of `privd`'s `ns`).
  - Host, `privd`:
    - `root_environment_is_reset`: asker env `PATH=/tmp/x:/bin HOME=/tmp/h TERM=xterm-256color LANG=C.UTF-8 LC_ALL=C TZ=CET-1 COLORTERM=truecolor EDITOR=kibi LD_PRELOAD=/tmp/l.so FOO=1` → exactly `TERM`, `LANG`, `LC_ALL`, `TZ=CET-1`, `PATH=/bin`, `HOME=/home/root`, `USER=root`, `LOGNAME=root`, `SHELL=/bin/fude`, `SUDO_USER=shelltest`, `SUDO_UID=1002`, `SUDO_GID=1002` (sorted compare); `TZ=/etc/localtime` and `TZ=:Europe/x` dropped; `RootAccount` without a home gives `HOME=/`.
    - `root_environment_has_no_ld_variables` and `strips_every_ld_variable` keep passing (A8 lock 1 is now a subset).
    - `box_shows_the_command_line`: `("env", ["/tmp/evil"])` → `run env /tmp/evil as root`; a 100-character argument is cut to 45 characters ending in `…`; an argument with `\x1b` is `BAD_MESSAGE`.
    - `ninth_root_program_is_busy`: eight `admit(7)` pass, the ninth is `BUSY`, `admit(8)` passes; after one `ended(7)`, `admit(7)` passes.
    - `group_test_reads_current_groups`: policy `group=admin`; stamp groups `[10]`, `current = Some(&[1002])` → `Refused`; `Some(&[1002, 10])` → `Ask`; `None` → `Refused`.
    - `program_path_takes_bin_sys_and_boot`: `/sys/lib/libc.so` moves to the refused list; `/sys/bin/fude` is kept; `only_shells_get_job` gains `gives_job("/sys/bin/fude")`.
  - Boot `fude-libs` (the made view and routes; each `.out` through `checker`):
    - `s11`: `stacktest sudo-view-id`: a made view whose `/bin/id` is `cfake` (copied to `/tmp`, `chmod +x`), `sudo env id` started in it → `s11.out:` holds `uid=0` and no `fake`;
    - `s12`: `echo real > /tmp/x`, then `stacktest sudo-view-file`: a made view whose `/tmp/x` is a file holding `made` → `sudo cat /tmp/x` prints `s12.out: real`, never `made`;
    - `s13`: `mkdir -p /tmp/p; cp /bin/cfake /tmp/p/id; chmod +x /tmp/p/id; PATH=/tmp/p:/bin sudo env id > s13.out` → `s13.out:` holds `uid=0`, no `fake`;
    - `s14`: `mkdir -p /tmp/h/.config/fude; echo 'echo fake' > /tmp/h/.config/fude/init; HOME=/tmp/h sudo fude -c 'echo $HOME' > s14.out` → `s14.out: /home/root`, and no `fake` anywhere in the boot's lines from here;
    - `s15` (Review Focus 1): `cd ~; sudo ls > s15.out 2> s15e.out; echo $? > s15s.out; cd /tmp` → assert the real line and status (non-zero, names the directory; say what they are), and that the step ends.
    - Each of `s11`–`s14` fails with Task 1 reverted (the report says how it was run).
- [ ] **Step 2: Run to see them fail.** The `privd` and `sumi-config` host tests (`cargo test -p sumi-config`; `user-std` form for `privd`).
- [ ] **Step 3: Implement.** The keep list first (logind unchanged in behaviour), then `privd`'s view and configuration, the environment, the box text, the cap, the group test.
- [ ] **Step 4: Run to see them pass.** Host tests; then `caffeinate -i cargo xtask test`. Report `fude-libs`' time and what one root program's view costs `privd` (frames, kernel bytes) against its `frames:4096`.
- [ ] **Step 5: Invariants.** **A8** rewritten (§7: the locks reach one step down; lock 1 is a fresh environment; "What it does not cover" is what Linux leaves: the arguments choose what runs, the directory and a valid `TZ` reach it; the "Why"'s broader promise dropped; the box shows the command line). **A6**: the group test reads `GROUPS_OF` (I10); at most 8 live root programs per app under `nsd`'s system-wide 64 derived views per app (I9). Trust assumptions: the new line on `privd`'s view as wide as a session's. Open gaps: R4's lines go. Follow-ups: the first line of "Phase 7.6: the editor and TCC" and 7.8 Task 5's m3 (76-D5) are struck through with this task at the close.
- [ ] **Step 6: Commit.** `feat(privd): sudo runs in the system's view with a fresh environment`

## Task 2a: Accounts: the uid pick, system targets, 16 groups, the record

**Kind: hard** (who becomes whom).

**Files:**
- Modify: `crates/sumi-accounts/src/{lib.rs,files.rs,tests.rs}`, `user-std/accountd/src/main.rs`, `crates/sumi-proto/src/{accounts.rs,tests.rs}`, `xtask/src/accounts.rs`, `docs/invariants.md`

**Interfaces:**
- Consumes: `Accounts::{load, add_user, remove_user, set_groups, groups_of}`, `Refused`, `files::{write_passwd, write_group, write_hashes}`, `FIRST_PERSON`, `sumi_abi::MAX_GROUPS`; xtask's `ADMIN_GID`, `EXTRA_GID_BASE`.
- Produces:
  - `Accounts::add_user(&mut self, user: User) -> Result<User, Refused>`: uid 0 means pick the smallest n with 1000 ≤ n < 65534, no user with uid n, no group with gid n, n not in `retired`; gid 0 means a new group n named after the user (`Exists` if a group of that name exists); an explicit uid or gid that breaks the same rule is `Invalid`. Returns the user as stored. `ADD_USER` answers `UserReply` of it.
  - `Accounts.retired: BTreeSet<u32>` (uids given or removed this boot; never in the record).
  - `remove_user` and `set_groups` refuse a target with uid < 1000 or 65534 (`Invalid`); `remove_user` also removes the user's own group when no other user has it as primary and it has no members.
  - `load` refuses a user in more than 16 groups (`Refused::Full`, in `LoadError`); `groups_of` stops truncating and `debug_assert!`s `len() <= MAX_GROUPS`.
  - `Accounts::record(&self) -> Record`, `pub struct Record { passwd: String, group: String, hashes: String }` (today's three formats); `accountd` renders it after each change and keeps it.
  - xtask: `accounts::check_groups` refuses an image with a user in more than 16 groups: `xtask: user NAME is in N groups; at most 16, the primary group included`.

- [ ] **Step 1: Write the failing tests** (`sumi-accounts`):
  - `pick_skips_a_taken_gid`: users 1000, 1001; a group 1002 with no user → `add_user` (uid 0, gid 0) gets 1003, gid 1003, group `bob` 1003.
  - `explicit_admin_gid_refused`: gid 10 → `Invalid`; explicit uid 999 and 65534 → `Invalid`.
  - `removed_uid_never_given_again`: add bob (1003), remove bob, add carol → 1004; explicit uid 1003 → `Invalid`.
  - `add_refuses_a_name_a_group_has` (Review Focus 4): `add_user` named `admin` → `Exists`.
  - `system_accounts_are_not_targets`: `remove_user("root")`, `set_groups("root", &[])`, and for uid 65534 → `Invalid`, nothing changed.
  - `own_group_goes_with_its_user`: after `remove_user("bob")`, no group 1003; a group that is another user's primary or has members stays.
  - `seventeen_groups_refused_at_load` (`LoadError` names the user) and `groups_of_never_truncates` (16 kept).
  - `record_round_trips` (seeded random adds, removes, group changes; `load(record)` equals the accounts, `retired` aside) and `record_of_a_fresh_load_is_the_files` (byte-equal to the three texts loaded).
  - `sumi-proto`: `add_user_answers_a_user_reply`. xtask: `seventeen_groups_refuse_the_build`.
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-accounts -p sumi-proto -p xtask`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass,** then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** **A6** gains the pick rule and the system-account refusal (no accounts entry holds adds today; say so in the commit). Open gaps: `accountd`'s restart loses run-time changes and the retired uids until Kura (I6). Follow-ups: "more than 16 groups" struck at the close with this task.
- [ ] **Step 6: Commit.** `feat(accounts): accountd picks free uids and refuses system targets and 17 groups`

## Task 2b: Homes and the account grants

**Kind: hard** (the privilege path for accounts; K1 and I3 live here).

**Files:**
- Create: `crates/sumi-proto/src/homes.rs`
- Modify: `crates/sumi-proto/src/{lib.rs,sessions.rs,privilege.rs,tests.rs}`, `crates/sumi-ramfs/src/{lib.rs,tests.rs}`, `user-std/ramfsd/src/main.rs`, `user-std/privd/src/{lib.rs,program.rs,tests.rs}`, `user-std/logind/src/{main.rs,session.rs}`, `user/conf/{services.conf,policy.conf}`, `user/testconf/{login.conf,policy.conf}`, `crates/sumi-config/src/tests.rs`, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 2a's `add_user`, `UserReply`, the system-account rule; Task 1's `privd` view and `Privilege::decide`; `PasswordGrant` (`Ready`, `Sent`, `Spent`); `ramfsd`'s `make_home`, `skel_files`; `Fs::{lookup, usage, recount}`; `SESSION_OF`.
- Produces:
  - `privd::Wanted` gains `AddUser(String)`, `RemoveUser { name: String, files: bool }`, `SetGroups { name: String, groups: Vec<String> }`, from the targets of Global Constraints; `Wanted::words` gives the box words there.
  - `privd::AccountGrant { kind: Wanted }` replaces `PasswordGrant` (same three states): `request(&mut self, msg: &[u8]) -> Result<(), Status>` passes one message of the kind and name and refuses anything else `ACCESS_DENIED`; for `AddUser` the message must be an `ADD_USER` whose uid 0, gid 0, home `/home/NAME`, shell `/bin/fude`, no password — `privd` then builds its own `AddUser` from the name and full name; for `SetGroups` exactly the target's list.
  - `privd` serialises account changes (a second is `BUSY`) and runs §5.2's sequences: add (home absent → `ADD_USER` → `MAKE_HOME`, rollback `REMOVE_USER` on a second admin connection); remove (`LOOKUP_NAME`, system account `INVALID`, `SESSIONS_OF_UID` > 0 → `BUSY`, `REMOVE_HOME`, `REMOVE_USER`, rollback `MAKE_HOME { again: true }`).
  - `sumi_ramfs::Fs::remove_tree(&mut self, ino: Ino) -> Result<(), Status>` and `Fs::is_skeleton_only(&self, ino: Ino, skel: &[(&str, &[u8])]) -> bool`, both with an explicit stack; `Fs::owns_any(&self, uid: u32) -> bool`.
  - `ramfsd` publishes `admin:/admin/homes`; `MAKE_HOME` (`EXISTS` if the name is there, and, unless `again`, if the uid owns any node), `REMOVE_HOME` (`NOT_FOUND`, `ACCESS_DENIED` for another owner, `NOT_EMPTY` without `recursive` unless skeleton-only). The skeleton's bytes are kept from `ramfsd`'s start.
  - `logind` answers `SESSIONS_OF_UID`; after starting a session's shell it looks the uid up again and ends the session as a hang-up if the account is gone (m7).
  - Policy lines (§5.2) for the three actions in both policy files. `privd`'s `ns` gains `/admin/homes`.

- [ ] **Step 1: Write the failing tests.**
  - `sumi-proto`: `homes_round_trip` (both messages, `again` and `recursive` both ways, a name with `/` refused); `sessions_of_uid_round_trips`.
  - `sumi-ramfs`: `make_home_refuses_a_uid_that_owns_nodes` (a file of uid 1003 in `/tmp` → `EXISTS`; with `again` → made); `make_home_charges_the_new_uid`; `skeleton_only_home_is_empty` (made, `is_skeleton_only`; one byte of `.config/fude/init` changed → not; one extra empty file → not); `remove_home_needs_the_owner`; `remove_tree_of_a_deep_tree` (1000 levels; usage back to zero; no recursion).
  - `privd`: `password_grant_is_one_set_password` keeps its meaning under `AccountGrant`; twins `add_grant_is_one_add_user`, `remove_grant_is_one_remove_user`, `groups_grant_is_one_set_groups`; `add_grant_refuses_chosen_fields` (gid 10, uid 1003, shell `/tmp/x`, home `/home/root`: each `ACCESS_DENIED`); `groups_grant_passes_only_its_list` (target `bob admin,video`: `admin,video,wheel` refused, `admin,video` passes; target `bob -`: only the empty list passes; Review Focus 3); `account_changes_are_one_at_a_time`; `wanted_from_requests` gains the three actions and bad targets (`bob x y`, an empty name, `bob -x`).
  - `sumi-config`: both configurations' `privd` keeps `/admin/homes` and `ramfsd` publishes it.
- [ ] **Step 2: Run to see them fail.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass,** then `caffeinate -i cargo xtask test` (no boot step yet: the tools come in 2c).
- [ ] **Step 5: Invariants.** **A6** (the three actions; one change at a time; a grant checks the fields the box named, K1, I3). **F1** (homes made and removed at run time only through `/admin/homes`, kept in `privd`'s view alone). **F2** (the home's charge to the new uid; `MAKE_HOME` refuses a uid that owns nodes, I6). **N10** (`ramfsd`'s admin node decides by capability). Open gaps: `ramfsd`'s restart rebuilds homes from `/boot/etc/passwd` only (I6); a login racing `userdel` is cut short after its start (m7).
- [ ] **Step 6: Commit.** `feat(privd): account grants for adding, removing and regrouping users; ramfsd's /admin/homes`

## Task 2c: `useradd`, `userdel`, `usermod`; brush patch 16

**Kind: mechanical** (tools over Task 2b's grants; one brush patch).

**Files:**
- Create: `user-std/tools/src/bin/{useradd.rs,userdel.rs,usermod.rs}`, `user-std/tools/tests/{useradd.rs,userdel.rs,usermod.rs}`
- Modify: `user-std/tools/src/{specs.rs,platform.rs,lib.rs}`, `third_party/brush/brush-core/src/sys/sumi/users.rs`, `third_party/brush/SUMI.md`, `xtask/src/{image.rs,main.rs}` (the tools in every image; `LOGIN_BOOT` steps), `docs/invariants.md`

**Interfaces:**
- Consumes: Task 2b's actions, targets, box words and grants; `passwd`'s `other` (the model: ask `privd`, then send on the one-use connection); `Names::groups_of`.
- Produces:
  - `useradd NAME [-c FULL_NAME]` (no `-G` in 7.6: §5.2 step 6 leaves it to the builder; `--help` names `usermod -aG`); prints `useradd: added bob (uid 1003); set a password with passwd bob`, then the persistence line.
  - `userdel [-r] NAME`; `usermod -G|-aG GROUP,… NAME` (`-G ''` replaces with none). Exit: 0 done; 1 refused by the system (`EXISTS`, `NOT_EMPTY`, logged in, …); 2 a bad command line, a bad name, or refused or cancelled at the box. **Before asking `privd`** each refuses a name `files::valid_name` refuses (2), and looks the name up on `/svc/accounts`: `useradd` refuses a user or a group of that name (`useradd: bob exists`, `useradd: a group named admin exists`, 1); `userdel` and `usermod` an unknown user (`…: no user bob`, 1). `privd` and `accountd` still check (a race).
  - brush patch 16: Sumi's `users` asks `/svc/accounts` (`LOOKUP_NAME`, `GROUP`) for other accounts, falling back to `/boot/etc/passwd` and `group`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`tools`): `useradd_refuses_before_the_box` (`Bob!`, a 33-byte name: status 2, nothing asked; on the Mac the tools refuse with status 3 after the check, as `passwd` does; the look-up's refusals through `tools::system::add_refusal(name, user_exists: bool, group_exists: bool) -> Option<String>`); `usermod_works_out_the_list` (`tools::system::groups_after(current: &[&str], given: &[&str], append: bool) -> Vec<String>`: `-aG video` on `[admin]` → `admin,video`, no duplicates; `-G ''` → `[]`); `usermod_says_seventeen` (the line of Global Constraints for 17); each tool's `--help` holds the persistence line.
  - brush: `sys::sumi_users::other_accounts_come_from_the_service` (a seam returning a user the files lack; and the fall-back when it answers nothing).
  - Boot (end of `LOGIN_BOOT`; `shelltest` logged in on console 4, `bob` on console 5; every box's text checked as the dispd line it draws):
    - `u1`: `useradd bob > u1.out` → box `add user bob`; `u1.out: useradd: added bob (uid 1003); set a password with passwd bob`;
    - `u2`: `passwd bob` → box `set the password of bob`, two new passwords typed;
    - `u3`: `usermod -aG admin bob` → box `set the groups of bob to admin`;
    - `u4`: login as `bob` on console 5: `pwd > b1.out; id > b2.out` → `b1.out: /home/bob`, `b2.out:` holds `uid=1003` and `admin`;
    - `u5`: on 4, `userdel bob 2> u5e.out` → `u5e.out: userdel: bob is logged in`; bob logs out;
    - `u6`: `userdel bob > u6.out` → box `remove user bob`; done (only the skeleton was there);
    - `u7`: `useradd carol` (uid 1004); `passwd carol` (box); a login as carol on 5, `echo x > ~/f`, logout; `userdel carol 2> u7e.out` → `u7e.out: userdel: /home/carol holds files; nothing removed (userdel -r removes them)`, and `ls /home > u7l.out` still lists `carol`;
    - `u8`: `userdel -r carol` → box `remove user carol and his files`; `ls /home` no longer lists her;
    - `u9` (Review Focus 3): `useradd dan; usermod -G '' dan` → box `set the groups of dan to none`; `userdel dan`;
    - `u10` (Review Focus 4): `useradd admin 2> u10e.out; echo $? > u10.out` → `u10e.out: useradd: a group named admin exists`, `u10.out: 1`, and no box line between the command and `u10.out:`;
    - `u11`: `userdel root 2> u11e.out` → refused (assert the real line; `INVALID`), no box.
- [ ] **Step 2: Run to see them fail** (the host tests).
- [ ] **Step 3: Implement.** Record patch 16 in brush's `SUMI.md`.
- [ ] **Step 4: Run to see them pass.** Host and brush tests; `caffeinate -i cargo xtask test`. Report the login boot's time (it must stay under 80 s; else stop and report: Task 8 moves these steps).
- [ ] **Step 5: Invariants.** **A6**'s *Checked by* names the boot steps. brush's `SUMI.md` patch 2's sentence "accounts made while the system runs are not seen" now points to patch 16.
- [ ] **Step 6: Commit.** `feat(tools): useradd, userdel and usermod through the admin box`

## Task 3: The time zone

**Kind: mechanical** (a parser checked against a reference, and its users).

**Files:**
- Create: `crates/sumi-tz/{Cargo.toml,src/lib.rs,tests/libc.rs}`, `xtask/src/timezone.rs`, `user-std/tools/src/bin/date.rs`, `user-std/tools/tests/date.rs`, `user/c/tcctest/tz.c`
- Modify: `Cargo.toml` (member and default member), `crates/sumi-config/src/{console.rs,tests.rs,Cargo.toml}`, `user/conf/console.conf`, `user/testconf/console.conf`, `xtask/src/{image.rs,main.rs}`, `user-std/dispd/src/{status.rs,program.rs}`, `user-std/logind/src/session.rs`, `user-std/privd/src/lib.rs` (`TZ` must parse), `user-std/tools/src/{system.rs,specs.rs}`, `user-std/tools/src/bin/{ls.rs,uptime.rs}`, `docs/invariants.md`

**Interfaces:**
- Produces:
  - `sumi_tz` (`no_std`, no allocation): `Rule::parse(text: &str) -> Result<Rule, ParseError>` (every form of §5.3: `std offset [dst [offset] [,start[/time],end[/time]]]`, `Mm.w.d`, `Jn`, `n`, `/time` from −167 to 167 hours as RFC 8536 allows, `<…>` names; names 3 to 16 bytes); `Rule::UTC`; `Rule::local(&self, utc_seconds: i64) -> Local<'_>`, `Local { offset_seconds: i32, abbreviation: &str, summer: bool }`; `impl Display for Rule` (a canonical rule that parses back equal).
  - `sumi_config::console`: `Settings.timezone: sumi_tz::Rule`; `host`, `UTC+HH:MM` and `UTC-HH:MM` are errors (the old forms' message names the new: `timezone: UTC+05:30 is no longer read; write a POSIX rule such as <+0530>-5:30`); `resolve_host(text: &str, rule: &str) -> String` (replaces `timezone = host`; xtask and the tests use it).
  - xtask (`timezone.rs`): `tzif_footer(bytes: &[u8]) -> Option<&str>` (version ≥ 2, the text between the last two newlines); `image_rule(root: &Path) -> String` (`conf/timezone.local` first, then `/etc/localtime`'s footer, else `UTC0` with `xtask: warning: …`; checked with `Rule::parse`, a bad override fails the build). The images' `etc/console.conf` goes through `resolve_host`.
  - `tools::system::local_zone() -> sumi_tz::Rule`: `TZ` if it parses, else UTC when `TZ` is set (Review Focus 2: as musl), else `/boot/etc/console.conf`'s `timezone`, else UTC. `ls -l`, `uptime_line(wall, since_boot, zone)` and `date` use it.
  - `date [-u]`; `dispd::status::clock(unix_seconds: i64, zone: &sumi_tz::Rule) -> String`; `logind` sets `TZ` (the file's value if it parses, else `UTC0`) in every session.
  - The boot **`fude-tools`** (`FUDE_BOOTS` 11 → 12; login image; time steps first).

- [ ] **Step 1: Write the failing tests.**
  - `sumi-tz` (unit): `parses_every_form` (the list of §5.3, and `UTC0`); `refuses_garbage` (`Europe/Amsterdam`, `CET`, `CET-1CEST,M13.1.0`, `/x`, empty, names of 2 and 17 bytes); `display_parses_back`; `cet_changes_at_the_right_second` (2026-03-29 00:59:59 UTC is `CET` +3600, 01:00:00 is `CEST` +7200; 2026-10-25 00:59:59 `CEST`, 01:00:00 `CET`); `southern_summer_spans_new_year` (`AEST-10AEDT,M10.1.0,M4.1.0/3`).
  - `sumi-tz/tests/libc.rs`, one test `agrees_with_the_macs_localtime` (alone in its binary; `libc` 0.2 as a dev-dependency, offline): for each rule of §5.3's list, `setenv("TZ")`, `tzset`, and for every hour boundary ±2 h around each change of 1970–2100 and 10 000 seeded instants, `localtime_r`'s `tm_gmtoff`, `tm_isdst` and `tm_zone` equal `Rule::local`'s. A rule the Mac's library does not take is compared with hand-computed instants instead, and the test says which (assumption 1).
  - `sumi-config`: the new key; `host` refused at run time; `resolve_host` then parse of `user/conf/console.conf` works; `UTC+05:30` refused with the message above.
  - xtask: `footer_of_a_tzif_fixture` (a v2 fixture made in the test; v1 and a file without the trailing newline give `None`); `override_wins` (a temporary `timezone.local`).
  - `dispd`: `clock_follows_summer_time` (two instants of the test rule). `tools`: `bad_tz_is_utc` (Review Focus 2: `TZ=Europe/Amsterdam`, `TZ=/etc/localtime`); `date` against fixed instants; `uptime_line` with the abbreviation; `ls`' time text local. `privd`: `root_environment_is_reset` gains `TZ=junk` dropped.
  - Boot `fude-tools`: `z1` `date > z1.out` → ends in `CET` or `CEST`, by the date; `z2` `date -u > z2.out` → ends in `UTC`; `z3` `TZ=UTC0 date > z3.out` → ends in `UTC`; `z4` `touch t; ls -l t > z4.out` → its hour equals `date`'s (`z1`'s, ±1 minute); `z5` `TZ=Europe/Amsterdam date > z5.out` → ends in `UTC` (Review Focus 2); `z6` `tcc -o tz /sys/share/test/tcc/tz.c; ./tz > z6.out` (a C program printing `localtime`'s `%H %Z`) → the hour and zone of `z1`'s line.
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-tz -p sumi-config -p xtask`; the `user-std` host tests.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass,** then `caffeinate -i cargo xtask test`. Report what `/etc/localtime` on this Mac gave (the footer) and `fude-tools`' time.
- [ ] **Step 5: Invariants.** **A8** (a valid `TZ` reaches the root program; one with `/` never). §7 names no other entry for the time zone; the commit says so.
- [ ] **Step 6: Commit.** `feat: local time by a POSIX TZ rule; date`

## Task 4a: Kernel: `READ` on jobs, `process_info`, CPU time, resident pages, command lines

**Kind: hard** (the scheduler's switch, every page-table path, a new call).

**Files:**
- Create: `kernel/src/user/tests/procinfo.rs`, `user/testprogs/src/bin/procinfo_rules.rs`
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/sched/{thread.rs,mod.rs}`, `kernel/src/user/{process.rs,mod.rs,syscalls/mod.rs,syscalls/job.rs,syscalls/process.rs,fault.rs}`, `kernel/src/mm/vmm.rs`, `user/sumi-sys/src/lib.rs`, `user/sumi-rt/src/lib.rs` (re-export), `user/testprogs/src/bin/job_rules.rs`, `xtask/src/user.rs` (the test program's embed), `docs/invariants.md`

**Interfaces:**
- Consumes: `caller_job(h, right)`; `job_list`'s subtree walk; `Process { pid, job, name, identity, .. }` and its thread list; `switch_to`; `AddressSpace` (`map_object`, `vmo_map_range`, fill on touch in `fault.rs`, `vm_give_back`, `vm_unmap`, the teardown); `process_name_ok`; `SpawnArgs::from_bytes`.
- Produces: everything under "Kernel ABI" and `sumi_sys` in Global Constraints. `job_list`, `job_usage`, `job_info` and `process_info` need `READ`; `MANAGE` alone lists nothing. `process_info` answers `NotFound` for a pid outside the subtree (or reaped). `Thread.run_ns` added at each switch from the clock the scheduler reads; `Process` keeps `ended_threads_ns`. `AddressSpace.resident: AtomicU64` (user pages mapped present, device memory excluded), read without the lock. The command line is copied into the process and charged to its job's kernel bytes; `Invalid` past 256 bytes or for what `process_name_ok` refuses. `sumi_abi::cmdline_of` (Review Focus 5).

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-abi`): `spawn_args_layout_is_stable` and `spawn_args_round_trip_through_their_image` with the two fields; `process_info_layout_is_stable` (size, offsets); `job_rights_hold_read`; `cmdline_cut_on_a_char_boundary` (`["echo", "é"×200]` → 256 bytes or fewer, valid UTF-8, ends in `…`; a short line unchanged; empty args → 0).
  - ktests (`procinfo.rs`, ring-3 parts in `procinfo_rules`):
    - `read_only_job_lists_and_describes`: a `READ`-only duplicate: `job_list`, `job_info`, `job_usage`, `process_info` work; `job_kill`, `job_open_process`, `spawn` into it are `AccessDenied`. A `MANAGE`-without-`READ` handle: all four are `AccessDenied`.
    - `process_info_stays_in_the_subtree`: a sibling job's pid is `NotFound`; a child job's pid is found; a reaped pid is `NotFound`.
    - `process_info_fields`: pid, uid, gid, app, name and command line as spawned; `threads` counts a second thread; `state` `PROCESS_SUSPENDED` under `job_suspend`.
    - `cpu_time_grows_and_keeps_ended_threads`: a spinning thread for 200 ms raises `cpu_ns` by at least 100 ms; after it ends and is reaped the sum does not fall.
    - `resident_equals_a_walk`: after each of `map_object`, `vmo_map_range`, a touch of a fill-on-touch page, `vm_give_back`, `vm_unmap`, a `MAP_REPLACE` and a device mapping, `resident` equals a walk of the page tables (device pages excluded from both).
    - `cmdline_checked_and_charged`: 257 bytes `Invalid`; `\x1b` `Invalid`; 256 bytes accepted and the job's kernel bytes grow by at least 256 while it lives.
    - `job_rules`: checks 18 and 19 flip (`READ`-only gets `job_info` and `job_usage`); a new check: `MANAGE` without `READ` is refused both. The hand-built `MANAGE | SPAWN` rights in `kernel/src/user/mod.rs` gain `READ` where those tests list (grep every `rights::MANAGE` built by hand; list them in the report).
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-abi`; `cargo xtask ktest read_only_job_lists_and_describes` (unknown system call 78).
- [ ] **Step 3: Implement.** `sumi_sys::spawn` keeps its signature and passes no command line, so no overlay source changes here (the toolchain is still rebuilt: its hash covers `sumi-abi` and `sumi-sys`).
- [ ] **Step 4: Run to see them pass.** Each ktest; `job_rules_hold`; then `caffeinate -i cargo xtask test`. Report whether any switch-timing ktest moved (risk 3 of §11).
- [ ] **Step 5: Invariants.** **H1** and **J5** (`READ` on a job and what it allows); **J10** ("with `MANAGE`" → "with `READ`"; `MANAGE` alone no longer lists, m1); new **J14** (`process_info` tells only of the subtree; the command line is the starter's word; CPU time and resident pages kept exactly; device mappings not counted, m8); **H7** unchanged and says `process_info` reads no memory; **L7**'s list gains the thread-sum hold.
- [ ] **Step 6: Commit.** `feat(kernel): READ on jobs and process_info with CPU time, resident pages and command lines`

## Task 4b: The `std` overlay, once

**Kind: hard** (every start in the system passes through it; one toolchain change).

**Files:**
- Modify: `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/{ns.rs,process.rs,fs.rs,stdio.rs}`, `third_party/rust-std-sumi/files/std/src/os/sumi/process.rs`, `third_party/rust-std-sumi/SUMI.md`, `crates/sumi-proto/src/{file.rs,tests.rs}`, `user-std/std-rules/src/main.rs` (or `stdfs`: the boot cases), `docs/invariants.md`

**Interfaces:**
- Consumes: Task 4a's `spawn_with_cmdline`, `cmdline_of`, `SESSION_RIGHTS`; `status_error`; `Command`'s spawn path; `startup::take`.
- Produces (§5.11, exactly these five):
  1. `status_error`: `NO_MEMORY` (`from_error(Error::NoMemory)`) → `OutOfMemory`, `"not enough memory"`.
  2. `File::set_times` sends `SET_TIMES` with the given modification time (access times ignored); `std::os::sumi::fs::FileExt::set_modified_now(&self) -> io::Result<()>` sends `SET_TIMES_NOW` (Linux's `UTIME_NOW`, which a writer that does not own the file may use); `sumi_proto::file::{SET_TIMES, SetTimes, SET_TIMES_NOW}` added here.
  3. `Command` passes `cmdline_of(argv)` (arg 0 included, as the child sees it).
  4. `session`: `std` keeps the `session` handle it was started with (still `take`-able); `Command` passes a `SESSION_RIGHTS` duplicate of it unless the starter chose: `CommandExt::session(&mut self, session: Option<OwnedHandle>)` (`Some`: this one; `None`: none).
  5. The `stdio.rs` comment the follow-ups' "`remove_file`/`remove_dir`" entry names.

- [ ] **Step 1: Write the failing tests.** `sumi-proto`: `set_times_round_trips` (ordinal `0x18`; `SET_TIMES_NOW`). Boot cases (the login boot's `stdfs` or `std-rules`, whichever already holds `Command` cases; name it): `std_passes_the_cmdline` (a child started with `["std-child", "a b", "é"]` reads `std-child a b é` back from `process_info` of its own pid through the `job` it was given); `std_passes_session_on` (a child given `session` starts a grandchild that holds `session` with exactly `SESSION_RIGHTS`; with `.session(None)` it holds none); `set_times_reaches_the_server` (on `/tmp` today: `UNSUPPORTED` maps to `Unsupported`, Task 6 turns it into success); `no_memory_reads_not_enough_memory` (`io::Error` from `status_error(NO_MEMORY)` displays `not enough memory`, through a server answer the case provokes, or by the `io::Error` the overlay builds if no server answers it: say which).
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-proto`.
- [ ] **Step 3: Implement.** Record each change in `SUMI.md`.
- [ ] **Step 4: Run to see them pass.** `caffeinate -i cargo xtask test`. Report the toolchain rebuild's time.
- [ ] **Step 5: Invariants.** **P2** (the `session` handle and how it is handed on; none for a starter that says `None`). Follow-ups: the `stdio.rs` part of the `remove_file` entry struck at the close; the rest stays open.
- [ ] **Step 6: Commit.** `feat(std): command lines, the session handle, set_times and NO_MEMORY`

## Task 4c: `ps`, Fude's `session`, `processes.list`

**Kind: hard** (a new `init` grant and a `privd` action).

**Files:**
- Create: `user-std/tools/src/bin/ps.rs`, `user-std/tools/tests/ps.rs`
- Modify: `crates/sumi-config/src/{lib.rs,tests.rs}`, `user/init/src/main.rs`, `user/conf/{services.conf,policy.conf}`, `user/testconf/{login.conf,policy.conf}`, `crates/sumi-proto/src/{privilege.rs,tests.rs}`, `user-std/privd/src/{lib.rs,program.rs,tests.rs}`, `fude/src/sumi/mod.rs`, `fude/tests/sumi_launcher.rs`, `user-std/tools/src/{specs.rs,lib.rs,platform.rs}`, `xtask/src/{image.rs,main.rs}`, `docs/invariants.md`

**Interfaces:**
- Consumes: Task 4a's `process_info`, `ProcessInfo`, `PROCESS_LIST_RIGHTS`; Task 4b's `CommandExt::session`; `Grant::CodeAuthority` and `code_authority_only_for_inits_children` (the model for the grant); `Names::user`.
- Produces:
  - `Grant::ProcessList` (word `process_list`), accepted for a node named `privd` alone; `init` gives it a `PROCESS_LIST_RIGHTS` duplicate of the root job as `process_list`; `[service privd]` gains `grants = identity_authority process_list`.
  - `privilege::ProcessesPart<'a> { last: bool, entries: &'a [u8] }` (entries: `ProcessInfo` images back to back; as many parts as needed under `MSG_MAX_BYTES`); `privd` on a `processes.list` grant: `job_list` (at most `PROCESS_LIST_MAX`) then `process_info` each, written on a fresh channel whose other end is the grant; `privd` closes its end after the last part.
  - Fude: every launch that is not narrowed (`launch.ns.is_none()`) gets `session` (its own `session` if it was given one, else a `SESSION_RIGHTS` duplicate of its `job`); a narrowed launch gets `.session(None)` (m3).
  - `ps` (every image): no `session` → its own `job`'s subtree; columns `PID MEM TIME COMMAND` (`ps -a`: `USER` first); MEM in K/M of 4 KiB pages; TIME `M:SS.hh`; COMMAND the command line, else `[name]`; `ps --help` says MEM leaves out device memory and that under `sudo fude` it lists only the `sudo` job (m2). `ps -a` asks `processes.list`, then formats.
  - Policy: `processes.list  group=admin  password=yes  remember=5m` (shipped), `remember=0` (test).

- [ ] **Step 1: Write the failing tests.**
  - `sumi-config`: `process_list_only_for_privd` (on another node: `grant process_list is only for privd`; in both shipped configurations exactly `privd` holds it).
  - `sumi-proto`: `processes_part_round_trips` (0 and 2 entries; a part whose bytes are not a whole number of entries is `BAD_MESSAGE`).
  - `privd`: `processes_list_is_an_action` (empty target; any other target `BAD_MESSAGE`; words `list every process`); `process_list_parts_fit` (4096 entries split into parts each at most `MSG_MAX_BYTES`).
  - Fude (`sumi_launcher`): `launches_get_the_session` and `narrowed_launches_get_no_session`.
  - `tools`: `ps_formats_rows` (fixed `ProcessInfo`s → the lines of §5.4's example, widths the builder's; a name-only entry in brackets; an unknown uid as a number).
  - Boot `fude-tools`: `p1` `ps > p1.out` → a line with `fude` and one with `ps`; `p2` `sleep 5 & ps > p2.out; kill %1` → holds `sleep 5`; `p3` `only /tmp -- ps > p3.out` → holds `ps` and not `fude`; `p4` (Review Focus 5) `env A=<150 × é> sleep 2 & ps > p4.out` → `env`'s line ends in `…`.
  - Boot (end of `LOGIN_BOOT`, `shelltest` on 4): `p5` `ps -a > p5.out` → box `list every process`; `p5.out:` holds `[init]`, `[dispd]` and `shelltest` with `fude`; as `guest` (console 3) `ps -a 2> p6e.out` → refused by policy, no box.
- [ ] **Step 2: Run to see them fail.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass,** then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** **A6** (`processes.list`). **P2** (Fude's `session`; none for narrowed launches, m3, or root programs, m2). Trust assumptions: 3 (`init`'s grants) adds `process_list`. Open gaps: a command line is whatever its starter wrote, within the rules for a name. Follow-ups: "`ps` is left out of the day-one tools" struck at the close.
- [ ] **Step 6: Commit.** `feat: ps and ps -a`

## Task 5a: Ctrl+D ends only the current input; type-ahead survives

**Kind: hard** (`consoled`'s job lifecycle, D9 and D13).

**Files:**
- Modify: `crates/sumi-proto/src/{term.rs,tests.rs}`, `user-std/consoled/src/{jobs.rs,jobs/tests.rs,program.rs,session.rs}`, `user-std/consoled/tests/fits.rs`, `crates/sumi-config/src/tests.rs` (`consoles_fit_the_memory`), `user/conf/services.conf`, `user/testconf/*.conf` (the consoles' caps, as computed), `fude/src/sumi/{launcher.rs,mod.rs}`, `fude/tests/sumi_launcher.rs`, `xtask/src/main.rs` (`FUDE_JOBS`, `FUDE_BOOTS` 12 → 13, the `ROOT_FRAMES*` floors if re-measured), `docs/invariants.md`

**Interfaces:**
- Consumes: `Jobs::{key, deliver, ended}`, `DisciplineOut::EndOfInput`, `Out::CloseStdin`, `TYPEAHEAD_MAX`, `JOB_KERNEL_BYTES`, `FULL_KERNEL_BYTES`, `fits.rs`; Fude's `ConsoleInput` stream (brush patch 7).
- Produces:
  - `Out::NewStdin { job }` beside `CloseStdin` at `EndOfInput` (the program makes the stream; on `NoMemory` it logs once and behaves as today: `Jobs::new_stdin_failed(job)`). At most one pending stream per job (a second Ctrl+D replaces it). `TakeInput` on a job connection answers the pending stream's read end (`READ`), else the current one.
  - `Jobs::delivered(job, len, unseen: bool, raw: bool)` records each delivery (bounded by the stream's ring); `Jobs::leftover(&mut self, job: u32, bytes: &[u8]) -> Vec<Out>` at the run's end: the leftover is a suffix of what was delivered; matched against the records from the newest back, unseen and raw parts are dropped, the rest goes in front of the type-ahead up to `TYPEAHEAD_MAX`, and one `Out::Echo(vec![0x07])` if any was cut. `consoled` keeps a duplicate read end per run and drains it without waiting when the job's last connection closes.
  - Fude's launcher asks `TakeInput` before each launch that gives the console's stdin, in place of the stream taken at the run's start.
  - `JOB_KERNEL_BYTES` grows by one stdin stream and the extra channels, as measured; caps follow `fits.rs`.
  - The boot **`fude-jobs`** (login image).

- [ ] **Step 1: Write the failing tests.**
  - `sumi-proto`: `take_input_round_trips` (`0x916`; reply one handle).
  - `consoled` (`jobs/tests.rs`): `end_of_input_closes_only_the_front_stdin` gains the new stream; `end_of_input_makes_one_pending_stream` (two Ctrl+D: one `NewStdin` pending); `no_memory_at_end_of_input_is_todays` (after `new_stdin_failed`, the next Ctrl+D closes nothing more); `leftover_returns_cooked_lines` (`echo typed\n` delivered unread → type-ahead `echo typed\n`); `leftover_drops_unseen_lines`; `leftover_drops_raw_input` (m4); `leftover_past_the_cap_rings_once`. `random_sequences_hold_the_rules` gains both inputs. `fits.rs`: the new `JOB_KERNEL_BYTES` holds 16 jobs with a pending stream and a kept read end each.
  - Fude (`sumi_launcher`): `each_terminal_launch_takes_input` (`cat; cat`: two `TakeInput` calls, the second program gets the second stream).
  - Boot `fude-jobs`: `j1` `cat > j1.out; cat > j1b.out` with `one`, Ctrl+D, `two`, Ctrl+D typed → `j1.out: one`, `j1b.out: two`; `j2` `sleep 2` then `echo typed > j2.out` typed before it ends → `j2.out: typed`.
- [ ] **Step 2: Run to see them fail.**
- [ ] **Step 3: Implement.** `Jobs` first (host tests), then the program, then Fude.
- [ ] **Step 4: Run to see them pass,** then `caffeinate -i cargo xtask test`. Report each console's measured kernel bytes with 16 jobs, the new caps, and the login boot's and Doom-free root-frames numbers; if the login boot's root job falls under `ROOT_FRAMES_FLOOR`, stop (risk 10: the controller decides).
- [ ] **Step 5: Invariants.** **D9** (`EndOfInput` makes a new stream; `TakeInput`; type-ahead taken back, unseen and raw dropped, m4), **D10**, **D13** (one pending stream a job; `JOB_KERNEL_BYTES` and the caps as measured, I8), **V5** (floors re-measured). Follow-ups: "Ctrl+D ends the whole line's input" and "type-ahead lost" struck at the close.
- [ ] **Step 6: Commit.** `feat(consoled): Ctrl+D ends one program's input; type-ahead survives a command's end`

## Task 5b: fds 3 and up, 64 connections, the uid, the `always` line

**Kind: hard** (the launcher's pumps; a brush seam).

**Files:**
- Create: `user/c/ccat3/ccat3.c`
- Modify: `fude/src/sumi/{launcher.rs,mod.rs}`, `fude/src/narrow.rs`, `fude/tests/{sumi_launcher.rs,narrow.rs}`, `user-std/sumi-posix/src/start.rs`, `user-std/sumi-posix/tests/start.rs`, `user-std/consoled/src/jobs.rs` (`CONNS_PER_JOB`), `third_party/brush/brush-core/src/sys/sumi/users.rs`, `third_party/brush/SUMI.md`, `xtask/src/{user.rs,main.rs}`, `docs/invariants.md`

**Interfaces:**
- Consumes: the launcher's pumps (L10), `Launch`, `Fd`; Task 4c's `session`; `own_identity` (`sumi-posix/src/sys.rs`); `Narrowing::resolve`.
- Produces:
  - `Launch.more_fds: Vec<(u32, Fd<S>)>`: every open fd from 3 up of the launch request, each through a pump as `fd:N` (never `fd:N:file`); more than `FDS_PASSED_MAX` refuses the start with the line of Global Constraints. A host test sums the fixed handles (`job`, `ns`, `tty`, `session`, `fd:0`–`fd:2`) plus 32 against `SPAWN_MAX_HANDLES`.
  - `sumi-posix`'s `standard` takes every `fd:N` and `fd:N:file` of the start-up message.
  - `CONNS_PER_JOB = 64`.
  - Fude's uid from its own stamp; `UID` and `EUID` shell variables, not exported. brush patch 18: `sys::sumi::users::set_own_ids(uid: u32, euid: u32)` (read before the environment) — the spec names no patch for this (see Notes).
  - The `always` refusal line of Global Constraints, status 126, without brush's prefix.
  - `ccat3` (login image): copies stdin to fd 3.

- [ ] **Step 1: Write the failing tests.**
  - Fude: `fd_three_reaches_the_program` (`exec 3>f; prog`: the spawn has `fd:3`, a pump); `two_programs_share_fd_threes_offset` (one pump); `thirty_three_fds_refuse_the_start` (the line); `fixed_handles_and_fds_fit_a_spawn`; `uid_is_not_exported` (the environment of a launch has no `UID`); `narrow.rs`: `always_refusal_line` (exact text, 126).
  - `sumi-posix`: `takes_every_fd_n` (`fd:3`, `fd:7`, `fd:4:file` all open; `fd:3` reads what the stream holds).
  - brush: `sys::sumi_users::own_ids_come_from_the_embedder`.
  - Boot `fude-jobs`: `j3` `exec 3>/tmp/j3.out; echo three | ccat3; exec 3>&-` → `j3.out: three`; `j4` a 20-stage pipeline of `cat` → its line arrives, no `no terminal for`; `j5` the `always` line (`always ls = ~/nope` then `ls 2> j5e.out; echo $? > j5.out`) → `j5.out: 126`, `j5e.out:` the exact line; `j6` the start with no wait: the boot prints the seconds from `shelltest logged in` to the first prompt (measured) and fails at 9 s or more (the old wait was 10 s).
- [ ] **Step 2: Run to see them fail.**
- [ ] **Step 3: Implement.** Record patch 18 in brush's `SUMI.md`.
- [ ] **Step 4: Run to see them pass,** then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** **P2** (`fd:N` from 3 up through pumps, L10 kept, I7), **D13** (64 connections a job). Follow-ups: "no fds above 2", "at most 15 programs", "a 10 s wait at start", "a cryptic `always` refusal" struck at the close.
- [ ] **Step 6: Commit.** `feat(fude): fds 3 and up reach programs; 64 connections a job; no wait for the uid`

## Task 5c: `wait PID` (brush patch 17)

**Kind: mechanical.**

**Files:**
- Modify: `third_party/brush/brush-builtins/src/wait.rs`, `third_party/brush/brush-core/src/jobs.rs`, `third_party/brush/brush-builtins/tests/job_id_tests.rs`, `third_party/brush/SUMI.md`, `fude/tests/sumi_launcher.rs`, `xtask/src/main.rs` (`FUDE_JOBS`), `docs/invariants.md`

**Interfaces:**
- Consumes: patch 10's `wait PID` and `Job::has_process`; the job-control hook's per-process statuses.
- Produces: `wait PID` waits for that process and returns its own status; the statuses of the last 64 ended processes are remembered (`jobs::Remembered`, oldest dropped first); a pid neither live nor remembered is 127.

- [ ] **Step 1: Write the failing tests.** brush: `wait_for_a_first_stage_gives_its_status` (the test launcher's program that exits 3, piped into `true`, `&`; `wait <first pid>` → 3); `wait_after_the_job_was_reported` (`$!` waited after `jobs` reported it done → its status, not 127); `sixty_fifth_status_is_forgotten`. Boot `fude-jobs`: `j7` `fude -c 'exit 3' | cat & first=$(jobs -p %1); wait $first; echo $? > j7.out` → `j7.out: 3` (if `jobs -p` does not give the first stage's pid, take it from `jobs -l`, and say which).
- [ ] **Step 2: Run to see them fail.** brush's tests (offline).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass,** brush's and Fude's host tests, then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** **P3** if it names `wait`'s rule; else none (say so). Follow-ups: "`wait PID` gives the job's status" struck at the close.
- [ ] **Step 6: Commit.** `feat(brush): wait PID returns that process's status`

## Task 5d: `&` lists in a Fude of their own

**Kind: hard** (the prelude's round trip; two to four days; §11 risk 1).

**Files:**
- Create: `fude/src/sumi/prelude.rs`, `fude/tests/prelude.rs`
- Modify: `fude/src/{main.rs,lib.rs}`, `fude/src/sumi/{mod.rs,launcher.rs}`, `third_party/brush/brush-core/src/interp.rs` (patch 10's `&` branch: the hook launches the list), `third_party/brush/brush-core/src/jobcontrol.rs`, `third_party/brush/SUMI.md` (patch 10's entry amended), `xtask/src/main.rs` (`FUDE_JOBS`), `docs/invariants.md`

**Interfaces:**
- Consumes: Task 5b's `more_fds`; patch 10's `own_shells` path; brush's `declare -p`, `declare -f`, `alias -p`, `set +o`, `shopt -p`, `trap -p`.
- Produces:
  - `fude::sumi::prelude::write(shell: &Shell) -> Result<String, Unsupported>` (state as shell text, §5.5.3 step 1; `Err` only with an open coprocess) and `prelude::apply(shell: &mut Shell, text: &str)`.
  - `JobControl::launch_list(&self, text: &str, prelude: String) -> Option<ChildProcess>` (default `None`: a task as today); Fude's hook starts `/bin/fude --list` in a new pipeline job with the handle `list` (prelude, then the list), stdin null, no terminal, the list's fds 3 and up through `more_fds`, `FUDE_SHELL_PID` set; `$!` is the child's pid at once.
  - `fude --list`: takes `list`, removes `FUDE_SHELL_PID` from its environment after reading `$$` from it, applies the prelude, runs the list, exits with its status; installs no job-control hook.
  - With a coprocess open, the list runs as a task with `fude: the list runs inside this shell: a coprocess is open`.

- [ ] **Step 1: Write the failing tests.**
  - Fude (`prelude.rs`): `prelude_round_trips` over brush's `declare` fixtures (variables with quotes, newlines, UTF-8, empty and unset; indexed and associative arrays with odd keys; functions with heredocs; readonly kept readonly; aliases; `set -o`/`shopt` options; positional parameters; traps; `cd` and `umask`): state in, prelude, applied to a fresh shell, state out, equal. `coprocess_falls_back_to_a_task`.
  - Fude (`sumi_launcher`): `and_list_gets_a_pid_at_once` (`{ sleep 1; echo a; } &` → a spawn of `/bin/fude --list` with `list`, `$!` its pid); `function_and_list_too` (`f &`).
  - Boot `fude-jobs`: `j8` `{ sleep 1; echo a > j8a.out; } & wait $!; echo $? > j8.out` → `j8a.out: a`, `j8.out: 0`; `j9` `f() { sleep 30; }; f & kill %1; wait %1; echo $? > j9.out` → `j9.out:` 128 + the kill's signal as patch 9 gives it (assert the real number); `j10` `x=1; { echo $x $$ > j10.out; } &; wait; echo $$ > j10p.out` → the two `$$` equal, `x` is `1`.
- [ ] **Step 2: Run to see them fail.**
- [ ] **Step 3: Implement.** If the round trip proves larger than four days, stop and report: the split of §5.5.3 (`{ …; } &` and `f &` first) is the controller's call.
- [ ] **Step 4: Run to see them pass,** brush's tests unchanged, then `caffeinate -i cargo xtask test`. Report what one `&` list costs (a start, frames).
- [ ] **Step 5: Invariants.** **P3** (an `&` list in a Fude of its own). Follow-ups: "an `&` list that is not a pipeline of plain commands still has no process IDs" struck at the close.
- [ ] **Step 6: Commit.** `feat(fude): every & list gets a pid: a Fude of its own`

## Task 6: Tools: `-5`, `rm -r`, `touch`, `grep`

**Kind: mechanical.**

**Files:**
- Modify: `user-std/sumi-args/src/lib.rs`, `user-std/sumi-args/tests/args.rs`, `user-std/tools/src/{specs.rs,platform.rs,lib.rs}`, `user-std/tools/src/bin/{rm.rs,touch.rs,grep.rs}`, `user-std/tools/Cargo.toml`, `user-std/tools/tests/{head.rs,tail.rs,rm.rs,touch.rs,grep.rs}`, `crates/sumi-ramfs/src/{lib.rs,tests.rs}`, `user-std/ramfsd/src/main.rs`, `xtask/src/main.rs` (`FUDE_TOOLS`), `docs/invariants.md`

**Interfaces:**
- Consumes: Task 4b's `FileExt::set_modified_now`, `File::set_times` and `SetTimes`; `Fs`'s `mtime_ns`; `tools::removal_refused`.
- Produces: `Spec.number_flag: Option<&'static str>` (`Some("lines")` for `head` and `tail`, `None` elsewhere); `Fs::set_mtime(&mut self, ino: Ino, who: &Who, when: Option<u64>, opened_for_write: bool, now: u64) -> Result<(), Status>` (Linux's rule: "now" needs write on the connection or ownership; a given time needs ownership); `ramfsd` answers `SET_TIMES`; `touch_time` sets an existing file's time with `set_modified_now`; `rm -r` reports each failure, goes on, exits 1; `grep` with `regex`'s `unicode-perl` and `unicode-case`, `.unicode(true)`, still `regex::bytes`.

- [ ] **Step 1: Write the failing tests.** `sumi-args`: `number_flag_stands_for_its_flag` (`-5` → `lines = 5` for a spec naming it; `-n5`, `-n 5` unchanged; a spec naming none: `-5` is an unknown flag). `head`/`tail`: `-5`, `-8`. `rm`: `rm_r_goes_on_past_a_failure` (on the Mac: an unreadable subfolder; the rest removed; `rm: …: access denied`; exit 1). `sumi-ramfs`: `set_mtime_rules` (owner any time; another user with a write connection "now" only; without, `ACCESS_DENIED`). `touch`: an existing file's time changes. `grep`: `grep_matches_beyond_ascii` (`.` matches `é`; `\w` matches `ü`; `-i` matches `É` for `é`; a non-UTF-8 file is still searched); `\p{L}` is refused with the regex's error. Boot `fude-tools`: `t1` `head -2` and `tail -1` of a 3-line file; `t2` `mkdir -p r/a r/b; touch r/a/f r/b/g; chmod 500 r/a; rm -r r 2> t2e.out; echo $? > t2.out; ls r > t2l.out` → `t2e.out:` holds `r/a/f: access denied`, `t2.out: 1`, `t2l.out: a` (`b` gone); `t3` `touch` an old file and `ls -l` shows the new minute; `t4` `echo café | grep 'caf.$' > t4.out` → `t4.out: café`.
- [ ] **Step 2: Run to see them fail.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass,** then `caffeinate -i cargo xtask test`. Report `grep`'s size before (403 920 bytes) and after; past 1 MiB keep `unicode-case` only (§11 risk 8) and say so.
- [ ] **Step 5: Invariants.** **F1** (`SET_TIMES`' rule; no root exception). Follow-ups: the four tool faults struck at the close; the 64 KiB recursion (line "`rm -r`, `cp -r` and `grep -r` recurse") stays open.
- [ ] **Step 6: Commit.** `feat(tools): head -5, rm -r past failures, touch, grep beyond ASCII`

## Task 7: System: idle timeout, wipes, process cap, open flags

**Kind: mechanical** (four items; every server declares its flags).

**Files:**
- Create: `user/testprogs/src/bin/serve_rules.rs`
- Modify: `user-std/logind/src/{dialogue.rs,main.rs,budget.rs}`, `user-std/logind/tests/budget.rs`, `user/testconf/login.conf` (`password_idle`), `user/sumi-rt/src/serve.rs`, `crates/sumi-proto/src/{dir.rs,tests.rs}`, every `serve::Handler` implementor (§5.7's list), `user-std/sumi-term/src/discipline.rs`, `user-std/sumi-term/tests/discipline.rs`, `user-std/consoled/src/program.rs`, `kernel/src/user/mod.rs` (the ktest), `xtask/src/{user.rs,main.rs}`, `docs/invariants.md`

**Interfaces:**
- Consumes: `Dialogue`, `Action::Wait(u64)`, `Input::Waited`, `State::Password`; `serve::{Server, Handler, dispatch}`; `Discipline`, `LINE_MAX`; `session_limits`.
- Produces: `Action::Wait { id: u64, ns: u64 }` and `Input::Waited(u64)` (a stale id is ignored); entering `State::Password` arms `password_idle`; its firing clears the screen and returns to the login prompt. `Handler::open_flags(&self) -> u32` (default `NODE | DIRECTORY`); `sumi_proto::dir::open_refused(flags: u32, honoured: u32) -> Option<Status>` (`ACCESS_DENIED` for `WRITE`, `CREATE`, `EXCLUSIVE`, `TRUNCATE` not honoured); `Server` checks it before the handler and zeroes `buf[..len]` after each dispatch. The discipline's line has `LINE_MAX` capacity from the start and is zeroed on erase, kill and `Deliver`; `consoled` zeroes a `Deliver`'s bytes after writing them. `session_limits` sets `processes: 128`, `threads: 512`.

- [ ] **Step 1: Write the failing tests.** `logind` dialogue: `password_idle_returns_to_login` (a `Waited(id)` of the armed id → `CLEAR` and the login prompt); `line_just_before_the_timeout_wins`; `stale_wait_is_ignored` (the 2 s delay's id after a new wait). `budget`: `session_caps_processes_and_threads`. `sumi-proto`: `open_flags_refused_unless_honoured` (each of the four flags, alone and together; honoured passes; unknown bits stay `BAD_MESSAGE` at decode, m5). `sumi-term`: `no_typed_byte_left_after_deliver_erase_or_kill` (the discipline's buffer, through a test accessor, holds only zeros). ktest `serve_rules` (ring 3, a `Server` over channels the program holds, modelled on `ns_bootstub`): an open asking each write flag of a handler with the default flags is `ACCESS_DENIED` and the handler never sees it; after a dispatch the bytes the handler was given read zero (the handler keeps `msg`'s pointer and length; the test reads them back after `dispatch`). Boot (end of `LOGIN_BOOT`): `i1` at console 5, a name typed, then nothing for 5 s → the login prompt again, the screen cleared. Boot `fude-jobs`: `j11` a start refused for memory prints a line holding `not enough memory` (the cheapest way the builder finds: the 129th `sleep 5 &` under the cap, or a server answering `NO_MEMORY`; say which).
- [ ] **Step 2: Run to see them fail.**
- [ ] **Step 3: Implement.** Measure the highest process and thread counts the fude boots reach (a run with `j3`'s fds passed included); raise either cap if under four times the peak, and report both.
- [ ] **Step 4: Run to see them pass,** each new ktest, then `caffeinate -i cargo xtask test`.
- [ ] **Step 5: Invariants.** **A1**'s open gap shrinks to the kernel's copy in flight, `dispd`'s key events and Argon2's block. §7 names no entry for the open flags or the caps; if one states `OpenRequest`'s "may refuse or ignore", it is amended. Follow-ups: the five system faults struck at the close.
- [ ] **Step 6: Commit.** `feat: idle timeout at password:, password copies wiped, a session process cap, servers refuse write flags`

## Task 8: Test speed

**Kind: mechanical** (moving steps; measuring).

**Files:**
- Modify: `xtask/src/main.rs` (`LOGIN_BOOT`, a new `LOGIN_ADMIN_BOOT` and its boot function and image, `FUDE`, `FUDE_PIPES`, `FUDE_EDITOR`, `FUDE_JOBS`, `FUDE_TOOLS`, their host tests), `user-std/sessiontest/src/main.rs` (`grant2` on `rtc`), `docs/invariants.md` (the *Checked by* lines that name moved steps)

**Interfaces:**
- Consumes: every step Tasks 2c, 4c and 7 put at the end of `LOGIN_BOOT`; the privilege cases from `devctl restart i8042` to `sudo devctl list`.
- Produces: the boot **`login-admin`** (the login image; its steps: the privilege cases, `grant2 rtc`, Tasks 2c, 4c, 7's admin steps); `fude`, `fude-pipes` and `fude-editor` under 80 s by moving steps into `fude-jobs` and `fude-tools`; the table of every boot's time.

- [ ] **Step 1: Measure first.** One `caffeinate -i cargo xtask test --boots` (or the last full run's times): every boot's time, written down.
- [ ] **Step 2: Move.** The host tests that pin boot names and step lists change with the moves; each moved step keeps its text and its check.
- [ ] **Step 3: Run.** `caffeinate -i cargo xtask test`: every boot under 80 s; if one is not, move more and run again (one more full run, said in the report).
- [ ] **Step 4: Report** the table (boot, time before, time after).
- [ ] **Step 5: Commit.** `test: the login boot split; every boot under 80 s`

## Task 9: 7.8's leftovers: the Doom floor, the room line

**Kind: mechanical.**

**Files:**
- Modify: `xtask/src/{main.rs,qemu.rs}`, `crates/sumi-ramfs/src/{lib.rs,tests.rs}`, `user-std/ramfsd/src/main.rs`, `docs/invariants.md`

**Interfaces:**
- Produces: `DOOM_ROOT_FRAMES_FLOOR = 91_000` checked in `doom_boot_script` as `ExpectAtLeast` on the `job` line's `kernel heap,` (its doc: 91 668 at 7.8's close, 668 frames for drift; re-measured after Task 5a); `Room`'s `Display`: `N KiB` or `at least N KiB`; the parser and the login boot's check read both forms.

- [ ] **Step 1: Write the failing tests.** `sumi-ramfs`: `room_says_at_least` (`Room(ROOM_PROBE_MOST)` → `at least 4096 KiB`; `Room(768 << 10)` → `768 KiB`). xtask: `room_line_parses_both_forms` (the old `… 4096 KiB or more more` and the new `… at least 4096 KiB more` give 4096); `doom_boot_checks_its_floor` (the script holds the step with 91 000).
- [ ] **Step 2: Run to see them fail.** `cargo test -p sumi-ramfs -p xtask`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to see them pass.** `caffeinate -i cargo xtask test`; `cargo xtask doom-boot` (report its root-frames line, or `doom skipped`).
- [ ] **Step 5: Invariants.** **V5** (the Doom boot's floor; both floors as measured after Task 5a). Follow-ups: "a floor for the Doom boot" and the room line struck at the close.
- [ ] **Step 6: Commit.** `test: the Doom boot checks a floor; the room line reads right`

## Task 10: TCC patch 7: `.data.rel.ro` in the RELRO run

**Kind: mechanical** (six lines in TCC; a stop-and-report exit).

**Files:**
- Create: `user/c/tcctest/relro_libc.c`
- Modify: `third_party/tcc/tccelf.c` (`sort_sections`), `third_party/tcc/SUMI.md`, `xtask/src/{tcc.rs,main.rs}` (`FUDE_TCC_STATIC`), `docs/invariants.md`

**Interfaces:**
- Consumes: TCC's `sort_sections` classes, patch 2's page-end padding, `tcc::check`, `every_patch_is_marked_and_listed`.
- Produces: inside `#ifdef CONFIG_TCC_SUMI`, a section whose name starts with `.data.rel.ro` gets the RELRO class, after the constructor tables and before `.dynamic`.

- [ ] **Step 1: Find the object.** `llvm-readelf -S -s` on the staged `libc.a`: name an object in a `.data.rel.ro*` section that a program can reach by a public name. If none is reachable, the boot step is dropped and the report says so (the host check stands alone).
- [ ] **Step 2: Write the failing checks.** In `tcc::check`: `static_data_rel_ro_is_in_relro` (a static `hello.c`: every `.data.rel.ro*` input lies inside `PT_GNU_RELRO`). `every_patch_is_marked_and_listed` counts seven. Boot `fude-tcc-static`: `s7` `tcc -static -o rl /sys/share/test/tcc/relro_libc.c; ./rl > s7.out` → it prints `relro_libc: storing` and is killed (`killed by #PF page fault at 0x`), no `s7.out: relro_libc: stored`.
- [ ] **Step 3: Run to see them fail.** `cargo xtask tcc`.
- [ ] **Step 4: Implement,** record patch 7 in `SUMI.md`.
- [ ] **Step 5: Run to see them pass.** `cargo xtask tcc`; `cargo test -p xtask`; `caffeinate -i cargo xtask test`.
- [ ] **Step 6: Invariants.** **T8** (seven patches); **M9** and **P11**, the static program's paragraph (`.data.rel.ro` is protected). Open gaps: the 7.8 line on it goes. Follow-ups: struck at the close.
- [ ] **Step 7: Commit.** `feat(tcc): static programs' .data.rel.ro is read-only after start`

## Task 11: Close

**Kind: mechanical** (documents, measurements, three full runs).

**Files:**
- Modify: `docs/invariants.md`, `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`

- [ ] **Step 1: Invariants.** Every entry Tasks 1–10 added or amended read once more against the code (each self-contained; every function and test it names looked up): A1, A6, A8, D9, D10, D13, F1, F2, H1, H7, J5, J10, J14, L7, M9, N10, P2, P3, P11, T8, V5, the trust assumptions (3, and `privd`'s view), the Open gaps (§7's list ticked off). The "As of" line names phase 7.6 and the entries changed.
- [ ] **Step 2: Follow-ups.** A new section **"Phase 7.6: the sudo view, accounts, ps, the time zone, and fixes"** after "Phase 7.6: kibi" (both earlier 7.6 sections stay):
  - every entry this phase closed struck through with its task (the list in each task's last step: the R4 line, 7.8 Task 5 m3, 16 groups, `ps`, the Fude, tool and system faults, the Doom floor, the room line, `.data.rel.ro`, the `stdio.rs` comment);
  - what stayed open: the rest of the `remove_file` entry; the tools' recursion on the main stack; accounts, homes and the time zone not persisting until Kura; `accountd`'s and `ramfsd`'s restarts (I6); kibi's leftovers (76-D49); no `groupadd`; `useradd -G`; `processes.kill`; every Minor finding the reviews left, by task;
  - the measurements, each with what gave it: one root program's view in `privd`; the consoles' kernel bytes and caps (5a); the session's process and thread peaks (7); `grep`'s size; one `&` list's cost; the Mac's TZif footer; the root-frames numbers of the login and Doom boots; every boot's time (from Step 4's third run);
  - "What phase 7.6 built", one line a task.
- [ ] **Step 3: The rulings.** The report lists every ruling made while building (the controller keeps the rulings file).
- [ ] **Step 4: Three full runs.** `caffeinate -i cargo xtask test`, three in a row, all green, no boot over 80 s.
- [ ] **Step 5: Commit.** `docs: phase 7.6 closed (invariants, follow-ups, measurements)`

---

## Spec coverage

| Spec | Task |
|---|---|
| §5.1 the view, the keep list in `sumi-config`, `privd`'s `ns` (m6), the fresh environment (76-C5, I1), the box's command line (I2), 8 root programs (I9), the group test (I10), hole (4) | 1 |
| §5.1 `TZ` only if it parses | 3 |
| §5.2 uid and gid pick (K1), explicit numbers, system targets (I4), own group removed, 16 groups, the record | 2a |
| §5.2 actions, policy, `AccountGrant`, `privd` builds `AddUser` (K1), the groups list (I3), serialising, `/admin/homes` (I5, I6), `SESSIONS_OF_UID`, `logind`'s look-up (m7) | 2b |
| §5.2 the tools, `userdel -r` (76-C2), the persistence line, patch 16 | 2c |
| §5.3 all | 3 |
| §5.4 kernel (`READ`, `process_info`, CPU time, resident pages, command line; m1, m8) | 4a |
| §5.4 `session` in `std`; §5.11 the overlay | 4b |
| §5.4 `ps`, Fude's `session` (m2, m3), `processes.list` (76-C7), `init`'s grant | 4c |
| §5.5.1, §5.5.2 (I8, m4), `consoled`'s caps | 5a |
| §5.5.4 (I7), §5.5.5, §5.5.7, §5.5.8 | 5b |
| §5.5.6 | 5c |
| §5.5.3 | 5d |
| §5.6 | 6 (with 4b's `set_times`) |
| §5.7 (m5); the `NO_MEMORY` boot step | 7 (the arm in 4b) |
| §5.8 (76-C1) | 3 and 5a (the two boots born), 8 (the split, the moves, the table) |
| §5.9 | 9 |
| §5.10 (76-C4) | 10 |
| §6 tests | each task's Step 1 |
| §7 invariants | each task's invariants step; 11 reads them all |
| §9 done-when | 11 |

## Notes for the controller

**Which model** (Fable is unavailable until Dec 16).

| Task | Model | Why |
|---|---|---|
| 1 `sudo` view | Opus | what runs as root; four routes to close |
| 2a uid pick | Opus | accounts security (K1, I4) |
| 2b grants, homes | Opus | the privilege path; rollback order |
| 2c tools, patch 16 | Sonnet | tools over a designed protocol |
| 3 time zone | Sonnet | a parser held to the Mac's library |
| 4a kernel | Opus | the switch, every PTE path, a new call |
| 4b overlay | Opus | every start; the toolchain |
| 4c `ps` | Opus | an `init` grant and a `privd` action |
| 5a Ctrl+D, type-ahead | Opus | `consoled` streams and caps |
| 5b fds, uid, `always` | Opus | pumps, `SPAWN_MAX_HANDLES`, a brush seam |
| 5c `wait PID` | Sonnet | one brush patch |
| 5d `&` lists | Opus | the phase's largest item |
| 6 tools | Sonnet | mechanical |
| 7 system | Sonnet | four small items; review it with Opus (password wipes) |
| 8 test speed | Sonnet | moves and measurements |
| 9 leftovers | Sonnet | two small items |
| 10 patch 7 | Sonnet | six lines; stop-and-report exit |
| 11 close | Sonnet | documents, three runs |

**Merging to main.** 1 first, alone (it closes the gap 7.8 opened). 2a alone. **2b and 2c together** (2b's grants have no proof on a boot until 2c's steps). 3 alone. 4a alone (nothing calls `process_info` yet), 4b alone, 4c alone after 4b. 5a alone; 5b after 4c (narrowed launches and `session`); 5c and 5d alone, 5d after 5b. 6 after 4b. 7 alone. 8 after 1–7. 9 and 10 alone, in either order. 11 last.

**Assumptions I could not verify (nothing was built or run for this plan):**

1. **The Mac's C library takes every POSIX form** in `sumi-tz`'s list (`/time` past 24 h and negative, `<+0545>` names). Task 3's libc test compares by hand where it does not, and says which.
2. **`/etc/localtime` on the building Mac is TZif version 2 or later with a footer.** Else `UTC0` with a warning (§11 risk 5).
3. **`fude -c` may not read `~/.config/fude/init`.** If it does not, `s14`'s "no `fake`" proves nothing; its `HOME` line still fails without Task 1.
4. **`libc.a` has a `.data.rel.ro` object a program can reach by name** (Task 10 Step 1); if not, the host check stands alone.
5. **`regex`'s Unicode features and `libc` for `sumi-tz` resolve offline** (both crates are already locked: `libc` 0.2.191 in the root lock).
6. **The login boot stays under 80 s** with Tasks 2c, 4c and 7's steps before Task 8 moves them (53.5 s at 7.8's close; the account steps hold two logins and six boxes).
7. **`password_idle = 5` in the test configuration does not cut a login** of any boot that waits more than 5 s at `password:`. If one does, the 5 s goes into `login-admin`'s configuration only and the rest keep 60.
8. **The pick gives `bob` 1003 and `carol` 1004** on the test fixture (users 1000–1002, `admin` 10, extra groups from 100). If not, the steps assert what the rule gives.
9. **`privd`'s `frames:4096`** holds 64 derived views and a 4096-process snapshot (measured in Tasks 1 and 4c).

**Where the spec and the code disagree, and what the plan does:**

1. **"One toolchain rebuild" (76-D27).** xtask's toolchain hash covers `crates/sumi-abi`, `crates/sumi-proto` and `user/sumi-sys` as well as the overlay (`std_toolchain.rs`), so Tasks 1, 2a, 2b, 4a, 4c, 5a, 6 and 7 rebuild it too. The plan keeps every overlay *source* change in 4b (the spec's intent: one risky change) and budgets the rebuilds' time.
2. **`fd:3` twice (§5.5.3).** Step 2 gives the prelude on `fd:3`; step 4 (I7) gives the list's own fd 3 as `fd:3`. The prelude goes on the handle `list`.
3. **The rollback `MAKE_HOME` after a failed `REMOVE_USER`** would be refused by I6's guard if the user still owns files in `/tmp`. `MakeHome.again` skips the owned-nodes guard; only `privd`'s rollback sets it.
4. **"No existing Fude boot grows" (§5.8)** against Task 1's four steps in `fude-libs` (§6, §10). Task 1 follows §6. And `fude-tools` and `fude-jobs` are born with their first steps (Tasks 3 and 5a), not in Task 8, so no step is written twice and no boot passes 80 s meanwhile; `login-admin` stays Task 8's, as §10 says.
5. **`UID` and `EUID` not exported (§5.5.7)** needs brush's Sumi `users` to stop reading the environment; the spec names no patch. It is brush patch 18, in Task 5b (16 and 17 keep the spec's tasks).
6. **"A `READ`-only duplicate" (§5.4)**: a handle handed on at `spawn` needs `TRANSFER`, and `std` re-passing `session` needs `DUPLICATE`. `SESSION_RIGHTS` and `PROCESS_LIST_RIGHTS` say so; neither has `MANAGE`, `SPAWN` or `INSPECT`.
7. **§5.10's "stacktest step"**: `stacktest` is a Rust program; the step needs a static TCC program, `relro_libc.c`.
8. **§6's "a `serve` test"**: `sumi-rt` does not build on the Mac. The flag rule is `sumi_proto::dir::open_refused` (host-tested); the refusal before the handler and the buffer wipe are the ktest `serve_rules`.
9. **§13's 76-D40 line still says `INVALID`** for unknown bits; m5 amends it. The plan follows m5 (`BAD_MESSAGE`).
10. **`sumi_sys::spawn` keeps its signature** and `spawn_with_cmdline` is added, so Task 4a needs no overlay source change (`std` calls `sumi_sys::spawn`).
11. **Decided here, left to the builder by §12**: the ordinals, `ProcessInfo`'s order, `useradd -G` left out (§5.2 step 6), the targets' forms (`NAME -r`, `-` for an empty list), `BOX_COMMAND_MAX` from the box's 56 columns, where each step lives.

**Risks** (§11 stands; what the plan adds):

1. **Task 5d** can grow past four days; its Step 3 has an exit, and nothing else depends on it.
2. **Task 5a's caps** move the root-frames floors; if the login boot falls under `ROOT_FRAMES_FLOOR`, `CONNS_PER_JOB` comes down to 32 before any floor (§11 risk 10) — that is Task 5b's number, so 5a reports and the controller rules before 5b.
3. **The login boot carries six tasks' admin steps** until Task 8 (assumption 6).
4. **The toolchain rebuilds** in eight tasks add minutes to each of their full runs.
5. **Task 1's `PATH`/`HOME` steps** and **Task 2b's grant checks** are where a mistake costs most: review both with the spec's §5.1 and §5.2 beside the code, line by line.
