# Shutdown: `sudo shutdown`, power-off and reboot (design)

**Integration update, 15 December 2026.** Section 14 records the implementation
on the Kura Stage 4 desktop branch and supersedes the earlier single-stage
assumptions. Wire numbers in this document reflect the merged protocol.

Written 2026-12-14, on main at 5cb8391 (phase 10 stage 3 merged). A small phase of its own, built
before Kura stage 4. The owner settled the shape in conversation (section 3, **[decided]**); the
rest is mine, marked **[ruling]** with what it costs if it is wrong (section 12), or
**[builder]** where the plan or the implementer decides. Three rulings change what gets built
more than the others and are put to the owner first (section 12, "For the owner"). Nothing
here was built or run; claims about the code were read on main at 5cb8391.

**After the builder check** (2026-12-14, a fresh reader against 5cb8391). It raised seven points.
The code answered or I settled all seven, and none is left for the owner. Each is written into
its section, marked "(builder check)":
- the shutdown boot could not tell the last commit from the 5 s timer (§10);
- the FADT's power ports were claimable by `devd` (§7.1, O1);
- a supervisor's `stop_wait` default (§6.4.1);
- the base branch (§6.4);
- `Server::adopt_node` does not fit (§6.1);
- which time zone `HH:MM` uses (§5.1);
- the true worst-case bound (§6.4.1, O5).

## 1. Why

- **Writes are lost at every stop.** Since stage 3, `kurafsd` serves `/home`, `/etc` and `/var`
  from the Kura pool on `/dev/blk0` and commits every 5 s. Closing QEMU, the only way to stop
  Sumi today, loses whatever changed since the last commit. The Kura spec (§5.3) promises that
  "a clean shutdown" is committed before it says done; nothing can do one yet.
- **Nothing stops cleanly.** The kernel leaves QEMU only through `isa-debug-exit` in tests
  (`kernel/src/qemu.rs`) and restarts only from the panic page (`reset::restart`). Services are
  stopped only by killing their job (services spec §2, non-goals: "Reboot and power-off" and
  "Graceful service shutdown" were postponed). This phase does both.
- **Success:** `sudo shutdown now` after an unsynced write, then a boot on the same disk, finds
  the write. The machine turns off by itself, in QEMU and on hardware with ACPI.

## 2. Goals, non-goals, anti-goals

**Goals**

1. `sudo shutdown [-r | -h | -P] [now | +M | HH:MM] [message]`, `sudo shutdown -c [message]`,
   `sudo poweroff`, `sudo reboot`, as on Linux. **[decided]**
2. A countdown and the message on every console while a shutdown is pending; a line when it is
   cancelled and when it begins. **[decided]**
3. `init` stops its children politely, in reverse start order, each with a deadline and then
   killed; `kurafsd` commits a last time and says the pool closed clean. **[decided]**
4. The kernel powers off through ACPI S5 and restarts through the panic page's restart. Only
   `init` holds the kernel's power authority. **[decided]**
5. Without `sudo`, `shutdown` cannot reach the power node and says `shutdown: run it with sudo`.
   **[decided]**

**Non-goals (v1)**

- `-k` (warn only), a real halt that does not power off (`-h` powers off), `/etc/nologin` (no
  new logins near the end), `--show`. **[decided]**
- **User programs get no polite stop.** A session's programs (kibi with an unsaved buffer) are
  killed with their session; Sumi has no signal for them yet. Only `init`'s tree of services
  gets the stop message (section 6). **[ruling]** A later phase can pass the stop down through
  `logind` and the consoles' jobs.
- **No AML interpreter.** S5 is entered by writing the sleep type the DSDT's `\_S5` package
  names; `\_PTS` and `\_GTS` are not run (section 7.3). Machines that need them may not turn off;
  the kernel then halts and says so.
- **Suspend (S3), hibernate, a power button.** A power-button press is an ACPI event (an SCI);
  Sumi takes no SCI. The desktop's Shut down (phase 8) will use the same power node.
- **Polite restarts.** `devctl restart` and a supervisor's escalation keep killing at once.
  Only a shutdown sends the stop message.

**Anti-goals** (a failure even if it worked)

- Any check of uid 0, anywhere (owner rule; xtask's `no_uid_gates`). Authority is a node in a
  view, and the kernel's is a handle.
- A shutdown that says it is done before the pool is committed.
- A shutdown that can hang: every wait has a deadline, and the worst case is bounded
  (section 6.4).
- Text a root program sends reaching every terminal as escape sequences (section 5.3).

## 3. What the owner decided

- The command is `sudo shutdown`, through `sudo` as on Unix. `shutdown` is an ordinary root
  program started by `privd`'s existing `run-as-root` grant and admin box. No new policy line.
- No uid-0 gate. `init` serves a small power node that only the views `privd` makes for the
  programs it runs as root keep. Without `sudo`, `shutdown` cannot reach it.
- Linux syntax; plain `shutdown` powers off in 1 minute; `poweroff` and `reboot` as short names;
  `HH:MM` in the time zone of `/etc/console.conf`.
- Order: `init` stops its children in reverse start order (sessions and `logind`, `privd`,
  `ramfsd`, `accountd`, then `kurafsd`, which makes a final commit and logs that the pool
  closed clean), each with a polite stop and a short deadline, then killed; drivers last. Then
  the kernel powers off by ACPI S5. Reboot reuses `reset::restart`.
- Only `init` holds the kernel capability to power off and reset.
- Tests: a two-boot test on one Kura disk (boot 1 writes a file without `sync` and runs
  `sudo shutdown now`; boot 2 finds it); a countdown cancelled by `shutdown -c`; `shutdown`
  without `sudo` refused.

The owner's list puts `logind` before `privd`. The configuration starts `logind` first, so
strict reverse order stops `privd` first. Neither depends on the other at a stop; this design
follows "reverse start order" and notes the difference. **[ruling]**

## 4. Approaches

Three choices were open. Each is weighed against what Zircon, Linux, seL4 and Genode do.

### 4.1 How a service is asked to stop

| | Approach | Trade-off |
|---|---|---|
| **A** | **A `lifecycle` channel** (Fuchsia's `fuchsia.process.lifecycle`, handed as the start handle `PA_LIFECYCLE`). Every supervised child gets a start handle `lifecycle`; its supervisor writes one `STOP` message on it and waits for the child to exit, up to the child's deadline, then kills its job. | Explicit, a capability like everything else, no kernel change, works at every depth (a supervisor passes the stop to its own children). Each service's loop must watch one more handle; one that does not is killed at its deadline. |
| B | **A kernel "please stop" signal** on processes (Linux's SIGTERM), raised by a holder of `MANAGE` and waited on by the process on its own handle. | Reaches every process, user programs too, with no start handle. A new kind of process state in the kernel, for a policy matter; Zircon left exactly this out of its kernel. |
| C | **Only `kurafsd` is asked** (its existing `SYNC` on the storage node), then every job is killed as today. | Least work, and enough for the data. Not what the owner asked ("each with a polite stop"), and the next service with state needs it again. |

**Pick: A.** **[ruling]** It is what the owner asked for, it adds no kernel state, and B's
advantage (user programs) is a non-goal for v1. Linux's systemd does the same in spirit
(SIGTERM, `TimeoutStopSec`, then SIGKILL, in reverse dependency order); Genode simply removes
the child; seL4 has no opinion. Only a shutdown sends `STOP` (non-goals).

### 4.2 Where a pending shutdown lives

| | Approach | Trade-off |
|---|---|---|
| **A** | **In `init`.** The tool sends `Schedule { action, delay_s, message }` and exits; `init` keeps the pending shutdown and its timer; `shutdown -c` sends `Cancel`. | One holder; survives the tool and the session that ran it; `shutdown -c` from any console finds it; `init` already runs timers. `init` learns a little protocol. |
| B | **In the tool.** `shutdown +5` sleeps and then asks `init` for "now". | `init` stays small; but the countdown dies with the session (log out and it is gone), and `-c` must find and kill another session's process. |
| C | **In `privd`.** | `privd` would gain a timer and a notice path it has nothing to do with; it is also stopped before the end. |

**Pick: A.** **[ruling]** Linux keeps it in the init system too (systemd-logind's scheduled
shutdown). `init` keeps only a monotonic deadline: the tool turns `HH:MM` into seconds, so `init`
needs no wall clock or time zone.

### 4.3 How the countdown and the message reach every console

| | Approach | Trade-off |
|---|---|---|
| **A** | **`dispd` shows both**: the countdown live in the status row of every screen, and the message as a broadcast line it passes to each console's terminal (Linux's `wall`) when the shutdown is scheduled, at 10, 5 and 1 minute left, when it is cancelled and when it begins. `init` tells `dispd` through a node only `init`'s view reaches. | Every screen at once; the countdown always visible whatever runs in front; one sender. Two small additions, in `dispd` and `consoled`. A broadcast line lands in the middle of a full-screen program's output, as `wall` does on Linux. |
| B | Broadcast lines only. | Simpler; the countdown is seen only at the reminder lines. |
| C | Status row only. | Never disturbs a program; the message does not fit the row. |

**Pick: A.** **[ruling]** The owner asked for the message and the countdown on every console;
the row has a clock already, and the message needs a terminal line.

## 5. The command

### 5.1 Syntax and behaviour

`shutdown`, `poweroff` and `reboot` are `std` tools in `user-std/tools` (binaries in `/sys/bin`,
the system image), with `sumi-args` specs, `--help` and completion files like the other tools.
**[ruling]**

```
shutdown [-P | -h | -r] [TIME] [MESSAGE…]
shutdown -c [MESSAGE…]
poweroff
reboot
```

- `-P` and `-h` power off (the default); `-r` reboots. `-c` cancels the pending shutdown and
  takes no time. `-k` and any other flag: `shutdown: -k is not supported` (a usage error, exit 2).
- `TIME`: `now` (0 s), `+M` (M minutes, 0 ≤ M ≤ 10 080, a week), or `HH:MM` (24-hour, local time
  by the `timezone` rule of `/etc/console.conf`, parsed with `sumi-tz`; the next such time, so a
  time already past today is tomorrow, as on Linux). No `TIME`: `+1`. **[decided]** The tool
  reads `/etc/console.conf` itself and ignores `TZ`: `privd` passes the asker's `TZ` to a root
  program and the tools put `TZ` first (`tools::system`), but the owner named `console.conf`, and
  `dispd`'s broadcast uses it too, so the tool's line and the screens agree. (builder check)
  **[ruling]** With no `TIME`, a first word that is not a time is `shutdown: invalid time:
  WORD` (exit 2), as on Linux; a message needs a time before it. **[ruling]**
- `MESSAGE…`: the remaining words joined by single spaces.
- `poweroff` is `shutdown -P now`, `reboot` is `shutdown -r now`; they take no operand.
  **[decided]**
- What it prints:
  - scheduled with a delay: `Power-off scheduled for Sun 14 Dec 14:05 CET; shutdown -c cancels
    it.` (`Reboot scheduled …` for `-r`), in the time format `date` uses;
  - `now`: nothing (the console is about to go away);
  - `-c`: nothing, as on Linux; with nothing pending: `shutdown: no shutdown is pending`, exit 1;
  - too late (the stop has begun): `shutdown: the system is already going down`, exit 1.
- A new schedule replaces a pending one (Linux), with a new broadcast.
- Exit codes: 0 done; 1 refused (no power node, nothing pending, too late); 2 a bad command line;
  3 something failed (and always on the Mac: `tools::only_on_sumi`).

### 5.2 Reaching the power node, and "run it with sudo"

The tool opens `/admin/power` in its own view (`ns::open`, deadline 5 s). A session's view does
not keep it (section 5.4), so without `sudo` the open fails with `NOT_FOUND`; the tool prints
`shutdown: run it with sudo` and exits 1. It checks the command line first (a bad one is exit 2
either way). No box appears: the tool never asks `privd` itself. **[decided]**

### 5.3 The power protocol (`sumi_proto::power`) **[ruling]**

On a connection opened at `/admin/power` (served by `init`, section 6.1):

- `SCHEDULE` (`0x1900`): `Schedule { action: u8 (1 power off, 2 reboot), delay_s: u32, message:
  &str }`. Answered `OK`; `BUSY` once the stop has begun; `INVALID` for a bad action, a delay
  over a week, or a message over `MESSAGE_MAX` (200 bytes) or not UTF-8.
- `CANCEL` (`0x1901`): `Cancel { message: &str }`. Answered `OK`, `NOT_FOUND` (nothing pending)
  or `BUSY` (the stop has begun).

`init` cleans a message before it keeps it: every control character (U+0000–U+001F, U+007F,
U+0080–U+009F) becomes `?`, and runs of whitespace become one space
(`sumi_power::clean_message`, host tested). So no root program can send an escape sequence to
every terminal. **[ruling]**

`init` logs every request with its stamp: `power off in 300 s asked by pid {p} (uid {u})`,
`reboot in 0 s asked by …`, `power off cancelled by pid {p} (uid {u})`. The uid is logged, never
checked.

### 5.4 Who can reach `/admin/power`

- `init` binds `/admin/power` in the system view through its own scope (`admin_client`) before
  it starts any child. **[ruling]**
- `privd`'s `ns` line keeps `/admin/power`. The view `privd` derives for each root program
  (`Shared::root_view`) keeps the session list `sumi_config::session_view::KEEP` **plus**
  `session_view::ROOT_EXTRA = ["/admin/power"]`. **[decided]** (the list is my **[ruling]**)
- No other view keeps it: `logind`'s does not (so no session's does), and `sumi-config`'s check
  refuses an `ns` keep at or inside `/admin/power` by any node but `privd`
  (`POWER_NODE_HOLDER = "privd"`), and a keep of `/admin` or `/` that would hold it.
  **[ruling]**
- A root program's children inherit its view, so `sudo fude` then `shutdown` works, as
  `sudo -s` then `shutdown` does on Linux.

## 6. `init`: the schedule and the stop

### 6.1 The power node

`init` serves `/admin/power` from the loop it already runs: a channel pair whose client end is
bound in `nsd` (`ns::bind`) and whose server end `init`'s `/boot` `Server` serves as a second
root node connection. `Server::adopt_node` does not fit: it adopts only an end sent on a
connection the server already accepted (`serve.rs`, else `PeerClosed`), and a second `Server`
on the same port would reuse `KEY_BASE`'s keys. So `sumi-rt`'s `Server` gains
`add_node(end) -> Result<u64, Error>`: a node connection with no parent, trusted as the mount
connection is (only `nsd` holds its client end). The handler routes by connection: `/boot`'s
tree, or the power protocol. Each request on an opened power connection carries the kernel's
stamp of its sender, which `init` logs. (builder check) **[ruling]**

The schedule's state and every decision about it live in a host-tested `no_std` crate,
`crates/sumi-power` **[ruling]**:

- `Schedule::schedule(action, delay_s, message, now) -> Result<Notice, Refused>`,
  `cancel(message, now)`, `tick(now) -> Option<Due>` (the next reminder or the stop),
  `next_deadline()`, `stopping()`.
- The reminders: when scheduled, then at 10, 5 and 1 minute left (only those still ahead), and
  when the stop begins.
- `clean_message` (section 5.3), and the wire encodings of section 5.3 and of the notices
  (section 6.3).

`init` arms one timer at `next_deadline()` and, when it fires, sends the due notice or begins
the stop.

### 6.2 The lifecycle channel and `STOP` **[ruling]**

- `sumi_rt::supervise::start_child` makes a channel per instance and gives the child its end as
  the start handle `lifecycle`; the supervisor keeps the other end in `Running`. Every child of
  every supervisor gets one (`init`, `supervisor`, `devd`).
- The message (`sumi_proto::lifecycle`): `STOP` (`0x1910`), `Stop { reason: u8 }` (1 power off,
  2 reboot). No reply: exiting is the answer.
- A child that gets `STOP` does what it must (section 6.5) and exits with 0. One that ignores it
  is killed at its deadline. A peer-closed `lifecycle` means nothing (when a supervisor ends,
  its job's end kills the child anyway).
- `sumi_rt::lifecycle` gives every program the same three calls: take the handle, watch it on a
  port under a key, and read a `STOP` from it. `std` programs take it with
  `startup::take("lifecycle")`.

### 6.3 Notices to `dispd`

`init` tells `dispd` on `/admin/display/notice` (published by `dispd`; only `init`'s view
reaches it, section 8). It opens the node in its own view for each notice and closes it after,
so a restarted `dispd` is no problem. Each send has a 1 s deadline; a failure is logged
(`notice not shown: {why}`) and never delays the schedule. **[ruling]**

`NOTICE` (`0x0860`, `sumi_proto::screen`): `Notice { kind: u8 (1 scheduled, 2 reminder,
3 cancelled, 4 going down), action: u8, deadline_ns: u64 (monotonic), message: &str }`.

### 6.4 The stop

When the deadline comes (at once for `now`):

1. `init` logs `power off: stopping the system` (`reboot: …`), marks the schedule stopping
   (later `SCHEDULE`s and `CANCEL`s are `BUSY`), and sends the notice "going down".
2. It stops its direct children **in reverse configuration order** (shipped, once the
   `kurafsd-quiet` branch has removed the demo `apps` subtree (not merged at 5cb8391; the build
   starts after it merges, or rebases onto it; if `apps` is still there it is stopped first like
   any supervisor, and its demo programs are killed at their deadlines; builder check): `consoles`, `privd`, `logind`,
   `ramfsd`, `accountd`, `kurafsd`, `sysfsd`, `logscreen`, `dispd`, `devd`). **[decided]** For
   each running child: write `STOP`, wait for its exit up to its `stop_wait` (6.4.1), and kill
   its job if it has not exited. A child waiting for a restart is not restarted; nothing is
   restarted from here on (`Supervisor::stop_all` in `sumi-supervise`, host tested). While it
   waits, `init` keeps serving `/boot` (as `serve_until` does for a start) and answers the power
   node `BUSY`.
3. It logs each: `stopped {name} ({how}) in {ms} ms`, or `{name} did not stop within {s} s;
   killed`.
4. `nsd` is not stopped: the views end with the machine.
5. `init` logs `powering off` (`restarting`) and calls `system_power` (section 7). If the call
   returns, `init` logs `power off failed: {error}; the system is stopped` and waits forever.

**6.4.1 Deadlines.** Config key `stop_wait = N` (seconds, 1–120), on any node. **[ruling]**
- **Default:** 2 s for a service; for a supervisor, one more than the sum of its children's
  (worked out by `sumi-config`, so the test configurations need no new lines). A supervisor's
  written `stop_wait` must be at least that, which `Config::check` refuses otherwise.
  (builder check)
- **`devd`** is a service whose children live in `drivers.conf`, which `Config::check` cannot
  see. Its `stop_wait` is written (7: three drivers of 2, and 1), and a host test over the
  shipped `services.conf` and `drivers.conf` checks that it covers the drivers'. (builder check)
  *Since KuraFS 6K-1a:* 13, the most `devd` runs: ARM's six drivers including the export disk's and
  the virtio GPU's (6 × 2 + 1); the host test reads both architectures' `drivers.conf`, with and
  without `gpu.conf`.
- **Shipped:** `kurafsd` 20 (a last commit of up to 8 MiB on QEMU's slow TCG disk); `consoles`
  11 by default; `devd` 7 (13 since KuraFS 6K-1a, 14 since phase 11 milestone 4).
- **The worst case** of a whole stop is the sum of the direct children's `stop_wait`s, plus up
  to 2 s per child that had to be killed (`supervise::stop` waits 1 s for the killed child and
  `after_exit` up to 1 s for its job to drain), plus the 1 s of the "going down" notice. Shipped:
  52 s of waits, about 75 s in all (since KuraFS 6K-1a, with `devd` at 13: 58 s of waits,
  about 81 s in all, still under the 90 s bound). It is reached only if every service ignores `STOP`; in
  practice each answers in milliseconds and `kurafsd` in the time of one commit. (builder check)

### 6.5 What each service does on `STOP`

| Service | On `STOP` |
|---|---|
| `supervisor` (`consoles`) | Stops its children in reverse order the same way (`Children::stop_all`), then exits 0. |
| `consoled` (consoles, log screen) | Exits 0. |
| `privd` | Answers every request it holds `UNAVAILABLE`, closes any box, exits 0. |
| `logind` | Ends every session (kills each session's job), exits 0. |
| `ramfsd`, `sysfsd`, `accountd` | Exit 0 (`accountd` already saves each change before it answers). |
| `kurafsd` | Stops reading requests, makes a last commit if anything changed (with the disk `FLUSH` every commit makes), logs `pool closed clean at commit {n}`, exits 0. If the commit fails: `closing the pool failed: {error}`, exit 5 (the pool opens at its last good commit next time). With a pool in RAM: `pool in RAM dropped`, exit 0. |
| `dispd` | Exits 0. The framebuffer keeps its last picture. |
| `devd` | Stops its drivers in reverse `drivers.conf` order (each gets `STOP`: `virtio-blk` finishes the requests it holds, the others exit at once), exits 0. |

Programs of the test configurations (`checker`, `verifytest`) need not handle `STOP`; they are
killed at their deadline.

## 7. The kernel

### 7.1 The power authority **[decided]** (its shape is my **[ruling]**)

- A new kernel authority, `PowerAuthority`, made once at boot beside the others
  (`object/authority.rs`), and a new right `rights::POWER` (`1 << 14`; `rights::ALL` grows to
  `(1 << 15) - 1`). Init's bootstrap gains `power_authority` with
  `POWER_AUTHORITY_RIGHTS = POWER` alone: no `DUPLICATE`, no `TRANSFER`, so `init` cannot pass
  it on even by mistake.
- `sumi-config` has no grant for it, so no configuration can hand it out.
- **The ports behind it are the kernel's.** Today `ioport.rs`'s `RESERVED` keeps only the PICs,
  the PIT, debug-exit, COM1 and PCI configuration, so `devd` (the hardware authority) could
  claim `PM1a_CNT` (`0x604` on q35) or `SMI_CMD` (`0xB2`) and power off. At boot, after the FADT
  is read, the kernel adds `PM1a_CNT_BLK` and `PM1b_CNT_BLK` (2 ports each), `SMI_CMD` (1) and an
  I/O-space reset register (1) to the reserved set, so no I/O port object can cover them.
  What stays reachable by hardware is written into O1 as a trust assumption: the 8042's reset
  line (port `0x64`, which the keyboard driver needs) and PCI configuration writes through the
  kernel's checks. (builder check) **[ruling]**
- Zircon does the same with `zx_system_powerctl` and its root resource; Linux gates `reboot(2)`
  on `CAP_SYS_BOOT`; seL4 and Genode leave power to a user-level driver holding the I/O ports.

### 7.2 `system_power`

`SYS_SYSTEM_POWER = 79`: `system_power(handle, op)`, `op` `POWER_OFF = 1` or `RESTART = 2`.

- `WrongType` unless `handle` names the power authority, `AccessDenied` without `POWER`,
  `Invalid` for another `op`. Otherwise it does not return.
- It logs `power  powering off` or `power  restarting` (serial and the log ring), disables
  interrupts, stops every other core (`smp::stop_other_cores`, as a panic does), then:
  - `POWER_OFF`: `acpi::power_off()` (7.3). If the machine still runs 1 s later:
    `power  power off did not take; halted`, and the core halts for good.
  - `RESTART`: `reset::restart()`, whose lines say `power` instead of `panic` when called from
    here (`power  restarting through acpi reset register`).

### 7.3 ACPI S5 **[ruling]**

At boot, after the reset register (`acpi::init`), the kernel reads what S5 needs and keeps it,
as it keeps the reset register:

- From the FADT (`sumi-acpi`, host tested): `PM1a_CNT_BLK` and `PM1b_CNT_BLK` (the 64-bit `X_`
  fields when the table has them and they are non-zero, else the 32-bit ones; I/O space only),
  `SMI_CMD` and `ACPI_ENABLE`, and the DSDT's address (`X_DSDT`, else `DSDT`).
- From the DSDT: the `\_S5_` package's first two values, `SLP_TYPa` and `SLP_TYPb`, found by the
  usual scan for the name `_S5_` followed by a package (`NameOp`, an optional root or parent
  prefix, `PackageOp`, its length, its count, then `ZeroOp`, `OneOp` or `BytePrefix n` per
  value). A small parser in `sumi-acpi`, fuzzed on the host with truncated and junk tables.
- It logs `acpi  power off: pm1a port {p:#x}, s5 type {a}` or `acpi  no S5 sleep type: power
  off will halt`.

`acpi::power_off()`: if `SCI_EN` (bit 0 of `PM1a_CNT`) is clear and `SMI_CMD` and `ACPI_ENABLE`
are non-zero, it writes `ACPI_ENABLE` to `SMI_CMD` and waits up to 1 s for `SCI_EN`; then it
writes `SLP_TYPa << 10 | SLP_EN (1 << 13)` to `PM1a_CNT` (and `SLP_TYPb`'s to `PM1b_CNT` if it
exists). On QEMU q35 that is port `0x604`, type 0, and QEMU exits with status 0. A ktest checks
the values found on q35 (`acpi_s5_found`).

## 8. Configuration

- `user/conf/services.conf`, and the test configurations that carry the same services
  (`login.conf`, `kura.conf`, `services.conf` of testconf): `privd`'s `ns` gains `/admin/power`;
  `dispd`'s `publish` gains `notice:/admin/display/notice`; `kurafsd` gets `stop_wait = 20`
  and `devd` `stop_wait = 7` (13 since KuraFS 6K-1a, 14 since phase 11 milestone 4) (supervisors' are worked out). **[ruling]**
- `sumi-config` (host tested):
  - `stop_wait` parsed and range-checked; a supervisor's worked out, or checked to cover its
    children's; `devd`'s against the shipped `drivers.conf` by a host test;
  - `/admin/power` is `init`'s: no node publishes at or inside it; only `privd` keeps it;
  - `/admin/display/notice`: no view keeps it (only `init`'s reaches it, as with
    `/admin/kurafs-storage` today);
  - `session_view::KEEP` does not hold `/admin/power`; `ROOT_EXTRA` does.
- `docs/hierarchy.md` gains `/admin/power` (served by `init`, kept by `privd` and root programs)
  and `/admin/display/notice` (`dispd`'s, reached from `init`'s view only).

## 9. `dispd` and the consoles

- `dispd` serves `notice:/admin/display/notice`: it takes `NOTICE`s and keeps the pending one.
- **Status row.** While one is pending, the right part reads `⏻ off 14:05 · 4:32` (`↻ reboot
  14:05 · 4:32` for a reboot): the local time of the deadline and the time left, `m:ss` under an
  hour and `h:mm` above, in `STATUS_WARN` in the last minute. The row is redrawn every second
  only while a countdown shows. The clock stays. **[ruling]** The exact layout is **[builder]**.
- **Broadcast lines.** For each notice `dispd` sends one text to each console screen (1–5) as a
  new screen message `BROADCAST` (`0x0861`, `Broadcast { text }`); `consoled` writes it into its
  terminal on a fresh line, as output, with a blank line before and after. The texts (made by
  `dispd`, host tested):
  - scheduled or reminder: `Broadcast message (Sun 14 Dec 14:00 CET): The system will power off
    at 14:05 CET (in 5 minutes). {message}`;
  - cancelled: `Broadcast message (…): The system power-off has been cancelled. {message}`;
  - going down: `Broadcast message (…): The system is powering off now. {message}`.

  (`reboot` and `rebooting` for a reboot; the message only when there is one.)
- **Going down** also brings the log screen (12) to the front, so the stop's lines, `kurafsd`'s
  `pool closed clean` among them, are on the screen when the machine turns off. **[ruling]**
- `dispd` logs `notice: {kind} {action} at {hh:mm}, to {n} screens`; `consoled` logs
  `console {n}: broadcast shown`. The boots check these; terminals' contents are not logged.

## 10. Tests

**Host**

- `sumi-acpi`: the FADT's PM1 blocks (32-bit and `X_` forms, a short FADT), `SMI_CMD`; `_S5_`
  found in synthetic AML with each value encoding and with root and parent prefixes; not found;
  truncated and random tables never panic.
- `sumi-power`: schedule, replace, cancel, reminders at 10/5/1 minutes only when ahead, `tick`
  order, `BUSY` once stopping, message limits and `clean_message`.
- `sumi-supervise`: `stop_all` stops in reverse order, cancels pending restarts and restarts
  nothing after; an exit during the stop is not a crash.
- `sumi-config`: the checks of section 8.
- `tools`: the command line (`now`, `+M`, `HH:MM` across midnight and across a DST change, a
  message without a time refused, `-c` with a message, `-k` refused, `poweroff` and `reboot`
  with an operand refused).
- `dispd`: the status row's countdown text and the broadcast texts.

**Kernel (ktest)**

- `acpi_s5_found`: on q35, `pm1a` port `0x604`, S5 type 0.
- `system_power_refuses`: a wrong handle type, a handle without `POWER`, an unknown `op`.
- `power_authority_only_in_init_bootstrap`: the bootstrap holds it with exactly `POWER`.

**Boots** (new entries in xtask's table; the `kura` boot's power cut stays)

- `shutdown` (two boots on one Kura disk, by `login-persist`'s mechanism): boot 1 logs
  `shelltest` in, runs `echo kept > ~/sd` (no `sync`), then at once `sudo shutdown now` (box,
  password). It expects, in order: `privd` granted, `init  power off: stopping the system`,
  `init  stopped consoles`, …, `kurafsd  pool closed clean at commit`, `init  stopped kurafsd`,
  …, `init  stopped devd`, `power  powering off`, and QEMU ending by itself with status 0 within
  90 s of the stop (a new script step, `Ends`; the bound of §6.4.1). Boot 2 logs in and finds
  `cat ~/sd` → `kept`; then `kura::check_image` is clean.
  - **Holding off the timer** (builder check): `kurafsd` commits any change 5 s old, and typing
    the password into the box alone takes longer, so the file would reach the disk without the
    stop. So `kurafsd` gets a test argument, `commit_interval_s N` (as `exit_after_commit` in the
    `kura` boot; it replaces `COMMIT_INTERVAL_NS`). The shutdown boots' image is the login image
    with `args = commit_interval_s 3600` on `kurafsd` (xtask derives that configuration from
    `login.conf`; `login-persist` keeps the 5 s). Only the last commit can then write `~/sd`.
    **[ruling]**
  - **The RED:** with `kurafsd`'s `STOP` handling taken out, it is killed at its deadline, and
    boot 2 does not find the file (as the `kura` boot's cut loses one today).
- `shutdown-cancel` (one boot): `shutdown now` without `sudo` prints `shutdown: run it with sudo`
  and nothing powers off; `sudo shutdown +5 test message` (box) gives `dispd  notice: scheduled
  power off at …, to 5 screens` and `consoled  console 2: broadcast shown`; `sudo shutdown -c`
  gives `init  power off cancelled`; a second `sudo shutdown -c` prints `shutdown: no shutdown is
  pending`; then `sudo reboot` ends the boot: `power  restarting through acpi reset register`
  and QEMU's exit (QEMU runs with `-no-reboot`).

## 11. Invariants (a new section "17. Shutdown and power" in `docs/invariants.md`)

- **O1. Only `init` can power off or restart the machine through the kernel.** The power
  authority is made once and given only to `init`, without `DUPLICATE` or `TRANSFER`; no
  config grant names it; the kernel's power-off and restart (outside a panic) are reachable only
  through `system_power` with it; and the ports ACPI names for them (`PM1a/b_CNT`, `SMI_CMD`,
  an I/O reset register) are the kernel's, so no I/O port object covers them. Trust assumption:
  the hardware authority's holders (`devd` and its drivers) can still reset the machine through
  hardware the kernel does not reserve (the 8042's reset line on port `0x64`).
- **O2. Only `privd` and the root programs it starts can ask for a shutdown.** The request is a
  connection to `/admin/power`, which `init` binds and only `privd`'s view and the views it
  derives for root programs keep; no uid is checked.
- **O3. Nothing is restarted once a stop has begun**, and every child is stopped in reverse
  start order, each by `STOP` and then, at its deadline, by killing its job.
- **O4. A clean shutdown commits the pool before the power goes.** `kurafsd` exits on `STOP`
  only after its last commit (with its flush); `init` powers off only after `kurafsd` has exited
  or been killed, and logs which.
- **O5. A stop is bounded.** Every wait in it has a deadline. The whole is at most the sum of
  the direct children's `stop_wait`s, plus 2 s for each child killed, plus 1 s for the last
  notice. `sumi-config` checks that a supervisor's `stop_wait` covers its children's, and a
  host test checks that `devd`'s covers its drivers'.
- **O6. No root program reaches a terminal with control characters through a broadcast.** `init`
  cleans every message before it keeps it.

## 12. Rulings, and what they cost if wrong

**For the owner (they change what gets built most):**

1. **The polite stop is a `lifecycle` start handle and a `STOP` message** (4.1 A), sent only at a
   shutdown. Wrong if you want user programs stopped politely too (then the kernel signal, B, or
   passing it down through `logind`), or polite restarts as well. Cost: a later phase reworks
   `start_child` and every loop again.
2. **The countdown in the status row and broadcast lines in the terminals** (4.3 A), with the log
   screen brought to the front at the end. Wrong if broadcast lines inside a running program are
   unwanted (then the row alone, C). Cost: small; `consoled`'s part can be dropped.
3. **The pending shutdown is kept in `init`** (4.2 A), so it survives logging out and any console
   can cancel it. Wrong if `init` should stay free of protocol. Cost: the tool would sleep
   instead, and `-c` would need a way to find it.

**Mine (smaller):**

| Ruling | Cost if wrong |
|---|---|
| Strict reverse start order (`privd` before `logind`) | Swap two lines of config. |
| `stop_wait` default 2 s, a supervisor's worked out, `kurafsd` 20 s, `devd` 7 s (13 s since KuraFS 6K-1a, 14 s since phase 11 milestone 4, for ARM's seven drivers) | A slow commit killed at 20 s loses ≤ 5 s of writes, logged loudly; raise the number. |
| `HH:MM` from `console.conf`, ignoring `TZ` | A user who set `TZ` by hand gets the system's zone; one line to change. |
| The FADT's power ports reserved by the kernel | A driver that needed one of them would be refused; none does. |
| `kurafsd`'s test argument `commit_interval_s` | Test-only code in a service, as `exit_after_commit` already is. |
| `HH:MM` past today means tomorrow; a message needs a time before it | One parser branch. |
| Message limit 200 bytes, control characters replaced by `?` | A longer message is refused; change a constant. |
| `/admin/power` and `/admin/display/notice` as paths; `0x1900`, `0x1901`, `0x1910`, `0x0860`, `0x0861` as numbers; syscall 79; `rights::POWER = 1 << 14` | Renames. |
| The authority's rights are `POWER` alone (no `DUPLICATE`, `TRANSFER`) | If a later power-manager service should hold it, add the rights then. |
| S5 by the `_S5_` scan without `\_PTS`; ACPI enabled through `SMI_CMD` first; a halt if it does not take | Some real machines need `\_PTS`; an AML interpreter is a phase of its own. |
| Notices best effort, never delaying the schedule | A `dispd` down at that moment misses one line. |
| `dispd` brings the log screen to the front when going down | Cosmetic. |
| User programs are killed, not stopped | Unsaved editor buffers are lost at a shutdown, as at a logout today. |
| The tools are three binaries in `user-std/tools` | A rename. |

## 13. Left to the builder

- The exact status-row layout and its redraw.
- Where in each service's loop the `lifecycle` key goes; how `kurafsd` stops reading (stops
  waiting on its connections, or answers `UNAVAILABLE`) before its last commit.
- The xtask `Ends` step's form (QEMU's exit status and a timeout).
- The task order and split (the plan).

## 14. Changes during integration

### Boot and service order

`init` binds `/admin/power` before starting services. The boot configuration
publishes the private display notice node. The second stage, loaded from
sealed `/sys`, gives `privd` access to power. The old single-stage
assumptions about service order and storage no longer apply.

The power scheduler uses the absolute deadline of the existing port wait
and checks it on each loop iteration, including under traffic. The wire
uses `0x1900` and `0x1901` for schedule and cancel, `0x1910` for stop
and `0x0860` and `0x0861` for notices and broadcasts. This leaves the
desktop protocol's existing ordinals intact.

At the deadline, graphical session negotiation runs first. After approval,
`init` stops the deferred window services, then the second-stage children,
then the boot group. The last group closes Kura before the log screen,
display and device supervisor. A failed close is logged, and stop continues.
The final power operation is still syscall 79 on the private authority.

### Session controls and application lifecycle

The authenticated panel can ask for lock, logout, restart or shutdown.
The broker checks the panel route, sender and sequence. Lock and logout
enter the same protected paths as their keyboard shortcuts. For restart
and shutdown the panel specifies a fixed operation. `privd` applies
the `run-as-root` policy, shows the exact action in a protected password
box and rechecks the graphical session ticket before acting. The password
box serves as confirmation. No shell text, arbitrary program, reusable
grant or power handle crosses this route.

The power deadline applies to both the menu and command-line requests.
Init sends a zero session number with a fresh reply channel on the private
graphical login route. Ordinary namespace replies have nonzero session
numbers. Only the matching channel can approve this attempt. With no
active session, idle graphical login can acknowledge immediately. A
locked or transitioning session declines. While approval is outstanding
the schedule is busy.

For an open session, `logind` asks `appd` to prepare with the existing
`Shutdown` reason. The broker gathers application votes. An application
may cancel, and the protected display offers return or explicit force
when a participant blocks. After a successful commit, login waits for
the session job to drain before allowing power-off. A cancellation
withdraws the request. An unanswered vote expires after 120 seconds,
and init bounds the entire exchange at 180 seconds. A late reply cannot
authorize another attempt. The shell clock displays the deadline and
remaining time. Only text consoles receive the announcement message.

### Verification

`cargo xtask shutdown-boot` creates a test-only login ramdisk with a
one-hour commit interval, keeping the same sealed system. The one-shot
`verifytest` exits during startup. The remaining test checker exercises
deadline enforcement. The console reboot check uses `-no-reboot` to
require a successful process exit. Interactive launches and the
`desktop-power` test allow a warm restart. The latter signs in again
before shutting down. All three checks also run under `cargo xtask test`.
