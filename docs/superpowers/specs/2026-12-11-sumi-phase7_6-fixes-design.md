# Phase 7.6: the `sudo` view, accounts, `ps`, the time zone, and fixes (design)

Written 2026-12-11. The owner decided every question in a design talk with the controller the
same day (section 13), so this document records decisions; it asks nothing. It builds on `main`
at a55aa54 (phase 7.8 and the kibi part of 7.6 merged). The kibi part of 7.6 is done and is not
redesigned here. Each decision is marked **[decided]** (the owner's) or **[ruling D]** (mine,
made here, a "designer's call"), or **[builder]** (left to the plan or the implementer, with
the bounds it must keep). Every ruling is listed in section 13 with what it costs if it is
wrong. Where a claim about the code was checked against the source for this document it says
"(read)"; nothing here was built or run, and no `cargo xtask` was run.

Where the code disagrees with a decision, the text says so and gives a ruling. There is one
such place: decision 8 calls the login boot "the suite's critical path", and it no longer is
(5.8, 76-D44).

## 1. Why

- **`sudo` still trusts the asker's view.** Invariant A8's three locks protect the one program
  `privd` starts. One step down they do not: a program `privd` started fetches the programs it
  starts, and reads its other files, through the view the asker handed over. Since phase 7.8
  Task 5 a person can write a program, so an asker can hand `sudo` a view of their own making
  and choose the code that runs as root one step down (`sudo env X`, any command typed into
  `sudo fude`). The owner accepted that gap until 7.6. It is first.
- **Accounts cannot change.** `accountd` already answers `ADD_USER`, `REMOVE_USER` and
  `SET_GROUPS` (read), but nobody can reach them: `privd` grants only `SET_PASSWORD`. Kura
  (phase 10) will make the system persistent; with accounts that can be added and removed now,
  Sumi is a full working system as soon as Kura lands.
- **Times are UTC only.** `ls -l` and `uptime` print UTC (read: `time_text`, `uptime_line`),
  and the status row's clock takes a fixed offset (`Timezone { offset_minutes }`), wrong half
  the year.
- **Nobody can see what runs.** There is no `ps`. The kernel lists a job's pids (`job_list`),
  but nothing names a pid's program, its command line, its memory or its CPU time, and a
  session sees only its own job (follow-ups, line 448).
- **Small faults add up.** The follow-ups list Fude faults (Ctrl+D ends the whole line's input,
  type-ahead lost, `&` lists without pids, no fds above 2, at most 15 programs on a console
  job, `wait PID`, a 10 s wait at start, a cryptic `always` refusal), tool faults (`head -5`,
  `rm -r`, `touch`, `grep` on non-ASCII) and system faults (a memory refusal shown as "unknown
  protocol status", no idle timeout at `password:`, password copies left in buffers, no process
  cap on a session, servers that ignore write flags). 7.6 closes them.
- **Leftovers of 7.8.** The Doom boot runs 332 frames above the root-frames floor and checks
  none; the room line reads "or more more"; a static TCC program's `.data.rel.ro` stays
  writable.

## 2. Goals, non-goals, anti-goals

**Goals**

1. `privd` builds the root program's view itself, from the system's own `/boot`, `/sys`,
   `/bin`, `/svc`, `/tmp`, `/home` and `/dev`, as a login session's view is built. The asker's
   view is ignored; the working directory is kept. Holes (1) and (2) of A8's "What it does not
   cover" close. [decided]
2. `useradd`, `userdel` and setting a user's groups, by members of `admin` through the admin
   box, as changing another user's password works today. A new user's home exists at once.
   Accounts are kept in a form Kura can later store as they are; until Kura nothing persists
   across a reboot, and the system says so. More than 16 groups is refused clearly. [decided]
3. A POSIX `TZ` rule as the time zone: a system default built into the image from the Mac's
   zone, overridable per user by `TZ`; one small parser for the Rust tools; local times in `ls
   -l`, `uptime`, a new `date` and the status row. [decided]
4. `ps` lists the caller's session's processes with PID, memory, CPU time and command line; `ps
   -a` lists every process with its user, after the admin box. [decided]
5. The eight Fude fixes, the four tool fixes and the five system fixes of section 13. [decided]
6. Every boot under about 80 s, none over 100 s; the login boot split as the follow-ups
   propose. [decided]
7. The 7.8 leftovers: a root-frames floor for the Doom boot, the room line's text,
   `.data.rel.ro` in the RELRO run. [decided]

**Non-goals** (out of 7.6, each [decided])

- Mouse input in consoles; a history store; splitting large files; the 8-bit screen path;
  threading items (phase 13); snapshot sharing (Kura); extending the tools one at a time with
  the owner (a separate round).
- `top`; killing another user's processes (later, through the same grant as `ps -a`).
- kibi's own leftovers (follow-ups, "Phase 7.6: kibi", lines 811 to 816): a user's kibi config
  lost at reboot, no boot showing kibi gone after a hang-up, a closed console with its key
  stream open, a failing terminal restore hiding the first error, the L13 exemption keyed on
  Pause values, the lone-Esc margin, a paste costing one wait per byte, and no newline after a
  file's last line. They are known and stay open. None is trivial enough to take in passing.
  [ruling D, 76-D49]
- Persisting accounts, homes or the time zone across a reboot. That is Kura's.
- `groupadd`, `groupdel`, changing a user's name, shell or full name. [ruling D, 76-D12]
- Setting the clock (`date -s`). `date` prints only.

**Anti-goals**

- No gate on uid 0, anywhere. `ps -a` and the account tools go through `privd`'s policy and the
  box, never through "the caller is root" (owner's standing rule; N10).
- No handle with more authority than the action needs reaches a user: `ps -a` gets a list,
  never a handle to the root job; an account grant passes exactly one request.
- No second time-zone format to maintain: no tz database, no fixed offsets. [decided]
- No custom view for `sudo`. Linux has none and no use was seen. [decided]

## 3. Constraints

- **The standing rules.** No root or uid-0 gates; narrow capabilities, compared with other
  kernels. Core invariants in `docs/invariants.md`, each entry self-contained, updated in the
  same task that changes the behaviour. Host tests and boots are the proofs. Every boot under
  about 80 s, none over 100 s.
- **The build shape.** One phase, in the owner's order 1 to 10 (section 10), task by task, each
  task reviewed and merged on its own, as in 7.7 and 7.8. [decided]
- **The `std` overlay.** Changing `third_party/rust-std-sumi` rebuilds the toolchain. Every
  overlay change of the phase goes into one task (76-D27).
- **Message limits.** A message carries at most `MSG_MAX_BYTES` (65 536) bytes and
  `MSG_MAX_HANDLES` (16) handles; a bootstrap message up to `SPAWN_MAX_HANDLES` (64) handles
  (read, `crates/sumi-abi/src/lib.rs`).
- **Nothing persists until Kura.** `accountd` keeps changes in memory (read:
  `user-std/accountd/src/main.rs`); `ramfsd` keeps homes in RAM. A reboot brings back the
  accounts and homes built into the image.
- **No new tz data.** The image carries one rule string, not a database.

## 4. Approaches

### 4.1 The `sudo` gap (R4)

- **A. `privd` builds the view.** [decided] It derives a view from its own with the same keep
  list a login session gets, and gives that as the program's `ns`. The asker's `ns` is closed
  unused. Every file the program and its children reach is the system's. Closes (1) and (2);
  (3), Rust programs, falls with them since a Rust program's only road was the view.
- **B. Pass the mark and `sys` to every child.** Rejected by the owner: it closes (1) only for
  programs of the image and leaves (2).
- **C. `logind` makes the view on `privd`'s request** (over `/admin/sessions`). Not taken: the
  owner's words are that `privd` builds the view "itself", and it would make every `sudo`
  depend on `logind`. Its one merit, one owner of the keep list, is kept another way (76-D1).

### 4.2 `&` lists that are not plain pipelines

- **A hook naming the task.** brush runs the list as a task (a clone of the shell on a thread)
  and tells the launcher which task each program belongs to. The job then has pids, but only
  once a program starts, so `$!` has nothing to give at `&` time, and a task between programs
  has no pid at all.
- **A Fude of its own.** [ruling D, 76-D30] Fude starts a second Fude for the list, carrying
  the shell's state as a prelude of shell text. The list then is a process with a pid from the
  first moment, as bash's subshell is: `$!`, `kill`, `wait` and `jobs -l` work on it with no
  new rule. It costs a process and a start per `&` list, and it is the larger change (5.5.3).

### 4.3 Type-ahead after a command

- **Fude drains the run's stdin.** Fude holds the read end; at the run's end it reads what is
  left and gives it to its editor. But Fude cannot tell a line typed with echo off from one
  typed with echo on, and D9's rule is that an unseen line is never shown.
- **`consoled` takes it back.** [ruling D, 76-D29] `consoled` knows what it delivered and which
  lines were unseen. It keeps a read end of the stream, drains it when the run ends, drops the
  unseen lines and puts the rest in front of its type-ahead queue.

### 4.4 Where `ps` gets its facts

- **A process-list service.** Something holding the root job would serve `/svc/processes`. It
  would still need the kernel to say what a pid is, and it would be one more service holding a
  handle to every process.
- **One system call per process.** [ruling D, 76-D21] `process_info(job, pid)` on a job handle
  with the new `READ` right. The kernel answers from what it keeps; what it keeps grows by a
  CPU-time counter, a resident-page counter and a command line.

### 4.5 `.data.rel.ro` of static TCC programs

- **A seventh TCC patch.** [ruling D, 76-D48, recommended] `sort_sections` in `tccelf.c` files
  every section whose name starts with `.data.rel.ro` with the RELRO sections. About six lines
  inside `#ifdef CONFIG_TCC_SUMI`. It covers every object TCC links that clang compiled:
  `libc.a`, the start file, and any static library added later.
- **A linker script for `libc.a`.** xtask would run each member of `libc.a` through `rust-lld
  -r` with a script, as for the start file, or rename its sections with `llvm-objcopy`. TCC
  files sections by their flags, and a writable section stays data whatever its name, so the
  script would also have to clear the write flag, which `lld`'s scripts cannot do reliably; the
  result would be read-only data with relocations applied at the link, which is right only for
  a fixed-address file. More build steps, one archive covered, a second rebuild of `libc.a` for
  TCC to maintain.

The patch is smaller, general, and checked by the layout test TCC already has. See 5.10.

## 5. The design

### 5.1 The `sudo` view (decision 1, task 1)

**What changes in `run_as_root`** (`user-std/privd/src/program.rs`, read). Today it builds a
`Command` with `.handle("ns", owned(ns))`, the asker's view. After the change:

1. `run_as_root` closes the `ns` handle of the six it is given. The wire is unchanged:
   `RunAsRoot::HANDLES` stays six, in the same slots, so `sudo` and every test client keep
   working. [ruling D, 76-D2]
2. It derives a fresh view from its own with `sumi_rt::ns::derive(view, &keep, &[], quota,
   deadline)`, `keep` being the session keep list (below) filtered to what is bound, as
   `logind`'s `Session::session_view` does with `keeps(names_in)`. The quota is made in
   `privd`'s own job, `VIEW_QUOTA_PAGES` (16) pages as `logind`'s, so `privd` pays for it. The
   view lives as long as the program: the program holds its connection, and `privd` keeps none.
3. It gives that view as `ns`, beside `sys`, the mark and the stripped environment, exactly as
   now.
4. The working directory is the asker's, as Linux's `sudo` keeps it. It is a path, resolved in
   the new view; `privd` does not check it. If the path does not exist there, the program's
   relative paths fail as they would on Linux for a directory root cannot enter. [ruling D,
   76-D3]

**The keep list has one owner.** [ruling D, 76-D1] `KEEP`, `OPTIONAL` and `keeps` move from
`user-std/logind/src/view.rs` into `sumi-config` (a module `session_view`), used by `logind`
and `privd` alike. Today the list is `/boot /sys /bin /svc/accounts /svc/privilege /svc/devices
/svc/log /tmp /home /dev/rtc0` (read). `logind`'s test `session_keeps_sys_and_bin`, which
parses both configurations and checks that `logind`'s `ns` covers `KEEP`, moves with it and
checks `privd`'s `ns` too.

**`privd`'s own view widens.** To derive that view `privd` must hold it. Its `ns` in
`user/conf/services.conf` and `user/testconf/login.conf` becomes `/boot /sys /bin /svc /tmp
/home /dev /admin/devices /admin/accounts /admin/sessions /admin/display/prompt /admin/homes`
(`/admin/homes` is task 2's, 5.2). `/svc` and `/dev` are kept whole, as `logind`'s are, because
a view keeps only what is bound when it is made and a whole-directory keep follows later binds:
`/svc/privilege` is `privd`'s own node, bound after its view is made, and `/dev/rtc0` comes
when the driver does. The comment above `[service privd]` ("Its view keeps no files but /boot
and the system image … nothing it opens can reach a requester", carried note O1) is rewritten:
`privd` still opens nothing it hands over. A view is not an open directory: an open through the
derived view reaches `ramfsd` forwarded by `nsd` with the opener's stamp, the root program's,
not `privd`'s (F1). So O1's rule (a privileged process must not hand out a directory connection
it opened) still holds, and the trust assumption grows by one line (section 8).

**What root can do in that view.** Files keep F1's rule, which has no root exception: a sudo'd
program can read `/tmp` and what `0755` leaves open, but not another user's `0700` home. That
is unchanged and intended (N10, the owner's no-root-gates rule).

**What closes.**

- (a) The programs a root program starts are fetched through the system's view. `sudo env X`
  runs the image's `X` or a real file of `/tmp` or a home, never a file of a view the asker
  made.
- (b) Its other files are the system's.
- (c) A Rust program had only (a) and (b) open; nothing is left.
- The follow-ups' Task 5 m3 (`get_snapshot` sends a quota to any server that answers
  `UNSUPPORTED` to `GetSlice`, "goes with R4 to 7.6") is closed by the same change: a root
  program's servers are the system's. The quota sent is the asker's own in every other case, so
  nothing else is needed. [ruling D, 76-D5]

**Hole (4), the program rule, while there.** [ruling D, 76-D4] `PROGRAM_ROOTS` is `["/bin/",
"/sys/", "/boot/"]` (read), so `sudo /sys/lib/libc.so` is taken as a program; and `gives_job`
compares the path with `SHELLS` (`["/bin/fude"]`) exactly, so `sudo /sys/bin/fude` gets no job
of its own. `/sys/` narrows to `/sys/bin/`, and `gives_job` compares after mapping `/sys/bin/X`
to `/bin/X` (N11 says they are one file). The host test `program_path_takes_bin_sys_and_boot`
lists `/sys/lib/libc.so` as kept today; it moves to the refused list.

**What `only` keeps.** A narrowed command (`only`, `always`) has no `/svc/privilege`
(`ALWAYS_KEPT` in `fude/src/narrow.rs` is `/boot /sys /bin /svc/accounts`, read). So A neither
weakens `only` nor gives a way out of it: a narrowed program cannot ask for `sudo` at all. What
A drops is only handing `sudo` a custom view on purpose.

### 5.2 Accounts (decision 2, task 2)

**Who may.** [decided] Members of `admin`, through the admin box, as `passwd OTHER` works
today.

**Three new actions.** [ruling D, 76-D6] `accounts.add`, `accounts.remove` and
`accounts.groups`, each with the user's name as its target, beside `accounts.change` (which
stays `SET_PASSWORD` only). Each is a `Request { action, target }` on `/svc/privilege` (read:
`crates/sumi-proto/src/privilege.rs`), decided by policy, then the box, as today. Policy lines,
in `user/conf/policy.conf` and `user/testconf/policy.conf`, as `accounts.change`'s:

```
accounts.add     group=admin  password=yes  remember=0
accounts.remove  group=admin  password=yes  remember=0
accounts.groups  group=admin  password=yes  remember=0
```

The box names the action: `add user bob`, `remove user bob`, `set the groups of bob`. A grant
is a connection `privd` serves, which passes on exactly one request of the matching kind for
that name and refuses anything else (`ACCESS_DENIED`), as `PasswordGrant` does (read:
`user-std/privd/src/lib.rs`). `PasswordGrant` generalises to an `AccountGrant { kind, name }`
with the same three states (Ready, Sent, Spent). `Wanted` gains `AddUser`, `RemoveUser` and
`SetGroups`. The host test `password_grant_is_one_set_password` keeps its meaning (an
`accounts.change` grant passes nothing but `SET_PASSWORD`) and gains a twin for each new kind.

**`privd` serialises account changes.** [ruling D, 76-D9] One account change at a time; a
second is answered `BUSY`. This makes the check-then-act steps below safe without a lock in
`accountd` or `ramfsd`.

**`useradd NAME [-c FULL_NAME] [-G GROUP,…]`.**

1. The tool asks for `accounts.add NAME`; on the grant it sends `ADD_USER` with uid 0, gid 0,
   home `/home/NAME`, shell `/bin/fude` and the full name.
2. `privd` checks that `/home/NAME` does not exist (it has `/home` in its view now) and refuses
   with `EXISTS` if it does.
3. `privd` passes `ADD_USER` to `accountd` on a fresh admin connection. **uid 0 means "pick
   one".** [ruling D, 76-D7] `accountd` takes one above the highest uid it has given or loaded
   in this boot, at least 1000, never a uid removed in this boot. The gid is the same number, a
   new group named after the user. An explicit uid below 1000, or 65534 (`nobody`), is refused
   `INVALID`. [ruling D, 76-D8] `ADD_USER`'s answer changes from a bare `OK` to the `UserReply`
   of the new user, so the tool can print the uid.
4. `privd` sends `MAKE_HOME { name, uid, gid }` to `ramfsd`'s new admin node (below). If that
   fails, `privd` removes the user again through a second admin connection (the first is spent)
   and reports the home's error.
5. With `-G`, the tool then asks for `accounts.groups NAME` and sets the groups (a second box).
   The first version may leave `-G` out if the box twice is clumsy; [builder] chooses, and if
   it is left out `usermod -G` does it.

A new user has no password and cannot log in until `passwd NAME` sets one, as on Linux;
`useradd` says so in its last line. [ruling D, 76-D11]

**`userdel NAME`.**

1. The tool asks for `accounts.remove NAME`.
2. `privd` refuses a user who has a live session: `logind`'s `/admin/sessions` gains
   `SESSIONS_OF_UID { uid }` (answered with a count), beside `SESSION_OF` (read:
   `crates/sumi-proto/src/sessions.rs`). The tool prints `userdel: bob is logged in`.
3. `privd` passes `REMOVE_USER` to `accountd`, then sends `REMOVE_HOME { name, uid }` to
   `ramfsd`, which removes `/home/NAME` and everything below it if the directory's owner is
   that uid.
4. **The home always goes.** [ruling D, 76-D9] Linux's `userdel` keeps it unless given `-r`. On
   Sumi a kept home would be a `0700` directory that nobody can enter (F1 has no root
   exception) and that blocks adding the name again. Files the user owns in `/tmp` stay, owned
   by a uid that is never reused in this boot.
5. `remove_user` in `crates/sumi-accounts/src/lib.rs` leaves the user's own group behind today
   (read). It now removes the group too when no other user has it as primary group and it has
   no members. [ruling D, 76-D9]

**`usermod -G GROUP,… NAME` and `usermod -aG GROUP,… NAME`.** [ruling D, 76-D12] Linux's names:
`-G` replaces the supplementary groups, `-aG` adds. The tool reads the current groups
(`GROUPS_OF` on `/svc/accounts`), works out the full list, asks for `accounts.groups NAME` and
sends `SET_GROUPS`. An unknown group is refused by `set_groups` (`NotFound`). There is no
`groupadd` in 7.6: a new group needs an image rebuild until a later round.

**`ramfsd`'s admin node.** [ruling D, 76-D10] `ramfsd` publishes `admin:/admin/homes` beside
`tmp:/tmp` and `home:/home`, kept only in `privd`'s view (as `/admin/accounts/admin` is in
`privd`'s alone). It answers two requests, decided by the capability of holding the node (N10),
never by the caller's uid:

- `MAKE_HOME { name, uid, gid }`: makes `/home/NAME`, owned by that uid and gid, mode `0700`,
  with the skeleton files `make_home` and `skel_files` make at start today (read:
  `user-std/ramfsd/src/main.rs`). `EXISTS` if the name is there. The home's nodes are charged
  to the new uid's quarter (F2).
- `REMOVE_HOME { name, uid }`: removes the tree, charges given back. `NOT_FOUND` if there is no
  such directory; `ACCESS_DENIED` if its owner is another uid. `sumi-ramfs` gains
  `Fs::remove_tree`, with a bound on depth (an explicit stack, not recursion: the follow-ups'
  line 468 is about the tools' own recursion, and `ramfsd` must not fault on a deep tree
  either).

**The form Kura stores.** [ruling D, 76-D13] Accounts are kept as the three texts xtask already
writes into the ramdisk: `etc/passwd`, `etc/group` and the hashes file, in exactly today's
formats (`write_passwd`, `write_group`, `write_hashes`, read:
`crates/sumi-accounts/src/files.rs`). After each change `accountd` renders the three texts from
memory and keeps them as its current record; a later phase hands that record to Kura unchanged.
Two host tests prove the form: `load` of the rendered record gives back the same accounts
(round trip, after random adds, removes and group changes), and the record of a fresh load
equals the files xtask wrote byte for byte. No new format and no version line: the formats are
Unix's and Kura stores files. The next uid is not stored: it is one above the highest uid in
the record, which is right across a reboot as long as removed users' files do not survive the
reboot, as they do not until Kura. When Kura arrives, the record gains a high-water mark, or
Kura's design says how removed uids stay retired. The record is not written anywhere in 7.6.

**Saying that nothing persists.** `useradd`, `userdel` and `usermod` end with one line: `(until
the next start: accounts are kept in memory until Kura)`. The `--help` of each says the same.

**More than 16 groups.** [decided, details ruling D, 76-D14] Today `groups_of` truncates
silently at `MAX_GROUPS` (16, the primary group included), `logind`'s probe copies at most 16,
and `std`'s `CommandExt::identity` refuses more, so a user in 17 groups gets `cannot start a
session` (follow-ups, line 388). After:

- xtask refuses to build an image with a user in more than 16 groups (`xtask/src/accounts.rs`),
  naming the user and the count.
- `sumi_accounts::load` refuses such a file (`Refused::Full`), so a hand-made ramdisk cannot
  get past it.
- `set_groups` already refuses (`Refused::Full`, `NO_SPACE`); `usermod` prints `usermod: bob
  would be in 17 groups; at most 16, the primary group included`.
- `groups_of` no longer truncates: with every way in refused, more than 16 cannot happen, and a
  `debug_assert!` says so.

**Fude sees new users.** [ruling D, 76-D15] brush's Sumi `users` (patch 2) reads other accounts
from `/boot/etc/passwd` and `/boot/etc/group`, so `~bob` and completion do not know a user
added while the system runs. A brush patch 16 reads them from `/svc/accounts` (`LOOKUP_NAME`,
`GROUP`) instead, falling back to the files if the service does not answer. Small, and without
it the new tools look broken in the shell.

### 5.3 The time zone (decision 3, task 3)

**The rule.** [decided] A POSIX `TZ` string, such as `CET-1CEST,M3.5.0,M10.5.0/3`: standard
name and offset, optional summer name, offset and the two change rules (`Mm.w.d`, `Jn` or `n`,
each with an optional `/time`). The sign is POSIX's: `CET-1` is one hour east of UTC.

**Where the default lives.** [ruling D, 76-D16] `timezone` in `/boot/etc/console.conf`, the key
that exists today (read: `crates/sumi-config/src/console.rs`), now holds the POSIX rule. One
place: an installer changes one line later. `UTC` stays valid (as `UTC0`). The old forms
`UTC+HH:MM` and `UTC-HH:MM` are refused with a message that names the new form, since their
sign is the opposite of POSIX's and silently reading one as the other would be an hour or more
wrong.

**How xtask fills it.** [ruling D, 76-D16] `user/conf/console.conf` says `timezone = host`.
When xtask builds the image it replaces `host` with the rule of the Mac's zone: it reads
`/etc/localtime` (a TZif file on macOS), and a TZif file of version 2 or later ends with the
POSIX rule of that zone between its last two newlines (RFC 8536, the footer). xtask takes that
footer. If the file is version 1, has no footer, or cannot be read, xtask uses `UTC0` and
prints a warning. The override is a file `conf/timezone.local` in `dev/os/conf` holding one
rule; if present it wins over the Mac's. A rule is checked with the same parser the system uses
before it goes into the image. The test configuration `user/testconf/console.conf` names a
fixed rule (`CET-1CEST,M3.5.0,M10.5.0/3`), so test images do not depend on the machine that
builds them.

**Per user.** [ruling D, 76-D18] `logind` reads `timezone` from `/boot/etc/console.conf` and
sets `TZ` to it in every session's environment, beside `HOME`, `USER` and the rest (read: the
list in `user-std/logind/src/session.rs`'s module docs). A user overrides it with `export
TZ=…`. musl reads `TZ` already; a C program's `localtime` follows it. musl also accepts a `TZ`
naming a file, which Sumi does not ship; such a value gives UTC with musl's own fallback, and a
marked (`sudo`) program ignores a file `TZ` anyway (A8).

**One parser.** [ruling D, 76-D17] A new `no_std` crate, `crates/sumi-tz`, with no allocation:
`Rule::parse(&str)`, and `Rule::local(utc_seconds) -> Local { offset_seconds, abbreviation,
summer }`. Used by `dispd` (the status row's clock, which uses `Timezone { offset_minutes }`
today), the tools (`ls -l`, `uptime`, `date`), `logind` (only to check the value it sets) and
xtask (to check the rule it writes). `sumi-config`'s `Timezone` becomes a `sumi_tz::Rule`. The
tools take `TZ` from their environment, else `console.conf`'s `timezone`, else UTC
(`tools/src/system.rs` gains `local_zone()`).

The parser is checked against the Mac's own C library: a host test sets `TZ` to each of a list
of rules (both hemispheres, `Jn` and `n` days, `/time` past 24 h and negative as RFC 8536
allows, half-hour and 45-minute offsets, names in `<+0545>` angle form, zones with no summer
time) and compares `Rule::local` with `localtime_r` at every hour boundary near each change and
at random instants over 1970–2100. One test, run alone in its process (setting `TZ` is not
thread-safe), so it is a separate test binary.

**`date`.** [ruling D, 76-D19] A new tool: `date` prints `Fri 11 Dec 2026 14:03:07 CET`, `date
-u` the same in UTC. It cannot set the clock.

**What changes in the output.** `ls -l` prints local times (its doc says "UTC" today: changed);
`uptime` prints local time with the zone's abbreviation (`uptime_line`); the status row's clock
follows the rule, summer time included.

### 5.4 `ps` (decision 4, task 4)

**What `ps` shows.** [decided] (The numbers below are illustrative.)

```
$ ps
  PID    MEM     TIME  COMMAND
   41  2.1M  0:00.84  fude
   57  1.3M  0:00.02  ps
$ ps -a
USER     PID    MEM     TIME  COMMAND
root       2  1.0M  0:00.11  [init]
root       9  4.8M  0:01.92  [dispd]
…
test      41  2.1M  0:00.84  fude
```

- `ps` with no arguments: the processes of the caller's login session (its session job and
  everything below it).
- `ps -a`: every process on the system with its user, the services too, after the admin box.
- MEM is resident memory (76-D23), TIME the CPU time used, COMMAND the command line the starter
  declared, or the process name in brackets if it declared none (the services, which `init`
  starts).
- User names come from `/svc/accounts` (`LOOKUP_UID`), numbers if the lookup fails.

**What the kernel has today** (read). `job_list(h, pids, cap)` (syscall 23) lists the pids of a
job's subtree and needs `MANAGE`. `job_usage` (59) and `job_info` (60) describe a job, also
needing `MANAGE`. `Process` (`kernel/src/user/process.rs`) has a pid, a job, a name of at most
32 bytes and an identity, but no CPU time and no command line; `Thread`
(`kernel/src/sched/thread.rs`) counts no run time. `AddressSpace` (`kernel/src/mm/vmm.rs`)
holds a `Charge` of the frames charged to the job for it (page tables and `map_new`), not the
pages a process has in use.

**What the kernel gains.**

1. **A `READ` right on jobs.** [ruling D, 76-D20] `rights::READ` on a job handle means "may
   list and describe". `job_list`, `job_usage`, `job_info` and the new `process_info` need
   `READ`. `JOB_RIGHTS` and `APP_JOB_RIGHTS` gain `READ`, so every handle that could list
   before still can. A `READ`-only duplicate (H2: rights only shrink) can list and describe and
   nothing else: no `MANAGE` (no kill, no `job_open_process`), no `SPAWN`. `INSPECT` stays the
   spawner's alone (H7, the SIP rule in `sumi-abi`'s tests).
2. **`process_info(job, pid, out)`**, syscall 78 (`SYS_VMO_FREEZE` is 77, the last, read).
   [ruling D, 76-D21] For a live process `pid` in the subtree of `job` (with `READ`), it writes
   a `ProcessInfo`: pid, uid, gid, app, state (running, suspended, ended), number of live
   threads, CPU time in nanoseconds, resident pages, the name and the command line. `NotFound`
   for a pid not in the subtree, so a handle tells nothing about processes outside it (J5).
3. **CPU time.** [ruling D, 76-D22] Each `Thread` gets a run-time counter. `switch_to`
   (`kernel/src/sched/mod.rs`) adds the time since the outgoing thread was switched in, from
   the clock the scheduler already reads. A process sums its live threads' counters and keeps
   the sum of its ended threads, added when each is reaped. `process_info` reads the sum under
   the process's thread list lock, a hold that grows with the process's live threads: it goes
   into the L7 list of bounded holds not counted in steps, with the rest of the walks there.
4. **Resident pages.** [ruling D, 76-D23] `AddressSpace` keeps a count of user pages mapped
   present, changed wherever a page-table entry is set present or cleared (mapping an object,
   filling a page on touch, giving back, unmapping, the address space's end). A walk of the
   page tables at each ask was the alternative: exact by construction but a hold of the
   address-space lock that grows with the mapping. The counter is read without the lock. A page
   shared with other processes (the image's code, a library) counts in each, as Linux's RSS
   does. A ktest maps, touches, gives back and unmaps in every way the kernel has and compares
   the counter with a walk after each step.
5. **A command line.** [ruling D, 76-D24] `SpawnArgs` gains `cmdline: *const u8` and
   `cmdline_len: u32` at its end (as `interp_vmo` was added in 7.7, read): at most
   `SPAWN_CMDLINE_MAX` (256) bytes of UTF-8, checked as `process_name_ok` checks a name (no
   controls, no bidi overrides), else `Invalid`. It is copied into the process and charged to
   its job's kernel bytes. 0 bytes: none. It is the starter's declaration, not a fact the
   kernel checks, as `/proc/PID/cmdline` on Linux is the process's own. `std`'s `Command`
   passes the program's arguments joined by spaces, cut at 256 bytes on a character boundary
   with `…` at the end; `sumi-rt`'s spawn passes none unless asked.

**The caller's session.** [ruling D, 76-D25] `ps` needs a `READ` handle on its session's job.
Fude holds that job already: `logind` gives the shell a duplicate of the session job as `job`
(read: `spawn_shell`, `handle_duplicate(session, JOB_RIGHTS)`). Fude gives every program it
starts a handle `session`: its own `session` if it was given one, else a `READ`-only duplicate
of its `job`. `std` passes a `session` it holds on to the children it starts unless the starter
names one, so `env ps` works too. A program without `session` (one a service started) lists its
own job's subtree, which its `job` handle allows. A program learns pids, names, command lines
and usage of its own session, as on Linux; nothing outside it.

**`ps -a`.** [ruling D, 76-D26]

- A new `privd` action `processes.list` (no target), policy `group=admin password=yes`,
  `remember=5m` in the shipped policy and `remember=0` in the test policy, as `run-as-root`.
- `privd` holds a `READ`-only duplicate of the root job: a new `init` grant `process_list`
  (`grants = identity_authority process_list` on `[service privd]`), which `sumi-config`
  accepts for `privd` alone, by a test as `code_authority_only_for_inits_children` does for the
  code authority.
- On a grant `privd` takes a snapshot (`job_list` on the root job, then `process_info` for each
  pid, at most 4096 processes) and answers with the list, in as many 64 KiB messages as it
  needs, on a one-use connection. `ps` formats it.
- **Never the handle.** `privd` never hands the root job out, not even `READ`-only: a handle
  would let the user's program, and what it starts, list the system for as long as it lives. A
  snapshot is one look, which is what the box asked about.
- Killing another user's process later is a second action on the same path (`processes.kill
  PID`), not designed here.

### 5.5 Fude (decision 5, tasks 5a to 5d)

#### 5.5.1 Ctrl+D ends only the current input

Today `EndOfInput` (Ctrl+D on an empty line) closes the effective front's stdin (read:
`user-std/consoled/src/jobs.rs`). That stream is the run's console job's stdin, shared by every
program of the command line, so in `cat; cat` the second `cat` sees end of input at once.

[ruling D, 76-D28] At `EndOfInput` `consoled` closes the write end as now, and makes a new
stream for the job, keeping its write end and holding the read end for the job. A new request
on the job connection, `TakeInput`, hands the current read end over (a duplicate, `READ`).
Fude's launcher asks for it before each launch that gives a program the console's stdin, in
place of handing on the stream it took at the run's start. The program that saw end of input
has the closed one; the next one gets the new one. One round trip per launch that reads the
terminal. A program started in the background gets no console stdin today and still gets none.

#### 5.5.2 Type-ahead survives a command's end

[ruling D, 76-D29] `consoled` keeps its own duplicate of each run's stdin read end. When the
run ends (its console job's last connection closes), `consoled` reads what is left in the
stream without waiting, and puts it back in front of the console's type-ahead queue
(`TYPEAHEAD_MAX` bounds it; what does not fit is dropped and the bell sounds once). It knows
the boundaries of the lines it delivered and which were typed with echo off (it records, per
delivered line, its length and whether it was unseen, a small queue bounded by the stream's
ring); unseen lines are dropped, as D9's rule wants. Fude's editor then reads the queue first:
complete lines run one by one as typed, a partial line appears in the editor, as bash does.
Host tests in `consoled`'s `Jobs` tests; a boot step types `sleep 2` then `echo typed` before
`sleep` ends and sees `typed`.

#### 5.5.3 `&` gives pids for every list

Today only an `&` pipeline of plain commands is launched with pids (brush patch 10); `{ a; b; }
&`, `while …; done &`, `f &`, `a && b &` and lists with substitutions run as tasks without pids
(follow-ups, line 433).

[ruling D, 76-D30] With the job-control hook installed (an interactive Fude on Sumi), every
other `&` list runs in a Fude of its own:

1. Fude writes a prelude: the shell's state as shell text, produced by brush's own builtins
   (`declare -p` for variables and arrays, `declare -f` for functions, `alias -p`, `set +o` and
   `shopt -p` for options, `set --` for positional parameters, `trap -p`, `cd` for the working
   directory, `umask`).
2. It starts `/bin/fude --list` in a new pipeline job with the prelude and the list's text on a
   stream given as `fd:3` (the next item makes that possible), its stdin null as for any `&`
   task, no terminal.
3. `$$` stays the parent's: the child takes it from an environment variable Fude sets and
   removes. `$!` is the child Fude's pid at once. `kill %1`, `wait %1`, `wait $!` and `jobs -l`
   reach it as a process. The programs it starts are in its job, below its pipeline job, so a
   kill of the job ends them all.
4. Readonly variables are recreated readonly. What text cannot carry (open fds other than 0 to
   2, coprocesses) is not carried; a list that uses one is run as a task as today, with a line
   saying why.

Without the hook (scripts, tests on the Mac), `&` lists stay tasks as upstream.

This is the biggest Fude item: two to four days, most of it the prelude's round trip, which
gets a host test of its own (state in, prelude, state out, equal) over brush's own test
fixtures for `declare`. If it proves larger, the task splits: `{ …; } &` and `f &` first.

#### 5.5.4 fds 3 and up reach programs

Today the launcher hands a program `fd:0` to `fd:2` only, and `sumi-posix`'s `standard` takes
only 0 to 2 (read: `user-std/sumi-posix/src/start.rs`).

[ruling D, 76-D31]

- The launcher hands every open fd of the launch request from 3 up, as `fd:N` (a stream end) or
  `fd:N:file` (a file connection), the same names `std`'s `Command` uses for 0 to 2.
- At most 32 of them; past that the start is refused with `fude: PROG: too many open files to
  pass (at most 32 besides 0 to 2)`. 32 leaves room in `SPAWN_MAX_HANDLES` (64) for the fixed
  handles, which the launcher's host test sums.
- `sumi-posix` takes every `fd:N` and `fd:N:file` the start-up message has, so a C program sees
  `3>file` as fd 3.
- A Rust program takes them by name with `std::os::sumi::startup::take("fd:3")`, which exists
  (read); no `std` change.

#### 5.5.5 More than 15 programs on a console job

`CONNS_PER_JOB` is 16 (read), and each program that runs on the terminal holds a job
connection, so the 16th stage of a pipeline gets `no terminal for …`. [ruling D, 76-D32]
`CONNS_PER_JOB` becomes 64. A connection is a channel, paid by `consoled` from its kernel bytes
(each console's `kernel_bytes:7M`); 16 jobs of 64 connections is 1024 channels at most per
console, which the builder measures against the cap and records. A stage past 64 still runs
without a terminal and the line stays.

#### 5.5.6 `wait PID` returns that process's status

Today `wait PID` waits for the job that has the process and gives the job's status, and a pid
whose job was already reported gives 127 (follow-ups, line 464). [ruling D, 76-D33] A brush
patch 17: `wait PID` waits for that process and returns its own status. Ended processes'
statuses are remembered, the last 64 of them (bash keeps a similar list), so `wait $!` after
the job was reported done still answers. A pid neither live nor remembered stays 127.

#### 5.5.7 No 10 s wait for the uid at start

Today `Session::start` calls `my_uid()`, which asks `/svc/accounts` with a 10 s deadline
(`ANSWER_NS`, read: `fude/src/sumi/mod.rs`), and exports `UID` and `EUID`. [ruling D, 76-D34]
Fude reads its own uid from the kernel's stamp on a message it sends itself, as `sumi-posix`'s
`own_identity` does (read: `user-std/sumi-posix/src/sys.rs`): no service, no wait. `UID` and
`EUID` become shell variables that are not exported, as in bash; brush's `users` reads them
from the shell.

#### 5.5.8 A clear line when an `always` rule refuses

Today a rule that does not resolve fails closed with `error: failed to execute command 'ls':
rule: always ls = …` and status 126 (follow-ups, line 467). [ruling D, 76-D35] The line becomes
`fude: ls: not run: the rule "always ls = ~/x" cannot be applied: ~/x does not exist` (the
cause as `resolve` gives it), without brush's prefix, status 126 as now (bash's "cannot
execute"). The narrowing still fails closed.

### 5.6 Tools (decision 6, task 6)

- **`head -5`, `tail -8`.** [ruling D, 76-D41] `sumi-args` (`user-std/sumi-args/src/lib.rs`)
  gains a per-spec "number flag": a tool names the flag that `-<digits>` stands for (`lines`
  for `head` and `tail`), and `-5` parses as `-n 5`. `-n5` and `-n 5` work as now. A host test
  for both tools and for a tool that names none (`-5` stays an unknown flag).
- **`rm -r` goes on past a failure.** [ruling D, 76-D42] It reports each failure (`rm:
  /tmp/x/y: access denied`), carries on with the rest, and exits 1 if anything failed. `rm`
  still refuses `/` (`tools::removal_refused`). The 64 KiB main-stack recursion (follow-ups,
  line 468) is not in scope.
- **`touch` sets an existing file's time.** [ruling D, 76-D43] A new file request `SET_TIMES`
  (ordinal `0x18`, after `GET_SNAPSHOT`'s `0x17`, read: `crates/sumi-proto/src/file.rs`)
  carries a modification time, or "now" (`u64::MAX`). Linux's rule: "now" needs a connection
  open for write or the file's owner; a given time needs the owner. `ramfsd` keeps `mtime_ns`
  already (read) and implements it; every other server answers `UNSUPPORTED`. `std`'s
  `File::set_times` sends it (task 4b's overlay change); `touch_time` in
  `tools/src/platform.rs` uses it. Access times are not kept and `set_times` ignores them.
- **`grep` beyond ASCII.** [ruling D, 76-D45] `regex` gets the features `unicode-perl` and
  `unicode-case`, and `RegexBuilder` `.unicode(true)` (it is `.unicode(false)` today, read):
  `.`, `\w`, `\d`, `\b` and `-i` work on UTF-8 text. `unicode-gencat` and `unicode-script`
  (`\p{…}`) stay out: they cost the most. `grep` keeps `regex::bytes`, so a file that is not
  UTF-8 is still searched. The size is measured before and after (it is 403 920 bytes today)
  and written in the task's report.

### 5.7 System fixes (decision 7, task 7)

- **A start refused for memory.** [ruling D, 76-D36] `status_error` in
  `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/ns.rs` (read, line 513) has no arm for
  `NO_MEMORY` and falls to "an unknown protocol status". It gains `NO_MEMORY → OutOfMemory,
  "not enough memory"`. Part of the one overlay change (76-D27).
- **An idle timeout at `password:`.** [decided: 60 s; ruling D, 76-D37] `logind`'s dialogue
  (`user-std/logind/src/dialogue.rs`, read) numbers its waits first, as the follow-ups say:
  `Action::Wait { id, ns }` and `Input::Waited(id)`, so a stale wait is ignored. Entering
  `State::Password` arms a wait; if it fires before a line, the dialogue clears the screen
  (`CLEAR`) and goes back to the login prompt. The 2 s delay after a wrong password keeps its
  own id. The timeout is a `logind` argument, `password_idle` (default 60 s); the test
  configuration sets 5 s so the boot step is short [ruling D, 76-D50]. Host tests of `Dialogue`
  cover the timeout, a line just before it, and a stale wait after a delay.
- **Password copies wiped outside `accountd`.** [ruling D, 76-D38] `serve::Server` zeroes
  `buf[..len]` after each dispatch (`user/sumi-rt/src/serve.rs`, `dispatch_one`): every server
  pays one `memset` of what it read. `sumi-term`'s discipline
  (`user-std/sumi-term/src/discipline.rs`) makes its line with `LINE_MAX` (4096) capacity at
  once, so it never moves to a bigger buffer and leaves the old one behind; it zeroes what
  erase and kill remove; `Deliver` hands over the bytes and the line starts again at full
  capacity. `consoled` zeroes a `Deliver`'s bytes after writing them to the stream. A1's
  open-gap line shrinks to what remains: the kernel's copy of a message in flight, `dispd`'s
  key events and Argon2's working block.
- **A session job's process cap.** [ruling D, 76-D39] `session_limits` in
  `user-std/logind/src/budget.rs` sets only kernel bytes, frames and priority today (read). It
  gains `processes: 128` and `threads: 512`. The builder measures the highest counts the fude
  boots reach and checks that both caps are at least four times those, else raises them; the
  kernel enforces both already (read: `kernel/src/object/job.rs`). A runaway then meets a clear
  `NoMemory` (now "not enough memory") at 128 processes instead of filling the session's 4.4
  MiB of kernel heap.
- **Servers refuse the write flags they ignore.** [ruling D, 76-D40] `OpenRequest`'s flags doc
  says a server "may refuse or ignore" (read). `serve::Handler` gains `fn open_flags(&self) ->
  u32`, the flags the server honours, default `NODE | DIRECTORY`. `serve::Server` refuses an
  open that asks for `WRITE`, `CREATE`, `EXCLUSIVE` or `TRUNCATE` the handler does not honour
  with `ACCESS_DENIED`, and an unknown bit with `INVALID`, before the handler sees it. Every
  implementor is checked (`init`, `echo`, the driver helper, the test programs, `virtio-blk`,
  `rtc`, `devd`, `sysfsd`, `accountd`, `dispd`, `termtest`, `logind`, `consoled`, `privd`,
  `ramfsd`); `ramfsd` declares all of them, the read-only ones none.

### 5.8 Test speed (decision 8, task 8)

**The code disagrees with the premise.** The follow-ups' figure was 112 s of 135 s for the
login boot; at 7.8's close it ran 53.5 s, and the boots over 80 s were `fude` (85.7),
`fude-pipes` (87.6) and `fude-editor` (80.9) (follow-ups, line 777, read). So the login boot is
no longer the critical path.

[ruling D, 76-D44] The split is done anyway, as decided, because 7.6 adds admin steps (the
`sudo` view, the account tools, `ps -a`, the idle timeout) that would otherwise go into the
login boot.

- **The login boot splits.** The privilege cases at the end of `LOGIN_BOOT` (from `devctl
  restart i8042` to `sudo devctl list`, read) move into a new boot `login-admin` with its own
  image of `login.conf`, and `sessiontest grant2` moves onto `rtc` instead of `i8042`, as the
  follow-ups propose. `login-admin` also hosts 7.6's admin steps.
- **Two more boots.** `fude-jobs` takes the Fude fixes' steps, and `fude-tools` the tools', the
  time zone's and `ps`'s. No existing Fude boot grows.
- **The three over 80 s come under it.** Steps move from `fude`, `fude-pipes` and `fude-editor`
  into the new boots until each runs under 80 s.
- **Results.** Every boot under 80 s, three more boots in a full run. The builder records the
  table of times at the phase's close, as 7.8's follow-ups did.

### 5.9 7.8's leftovers (decision 9, task 9)

- **The Doom boot's floor.** [ruling D, 76-D46] The Doom boot ran at 91 668 root frames against
  `ROOT_FRAMES_FLOOR` 92 000 (`xtask/src/main.rs`, read), and checks no floor. It gets its own,
  `DOOM_ROOT_FRAMES_FLOOR = 91_000`, checked as the login boot checks its floor
  (`ExpectAtLeast` on the job line's `kernel heap,`), with a doc line saying why it differs
  (the Doom boot measured 91 668 at 7.8's close, and the floor leaves 668 frames for drift).
  V5's text says so.
- **"or more more".** [ruling D, 76-D47] `Room`'s `Display` (`crates/sumi-ramfs/src/lib.rs`,
  read) writes `N KiB or more` at the probe's most, and `ramfsd`'s `out_of_room` adds `more`.
  `Room` writes `N KiB` or `at least N KiB`, so the line reads `the heap can grow at least 4096
  KiB more`. The parser in `xtask/src/qemu.rs` (around line 1488) and the login boot's check
  read both forms; a host test for each.

### 5.10 `.data.rel.ro` in the RELRO run (decision 10, task 10)

**Why it is writable.** TCC files a section by its flags in `sort_sections`
(`third_party/tcc/tccelf.c`, read): a writable section is data (class `0x200`) whatever its
name, and only TCC's own constant data with relocations, `.got`, the TLS template and the
constructor tables go into the RELRO run. clang puts `.data.rel.ro*` (constant data that needs
relocating) writable into `libc.a` and the start file, so TCC lays it out as plain data, and it
stays writable for the program's life (`third_party/tcc/SUMI.md`, "What a static TCC program
holds and lacks", read).

**The recommendation: patch 7.** [ruling D, 76-D48] Inside `#ifdef CONFIG_TCC_SUMI`,
`sort_sections` gives a section whose name starts with `.data.rel.ro` the class of the RELRO
sections, after the constructor tables and before `.dynamic`. The existing rule that makes a
RELRO section writable then applies, and patch 2's page-end padding covers it. The static start
already protects the whole run (`PT_GNU_RELRO`) after its relocations, before `main`; in a
dynamic TCC program musl's linker does. Why not the script: 4.5.

- **Tests.** A host check added to the TCC host tests in `xtask/src/tcc.rs`: a static `hello.c`
  linked with `libc.a` has every `.data.rel.ro*` input inside `PT_GNU_RELRO`. A stacktest step
  in `fude-tcc-static` writes to a `libc.a` constant needing relocation and is killed (`#PF`).
- **Bookkeeping.** `SUMI.md` lists patch 7, and `every_patch_is_marked_and_listed` matches it.
  T8 says seven patches.

### 5.11 The `std` overlay, once (task 4b)

[ruling D, 76-D27] Every overlay change of the phase in one task and one toolchain rebuild:

1. `NO_MEMORY` in `status_error` (5.7).
2. `File::set_times` through `SET_TIMES` (5.6).
3. The command line in `spawn` (5.4).
4. `session` passed on (5.4).
5. The `stdio.rs` comment the follow-ups name (line 394).

It sits after the kernel task of `ps` (4a), which it needs, so items 1 and 2 come earlier than
their own tasks; nothing else of the order moves. The rest of the follow-ups' line 394
(`remove_file` and `remove_dir` open the target; error kinds; `set_permissions` after a rename)
stays open.

## 6. What the tests show

- **The `sudo` view.**
  - Host tests in `privd` (the view is derived with the keep list, the `ns` slot is closed
    unread, the program rule) and in `sumi-config` (both configurations' `privd` covers the
    keep list).
  - The `fude-libs` boot (where `stacktest secure-sudo` already hands `sudo` a made view, read:
    A8): a made view in which `/bin/id` is a program of `/tmp` that prints `fake`. Before,
    `sudo env id` printed `fake` as uid 0; after, it prints the real `id`'s `uid=0`.
  - A made view in which `/tmp/x` is another file: `sudo cat /tmp/x` prints the real one.
  - Both steps are checked to fail with task 1 taken out.
- **Accounts.**
  - `sumi-accounts` host tests: uid choice, refusals, own group removed, 16 groups at load, the
    record's round trip and its equality with xtask's files.
  - `privd`: each grant passes its one request.
  - `ramfsd`: `MAKE_HOME`, `REMOVE_HOME`, `remove_tree` on a deep tree.
  - xtask: a fixture with 17 groups is refused.
  - In `login-admin`, `shelltest` runs `useradd bob`, `passwd bob`, `usermod -aG admin bob` and
    `userdel bob`, through the box. In between, a login as `bob` on another console shows his
    home, `id`, and `userdel bob` refused while he is logged in.
- **The time zone.**
  - `sumi-tz` against the Mac's C library.
  - `sumi-config`: the new rule, `host`, and the old `UTC+HH:MM` refused.
  - xtask: the TZif footer, read from a fixture file.
  - In `fude-tools`: `date`, `date -u`, `TZ=UTC0 date`, and `ls -l` all agree with the fixed
    test rule.
  - A C program's `localtime` agrees with `date`.
- **`ps`.**
  - ktests: `READ`-only handles list but cannot kill or open; `process_info` answers `NotFound`
    outside the subtree; CPU time grows with a spinning thread and keeps ended threads' share;
    the resident counter equals a walk; the command line is checked and charged.
  - `fude-tools`: `ps` shows `fude` and `ps` itself with their command lines.
  - `login-admin`: `ps -a` after the box shows `[init]`, `[dispd]` and the session's processes
    with user names; refused for `guest` by policy.
- **Fude.**
  - Host tests in `consoled` (`TakeInput`, the type-ahead drain with unseen lines dropped) and
    in Fude (the prelude round trip, the fd budget, the remembered statuses).
  - `fude-jobs`:
    - `cat; cat` with Ctrl+D twice.
    - Type-ahead during `sleep`.
    - `{ sleep 1; echo a; } & wait $!; echo $?`.
    - `f & kill %1`.
    - `exec 3>/tmp/f; ccat3` (a new C test program writing to fd 3).
    - A 20-stage pipeline.
    - `wait PID` of a first stage that exits 3.
    - The `always` line.
    - The start with no wait (the time between the session and the prompt, printed by the
      boot).
- **Tools.** Host tests per tool; `fude-tools` runs each.
- **System.**
  - `logind` dialogue tests.
  - A `serve` test: the buffer is zeros after a dispatch.
  - A `sumi-term` test: no byte of a typed line is left in the discipline after `Deliver`,
    erase or kill.
  - `budget` tests for the caps.
  - A `serve` test per flag refused.
  - `login-admin`: the idle timeout at 5 s brings the login prompt back.
  - `fude-jobs`: a start refused for memory prints "not enough memory".
- **Leftovers.** The Doom floor in the Doom boot; the room line's parser tests; patch 7's check
  and boot step.

Every new boot step is checked to fail with its fix taken out, once, by hand, and the report
says so.

## 7. Invariants to add and amend

- **A8** is rewritten: the three locks now reach one step down because the view is the
  system's. "What it does not cover" shrinks to what is left: the asker's environment (minus
  `LD_*`) and working directory still reach the program, by design.
- **A6** gains the three account actions and `processes.list`, and the rule that one account
  change runs at a time.
- **A1**'s open gap shrinks (5.7).
- **A3** is unchanged (no new holder of the identity authority).
- **F1** says that homes are made and removed while the system runs, only through
  `/admin/homes`, kept in `privd`'s view alone. Its `homes_for_root_and_every_person` stays for
  the start.
- **F2**: the home's charge goes to the new uid.
- **N10**: `privd` remains the one service deciding by user and group; `ramfsd`'s admin node
  decides by capability.
- **H1** and **J5**: `READ` on a job and what it allows.
- **J10** extends to `job_list` and `job_usage` taking `READ`.
- A new **J14**: `process_info` tells only about the subtree, the command line is the starter's
  word, CPU time and resident pages are kept exactly.
- **H7** is unchanged and says that `process_info` reads no memory.
- **P2**: the `session` handle, and `fd:N` from 3 up.
- **D9**, **D10** and **D13**: `EndOfInput` makes a new stream, `TakeInput`, type-ahead taken
  back with unseen lines dropped, 64 connections a job.
- **P3**: an `&` list in a Fude of its own.
- **V5**: the Doom boot's floor.
- **T8**: seven patches.
- **M9** and **P11**, the static program's paragraph: `.data.rel.ro` is protected.
- **L7**'s list: the thread-sum hold.
- Trust assumptions:
  - 3 (init's grants) adds `process_list`.
  - A new line: `privd`'s view is as wide as a session's, so a fault in `privd` that opened a
    path would reach what a session reaches.
- Open gaps: R4's lines in A8's paragraph go; the A1 line shrinks; a new line says that
  `process_info`'s command line can be anything the starter wrote, within the rules for a name.

The "As of" line names phase 7.6 and lists the entries changed.

## 8. Security

- **`sudo`.** The asker now chooses the arguments, the environment (without `LD_*`) and the
  directory; never the files, the programs or the libraries. The box names the first program;
  everything it starts comes from the system's view. That is Linux's model, with no custom
  view.
- **`privd` grows.** Its view gains `/svc`, `/tmp`, `/home` and `/dev`, and its grants gain
  `process_list`. It still opens nothing it hands over: the view goes to the program as a view,
  whose opens carry the program's stamp. A fault in `privd` would reach more than before; the
  new trust-assumption line says so.
- **Accounts.**
  - Each change needs `admin` membership, the asker's password and a box naming the change.
  - A grant passes one request of one kind for one name.
  - Changes are serialised.
  - Uids are never reused in a boot, so a new user never inherits a removed user's `/tmp`
    files.
  - A new user's home is made by `ramfsd` on `privd`'s word, not on the new user's.
  - `REMOVE_HOME` checks the owner.
- **`ps`.**
  - A session sees its own processes. The system's list needs the box.
  - The root job never leaves `privd`.
  - A command line is visible to the session that started it and to admins; programs that put
    secrets in arguments expose them there, as on Linux.
- **Password copies.** Fewer: section 5.7.
- **Write flags.** A server that never wrote no longer answers an open for write as if it
  might.
- **Nothing gates on uid 0.** Every new decision is `privd`'s policy, a capability or F1.

## 9. Done when

1. `sudo` gives the root program the system's view; the boot step with a made view prints the
   real program's output.
2. `useradd`, `userdel`, `usermod` work through the box in `login-admin`; a new user logs in to
   their new home; more than 16 groups is refused at build, at load and at `usermod`.
3. `date`, `ls -l`, `uptime` and the status row show local time by the image's rule and the
   user's `TZ`; the image's rule comes from the Mac or `conf/timezone.local`.
4. `ps` and `ps -a` show what 5.4 says.
5. Every Fude, tool and system fix has its host test and boot step.
6. Every boot runs under 80 s; the table of times is recorded.
7. The Doom boot checks its floor; the room line reads right; static TCC programs have
   `.data.rel.ro` in their RELRO run.
8. `docs/invariants.md` is updated, entry by entry, and its "As of" line says 7.6.
9. Three full runs green at the phase's close (the owner's pace rule: one full suite per
   change, three only at stage close).

## 10. Tasks

In the owner's order. Each task is one reviewed change with its tests, merged on its own.
Kernel tasks go to the strongest model.

1. **The `sudo` view.** Deliverable: 5.1; the keep list in `sumi-config`; `privd`'s `ns` in
   both configurations; hole (4); A8 and O1 rewritten. Test: host tests; the two `fude-libs`
   steps, each seen failing without the change.
2. **Accounts.** Split in three if the review asks:
   - (a) The 16-group refusals; `sumi-accounts`' uid choice, group removal and record.
   - (b) `ramfsd`'s `/admin/homes`; `privd`'s three actions and grants; `SESSIONS_OF_UID`.
   - (c) The tools and brush patch 16.

   Test: host tests; the `login-admin` steps (the boot itself is made in task 8; until then the
   steps run at the end of the login boot, and task 8 moves them).
3. **The time zone.** Deliverable: 5.3; `sumi-tz`; `console.conf`; xtask's footer and override;
   `logind`'s `TZ`; `dispd`; `ls`, `uptime`, `date`. Test: the parser against the Mac; boot
   steps.
4. **`ps`.**
   - (a) **Kernel**: `READ` on jobs, `process_info`, CPU time, resident pages, the command
     line; ktests.
   - (b) **The overlay**: 5.11; one toolchain rebuild.
   - (c) **`ps`**, Fude's `session`, `processes.list`, `init`'s grant.
5. **Fude.**
   - (a) Ctrl+D and type-ahead (`consoled` and Fude).
   - (b) fds 3 and up, 64 connections, the uid, the `always` line.
   - (c) `wait PID` (brush patch 17).
   - (d) `&` lists in a Fude of their own.
6. **Tools.** `sumi-args`' number flag; `rm -r`; `SET_TIMES` in `ramfsd` and `touch`; `grep`.
7. **System.** The idle timeout; the wipes; the process cap; the open flags. The `NO_MEMORY`
   arm is already in from 4b; this task adds its boot step.
8. **Test speed.** `login-admin`, `fude-jobs`, `fude-tools`; the three boots over 80 s brought
   under it; the steps of earlier tasks moved to their boots; the times table.
9. **7.8's leftovers.** The Doom floor; the room line.
10. **Patch 7.** 5.10.

Then the phase's close: a whole-branch review, a fix wave, the invariants read once more
against the code, three full runs.

## 11. Risks

1. **The prelude for `&` lists does not round-trip** (arrays with odd keys, functions with
   heredocs, special variables). The host test finds it; the fallback is a task as today, with
   a line, for what cannot be carried. Cost: days.
2. **A widened `privd` view breaks a check that pins it.** `sumi-config`'s tests and the O1
   comment pin today's view; they change in the same task.
3. **CPU-time accounting slows the switch.** One clock read and one add per switch; the clock
   is read there already. If a ktest's switch timing moves, the builder records it.
4. **The resident counter misses a path.** The ktest that compares it with a walk after every
   kind of map and unmap catches what it covers; a path it does not cover gives a wrong number
   in `ps`, not a fault.
5. **The Mac's `/etc/localtime` is version 1 or unreadable.** xtask falls back to `UTC0` with a
   warning; `conf/timezone.local` overrides.
6. **`TakeInput` and the type-ahead drain change `consoled`'s job lifecycle,** which D9, D10
   and D13 describe carefully. The host tests of `Jobs` come first, then the boot.
7. **Three new boots add wall time to a full run.** Moving steps keeps each short; the total
   grows by the new steps only.
8. **`grep` grows past what the image affords.** The size is measured; if it passes 1 MiB,
   `unicode-case` alone is kept and `\w` stays ASCII, written in the follow-ups.
9. **The toolchain rebuild of 4b fails or takes long.** It is one task, early, alone.

## 12. Left to the builder

- Message layouts and ordinals of `MAKE_HOME`, `REMOVE_HOME`, `SESSIONS_OF_UID`, `TakeInput`,
  the `processes.list` reply, and `ProcessInfo`'s field order, within the bounds given.
- Whether `useradd -G` ships or waits for `usermod` (5.2).
- The exact step lists that move between boots, keeping each under 80 s.
- Where `local_zone()` caches the rule in the tools.
- The `ps` column widths.

## 13. Decisions

**The owner's** (2026-12-11), in their words where they were given:

1. **The `sudo` gap first: approach A.** `privd` builds the root program's view itself, from
   the system's real `/sys`, `/svc`, `/dev`, `/tmp` and `/home` (what the standard session view
   holds), ignores the view the caller hands it, and keeps the working directory, like Linux's
   `sudo`. It was explained that a narrowed `only` has no `/svc/privilege`, so A neither
   weakens `only` nor makes `sudo` a way out of it, and that what A drops is handing `sudo` a
   custom view on purpose. The owner: "Absolutely". Approach B (pass the mark and `sys` to
   every child) rejected: it closes (1) only for image programs and leaves (2).
2. **Adding users now.** "No we will add this now. It's prep work for when kura arrives … as
   soon as kura arrives we have a full working system". `useradd`, `userdel` and setting
   groups; by `admin` members through `sudo`'s password box, like changing another user's
   password; new `privd` grants for `ADD_USER`, `REMOVE_USER` and `SET_GROUPS`; a new user's
   home made at once; accounts kept in a form Kura can later store as they are; nothing
   persists until Kura, and the document says so; the 16-group limit refused more clearly.
3. **The time zone.** A POSIX `TZ` rule string; a system-wide default built into the image by
   xtask from the Mac's time zone (a conf override is fine); overridable per user by `TZ`; one
   small parser for the Rust tools; changeable later by an installer. Rejected: a fixed offset
   (wrong half the year) and the full tz database (size, upkeep).
4. **`ps`.** With no arguments the caller's own session's processes with PID, memory, CPU time
   and command with arguments; `ps -a` every process with its user, services too, through a
   narrow `privd` grant with the admin password box, never a root gate. No `top`, no killing
   others' processes yet (later, same grant). Find what the kernel offers and design what must
   be added.
5. **Fude fixes.** Ctrl+D ends only the current input; type-ahead not lost when a command ends;
   `&` gives pids for more than plain pipelines; fds 3 and up passed to programs; more than 15
   programs on one console job; `wait PID` returns that process's own status; no 10 s wait for
   the uid at start; a clearer message when an `always` rule refuses.
6. **Tool fixes.** `head -5`/`tail -8`; `rm -r` continues past its first failure; `touch` sets
   an existing file's time; `grep` beyond ASCII (UTF-8).
7. **System fixes.** A clear message for a start refused for memory; an idle timeout at
   `password:` (60 s, then clear and back to the login prompt); password copies wiped outside
   `accountd` (`serve::Server`'s buffer, `sumi-term`'s cooked line); a session job's process
   cap; servers that ignore `WRITE|CREATE|TRUNCATE` refuse them.
8. **Test speed.** Split the login boot ("the suite's critical path") as the follow-ups
   propose.
9. **7.8's leftovers.** The Doom boot gets a root-frames floor of its own; the room line's "or
   more more".
10. **Static TCC programs' `.data.rel.ro`** goes into the RELRO run: weigh a seventh TCC patch
    against a linker script for `libc.a`, and recommend one.
11. **Out of 7.6.** Mouse in consoles, history store, large-file splits, the 8-bit screen path,
    threading items (phase 13), snapshot sharing (Kura), extending the tools one at a time with
    the owner.
12. **Build shape.** One phase, in the order 1 to 10, built task by task and merged per
    reviewed task, as in 7.7 and 7.8.

Standing rules applied throughout: no root or uid-0 gates; invariants kept in
`docs/invariants.md`; every boot under about 80 s, none over 100 s; host tests and boots as
proofs.

**My rulings, designer's calls** (cost if wrong):

- 76-D1. The session keep list moves to `sumi-config` and both `logind` and `privd` use it.
  *Cost:* a shared module between two services; a change to a session's view changes `sudo`'s
  at once (intended).
- 76-D2. `RunAsRoot` keeps six handles; the `ns` slot is closed unread. *Cost:* one handle sent
  for nothing on every `sudo`; a later protocol version can drop it.
- 76-D3. The working directory is passed as a path, unchecked. *Cost:* a directory that exists
  only in the asker's view gives the program a working directory that resolves to nothing;
  relative paths fail.
- 76-D4. `PROGRAM_ROOTS`' `/sys/` narrows to `/sys/bin/`; `gives_job` maps `/sys/bin/X` to
  `/bin/X`. *Cost:* `sudo /sys/lib/X` is refused even for a library that is also a program
  (none is today but `libc.so`, run as the loader, which nobody needs as root).
- 76-D5. The follow-ups' Task 5 m3 is closed by the `sudo` view, with no change of its own.
  *Cost:* if another privileged starter appears, m3 returns for it.
- 76-D6. Three new actions, `accounts.add`, `accounts.remove` and `accounts.groups`, policy as
  `accounts.change`; the grant generalises to `AccountGrant`. *Cost:* three policy lines to
  keep; three box texts.
- 76-D7. `accountd` picks the uid for uid 0 (at least 1000, one above the highest given or
  loaded, never one removed in this boot); the gid is a new own group of the same number;
  `ADD_USER` answers `UserReply`. *Cost:* uids only grow within a boot; an `ADD_USER` client
  that expected a bare `OK` (only `privd` and tests) changes.
- 76-D8. An explicit uid below 1000 or 65534 is refused. *Cost:* no system account can be added
  at run time.
- 76-D9. `privd` runs one account change at a time; `userdel` refuses a logged-in user (new
  `SESSIONS_OF_UID`), always removes the home, and removes the user's own group when unused.
  *Cost:* no way to keep a removed user's home (until Kura's backups); a second admin waits;
  one more request in the sessions protocol.
- 76-D10. `ramfsd` publishes `/admin/homes` (`MAKE_HOME`, `REMOVE_HOME`), kept in `privd`'s
  view alone; `Fs::remove_tree` without recursion. *Cost:* one more admin node and protocol;
  `ramfsd` gains a second way to remove a tree.
- 76-D11. A new user has no password until `passwd NAME`. *Cost:* two boxes to add a usable
  user.
- 76-D12. The tools are `useradd`, `userdel`, `usermod -G`/`-aG`; no `groupadd`, `groupdel`, or
  changes of name, shell or full name. *Cost:* a new group needs an image rebuild.
- 76-D13. Kura's form is today's three texts, rendered after each change and kept in memory; no
  new format; the next uid is derived. *Cost:* Kura's design must add a high-water mark if
  removed uids must stay retired across reboots once files persist.
- 76-D14. More than 16 groups is refused by xtask, by `load` and by `usermod`'s message;
  `groups_of` stops truncating. *Cost:* an owner's `conf/accounts.local` with a user in 17
  groups stops building, with a message.
- 76-D15. brush patch 16: Fude's `users` asks `/svc/accounts`, falling back to the files.
  *Cost:* one more brush patch; a lookup per `~name` expansion.
- 76-D16. `timezone` in `console.conf` holds the POSIX rule; `host` is filled by xtask from the
  Mac's TZif footer, `conf/timezone.local` overrides; the old `UTC±HH:MM` is refused; test
  images use a fixed rule. *Cost:* an image built on another machine carries that machine's
  zone; an old `console.conf` stops parsing, with a message.
- 76-D17. A `no_std` crate `sumi-tz`, checked against the Mac's C library. *Cost:* one more
  crate; its test binary runs alone.
- 76-D18. `logind` sets `TZ` in every session; tools read `TZ`, then `console.conf`, then UTC.
  *Cost:* a session started before an installer changes the zone keeps the old `TZ` until the
  next login.
- 76-D19. A new `date` tool, print only. *Cost:* none known.
- 76-D20. `READ` on a job means list and describe; the four calls take it; `JOB_RIGHTS` and
  `APP_JOB_RIGHTS` gain it. *Cost:* an ABI change in a right's meaning; any code that built a
  job's rights by hand without `READ` loses `job_list` (the builder greps for them).
- 76-D21. `process_info`, syscall 78. *Cost:* one more call and struct to keep stable.
- 76-D22. CPU time counted per thread at each switch, summed per process. *Cost:* a clock read
  and an add per switch; one more bounded hold in L7's list.
- 76-D23. A resident-page counter in `AddressSpace`, checked against a walk by a ktest. *Cost:*
  every PTE path must update it; a missed one gives a wrong MEM.
- 76-D24. `SpawnArgs` gains a command line of at most 256 bytes, checked like a name, charged,
  the starter's word. *Cost:* every spawn caller changes; 256 bytes of kernel heap per process
  at most.
- 76-D25. Fude gives each program a `READ` handle `session`, and `std` passes it on. *Cost:*
  one more handle per start; a program can list its own session (as on Linux).
- 76-D26. `ps -a` is `privd`'s `processes.list`, a snapshot from a `READ`-only root job handle
  granted by `init` (`process_list`), never the handle. *Cost:* `privd` gains a grant and a
  reply format; a snapshot is stale at once (as `ps` is anywhere).
- 76-D27. One `std` overlay task (4b) carries every overlay change of the phase. *Cost:* two
  items land before their own tasks.
- 76-D28. At Ctrl+D `consoled` makes a new stdin stream; Fude asks for it with `TakeInput`
  before each launch that reads the terminal. *Cost:* one round trip per such launch; one more
  request on job connections.
- 76-D29. `consoled` drains a run's leftover input back into its type-ahead queue at the run's
  end, dropping unseen lines. *Cost:* `consoled` keeps a read end per run and a queue of line
  marks.
- 76-D30. Every `&` list that is not a plain pipeline runs in a Fude of its own with a prelude
  of shell text, when the job-control hook is installed. *Cost:* a process and a start per such
  list; days of work; state that text cannot carry falls back to a task.
- 76-D31. Open fds from 3 up are passed as `fd:N`/`fd:N:file`, at most 32; `sumi-posix` takes
  them. *Cost:* handles per start grow with open fds; a 33rd refuses the start.
- 76-D32. `CONNS_PER_JOB` 64. *Cost:* up to four times the channels in `consoled`'s kernel
  bytes.
- 76-D33. brush patch 17: `wait PID` waits for the process, statuses of the last 64 ended
  processes remembered. *Cost:* a brush patch; 64 remembered entries.
- 76-D34. Fude's uid from its own stamp; `UID` and `EUID` not exported. *Cost:* a program that
  read `UID` from the environment no longer finds it (none in the tree does; the builder
  greps).
- 76-D35. The `always` refusal's new line; status 126 kept. *Cost:* none known.
- 76-D36. `NO_MEMORY` reads "not enough memory". *Cost:* none known.
- 76-D37. Numbered waits; the timeout returns to the login prompt with the screen cleared.
  *Cost:* the dialogue's state machine grows by one input.
- 76-D38. `serve::Server` zeroes its buffer after each dispatch; the discipline's line is
  preallocated and zeroed; `consoled` zeroes delivered bytes. *Cost:* one `memset` per message
  in every server.
- 76-D39. Session caps `processes: 128`, `threads: 512`, raised if under four times the
  measured peaks. *Cost:* a session that legitimately needs more is refused, with "not enough
  memory".
- 76-D40. `Handler::open_flags`; `Server` refuses unhonoured write flags (`ACCESS_DENIED`) and
  unknown bits (`INVALID`). *Cost:* every server must declare its flags; one that forgets
  refuses writes it used to take.
- 76-D41. `sumi-args` gains a number flag per spec. *Cost:* none known.
- 76-D42. `rm -r` reports each failure and goes on, exit 1. *Cost:* none known.
- 76-D43. `SET_TIMES` (`0x18`) with Linux's rules; atime not kept. *Cost:* one more file
  request.
- 76-D44. The login boot is split as decided even though it is no longer the critical path; two
  more boots; the three over 80 s brought under it. *Cost:* three more boots in every full run.
- 76-D45. `grep` with `unicode-perl` and `unicode-case`. *Cost:* a larger `grep` (measured);
  `\p{…}` still refused.
- 76-D46. The Doom boot's floor is 91 000. *Cost:* a drift of up to 668 frames goes unseen.
- 76-D47. `Room` writes `at least N KiB`. *Cost:* the parser reads two forms.
- 76-D48. TCC patch 7 sends `.data.rel.ro*` into the RELRO run (recommended over a script for
  `libc.a`). *Cost:* seven patches to carry at every update of TCC.
- 76-D49. kibi's leftovers stay out of scope. *Cost:* they stay open.
- 76-D50. The idle timeout is a `logind` argument, 5 s in the test configuration. *Cost:* the
  shipped 60 s is shown by host tests only.
