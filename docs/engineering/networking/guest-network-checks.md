---
title: Run the guest network checks and read their verdict
description: Boot the services and login images under QEMU user-mode networking and judge each line.
audience: engineering
subsystem: networking
topic: guest-network-checks
status: current
verified_at: "f5916cfe25765d0ac8727ca5d834689d533db960"
order: 10
sources:
  - xtask/src/net.rs
  - xtask/src/qemu.rs
  - xtask/src/main.rs
  - xtask/src/image.rs
  - user/testprogs/src/bin/netcheck.rs
  - user/testprogs/src/bin/dnscheck.rs
  - user/testprogs/src/bin/dnsfake.rs
  - user/testprogs/src/bin/netraw.rs
  - user/testconf/login-system.conf
  - user/testconf/policy.conf
  - user/testconf/services.conf
---

# Run the guest network checks and read their verdict

Does a networking change still work in a booted guest, through a real
virtio-net card, `netd`, `dnsd` and a driver restart? Host tests cannot
show that. This page shows how to run the guest checks so that another
engineer can repeat them. It also says, before you run anything, which
lines count as a pass and which as a failure.

## What runs where

The checks live in two test boots. Both are part of
`cargo xtask test --boots`.

- **The services boot** runs `netraw`, which holds `/dev/net0` itself.
  This is NET1's test exception: a configuration without `netd`. On x86 it
  checks that QEMU's router answers ARP three times: on the first
  connection, after the driver reset the card for a new client, and after
  `devd` restarted the driver.
- **The login boot** runs `netd`, `dnsd` and three test services from
  [`login-system.conf`](../../../user/testconf/login-system.conf):
  - `netcheck` has a listen grant for TCP 7070 (`net_listen = tcp:7070`);
  - `dnsfake` is a fake DNS server on UDP 127.0.0.1:53;
  - `dnscheck` asks `dnsd` for names through `sumi_net::resolve`.

  The login boot's disk gets `/etc/net.conf` with
  `net0 = dhcp dns 127.0.0.1` and `/etc/hosts` with `10.0.2.100 echo.test`.
  Both files are written only into new disks of the login images
  (`login_etc_files` in [`image.rs`](../../../xtask/src/image.rs)).

Every boot of the login image starts the three test services. Only the
login boot has the network forwards and checks their lines.

## Environment and controls

QEMU's user-mode network ("slirp") gives the guest a NAT router at
10.0.2.2, DHCP, a DNS forwarder at 10.0.2.3 and the address 10.0.2.15. It
needs no root and no host setup. The card is a modern virtio-net device at
PCI 00:07.0 with no boot ROM. QEMU gives it the address
52:54:00:12:34:56. [`net.rs`](../../../xtask/src/net.rs) defines three
profiles.

| Profile | `-netdev` value | Used by |
| --- | --- | --- |
| Check | `user,id=net0,restrict=on` | Automated boots and SDK sessions |
| Forwarded | Check plus `hostfwd` and `guestfwd` | The x86 login boot |
| Run | `user,id=net0` | `cargo xtask run`, with outgoing access |

With `restrict=on` the guest reaches only QEMU's own router and the
forwards that a test sets. No check depends on the internet. In the
Forwarded profile:

- `guestfwd` makes 10.0.2.100:7 a host echo server, which xtask starts on
  a port the host chooses;
- `hostfwd` brings a free port on the host's 127.0.0.1, from 20000 to
  29999, to the guest's port 7070.

If QEMU exits before the guest prints a line, the forwarded port was
probably taken. xtask then tries another port, three tries in all.

The aarch64 machine has no network card. On it `netd` serves `lo` alone,
and the checks take their no-card form, listed below.

Each test boot gets its own directory with an ESP, firmware variables and
a fresh Kura disk: `target/sumi/boots/<boot>/` on x86 and
`target/arm-boots/<boot>/` on aarch64. These disks are disposable and use
the test accounts of the test configuration. The run touches no personal
pool or run disk.

xtask takes QEMU from `third_party-fetched/qemu/bin/` in the worktree or
in the primary checkout, and otherwise from `PATH`.

## Decide the verdict before running

A boot passes when xtask prints `xtask: <boot> boot passed`. It fails, with
the reason, as `xtask: <boot> boot failed: <reason>`. The reason is one of
the following:

- a matched fail line, shown as `line matched (<tag>, <text>): <line>`;
- a step that never came, shown as `step <n> not within <s>s` or as
  `timed out after <s>s`;
- QEMU exiting.

The login boot may take at most 300 s.

The guest programs print one line per step that passes, in the order
below. xtask matches the lines in that order (`NETCHECK`, `DNSCHECK`,
`NETCHECK_RESTART` and their no-card forms in
[`main.rs`](../../../xtask/src/main.rs)).

On x86 the boots must print these lines:

1. **`netraw`** (services boot): `arp 10.0.2.2 is at`, then
   `arp after reopen: 10.0.2.2 is at`, then
   `arp after restart: 10.0.2.2 is at`.
2. **`netd`** (login boot): `netd: net0 lease 10.0.2.15/24`.
3. **`netcheck`** (login boot): `ping 10.0.2.2 ok`, `loopback tcp ok`,
   `echo through 10.0.2.100:7 ok`, `bind 0.0.0.0:7071 refused`,
   `listen 0.0.0.0:7070 with grant ok`, `echoed 30 bytes for the host`,
   `transfer started`. The restart steps below add the last two lines.
4. **`dnsd` and `dnsfake`** (login boot): `dnsd: serving /svc/dns` and
   `dnsfake: ready`.
5. **`dnscheck`** (login boot): `localhost 127.0.0.1 ok`,
   `echo.test 10.0.2.100 ok`, `fake.test 10.0.2.77 ok`,
   `nx.test not found ok`, `spoofed.test 10.0.2.78 ok`, `done`.

On aarch64, with no card, the lines change:

1. **`netraw`**: `netraw: no network card` alone.
2. **`netd`**: no lease line, and no driver lines from `devd` or
   `virtio-net`.
3. **`netcheck`**: `loopback tcp ok`, `bind 0.0.0.0:7071 refused`,
   `no network card`, `done`. There is no restart step.
4. **`dnsd` and `dnsfake`**: the same as on x86.
5. **`dnscheck`**: `localhost 127.0.0.1 ok`, `echo.test 10.0.2.100 ok`,
   `no DNS server ok`, `done`.

Each `netcheck` and `dnscheck` line starts with the program's name and a
colon, for example `netcheck: ping 10.0.2.2 ok`. The lists leave the
prefix out.

On aarch64, `dnscheck: no DNS server ok` is the expected result. With no
card `netd` has no `net0`, so `dnsd` has no DNS server. `dnscheck` retries
the `fake.test` lookup for 20 s while it reads `UNAVAILABLE`, then accepts
that answer.

The host side of `netcheck`'s listen step must also succeed. xtask
connects through `hostfwd`, sends the 30-byte payload
`netcheck: hello from the host` and a newline, and expects exactly those
bytes back. Otherwise the login boot fails with
`netcheck: no echo through hostfwd: <reason>`.

These lines fail the login boot on both architectures:

- any line starting `netcheck: FAIL `, `dnscheck: FAIL ` or
  `dnsfake: FAIL `;
- `init` logging that `netcheck`, `dnscheck`, `dnsfake` or `dnsd`
  crashed.

On x86 two more lines fail it: `netcheck: no network card` and
`dnscheck: no DNS server`. These mean an undetected card, not a slow one.

A failing step names itself, as in `netcheck: FAIL <step>: <reason>`. The
step names are `lease`, `ping`, `loopback tcp`,
`echo through 10.0.2.100:7`, `bind 0.0.0.0:7071`, `listen 0.0.0.0:7070`,
`host echo` and `driver restart mid-transfer` for `netcheck`. For
`dnscheck` they are the name looked up.

## The driver restart under a transfer (R1, x86 only)

This step tests NET7's first half in the guest. A driver restart must keep
TCP connections. Owner ruling R1 of 21 December 2026 settled how the
restart is asked for. Invariant D6 keeps `/admin/devices` from every test
program, so the restart goes through `privd`'s admin box, as an
administrator would ask for it.

1. `netcheck` keeps the TCP connection to 10.0.2.100:7 that it opened at
   boot. Once it has read `net0`'s `driver_restarts` from `netd`'s status,
   it logs `netcheck: transfer started`. It then sends 1024 bytes at a
   time and checks every byte that comes back.
2. After `test logged in on 2 (session 1)`, xtask waits for
   `netcheck: transfer started` if it has not appeared yet. It then types
   `devctl restart virtio-net` in `test`'s shell on console 2.
3. The test policy line
   `devices.restart  group=admin  password=yes  remember=0` makes `privd`
   put the admin box on that screen. xtask waits for `dispd`'s
   `prompt on 2` and types the test account's password from the test
   configuration. The boot fails if the password appears in the log.
4. `privd` logs `devices.restart virtio-net for test: granted (password)`
   and `checker` logs `devctl  restarted virtio-net`.
5. `netcheck` polls the status every 500 ms. It waits until
   `driver_restarts` has grown, at most 240 s, and keeps checking bytes
   for 2 s more. Then it logs `netcheck: driver restart mid-transfer ok`
   and `netcheck: done`.

These steps are `NETCHECK_RESTART` in
[`main.rs`](../../../xtask/src/main.rs). On aarch64 xtask removes all of
them. The host test `netcheck_restart_steps_follow_the_first_login` pins
their place in the login boot.

If no restart arrives within 240 s, the boot fails with
`netcheck: FAIL driver restart mid-transfer: no driver restart in time (…)`, the brackets
giving the last status and the number of rounds.
A connection that breaks during the restart fails it with the same step
name and a different reason.

## Take the QEMU lock

Get the owner's go before a guest run: the milestone plans require it.
Do not start one while another session is running `cargo xtask`.

xtask's own locks (`target/sumi/xtask.lock` and
`target/sumi/aarch64/xtask.lock`) live in each worktree's `target/`. They
keep two runs in one worktree apart, but not runs from two worktrees.
Sessions that share this machine therefore also take a directory lock in
the primary checkout's `.superpowers/`, which Git ignores. `mkdir` either
creates the directory or fails, so only one session can hold it.

```sh
# From the primary checkout (the one that holds main)
if mkdir .superpowers/qemu.lock; then
    printf 'session: %s\nworktree: %s\ncommand: %s\nstarted: %s\n' \
        "<session name>" "<worktree path>" "cargo xtask test --boots" \
        "$(date -u +%FT%TZ)" > .superpowers/qemu.lock/owner
else
    cat .superpowers/qemu.lock/owner
fi
```

If `mkdir` fails, read the owner file and wait. Do not remove a lock you
did not take.

## Run and record

From the worktree root, record the revision and tools, then run the boots
for each architecture. Keep the transcript.

```sh
set -o pipefail
mkdir -p target
log=$(mktemp target/net-guest.XXXXXX)
printf '%s\n' "$log"
{
    git rev-parse HEAD
    git status --short
    rustc -Vv
    cargo -V
    cargo xtask doctor
    cargo xtask test --boots
    cargo xtask doctor --arch aarch64
    cargo xtask --arch aarch64 test --boots
} 2>&1 | tee "$log"
```

`cargo xtask doctor` prints the host prerequisites it found, including
QEMU. `test --boots` runs every test boot, not just the two above, with
three boots at a time by default. Use `--jobs <n>` or `SUMI_TEST_JOBS` to
change that, and record the value. With more than one job, a boot's serial
lines are printed together with its result.

To check the services boot alone, run `cargo xtask services-boot`, adding
`--arch aarch64` for the ARM machine. No command runs the login boot
alone.

## Observations on record

The following were observed at the milestone 3 guest run of 21 December
2026, as recorded in [NET7 and NET9](../../invariants.md#18-network-phase-11)
and in the [open items](../../superpowers/plans/2026-12-19-sumi-phase11-followups.md).
This page's author ran no guest boot.

- **x86 login boot.** Logged in this order: `netcheck: transfer started`
  at 4.3 s, `test logged in on 2 (session 1)` at 9.7 s, the restart grant
  at 12.6 s, `devd virtio-net crashed (killed); restart 1 of 5 in 100 ms`,
  `checker devctl  restarted virtio-net`, then
  `netcheck: driver restart mid-transfer ok` and `netcheck: done` at
  15.0 s. `dnscheck` logged every x86 line. `dnsd` logged
  `dnsd: dropped a reply with another id` before
  `dnscheck: spoofed.test 10.0.2.78 ok`.
- **aarch64 login boot.** `dnscheck: no DNS server ok` came after about
  28 s.
- **Milestone 3 fix wave.** NET9 records that its changes to the `dnsd`
  program ran in no guest boot. Treat a later run as the first evidence
  for them.

## Failures you can expect that are not networking's

Expect these lines and boot failures at this revision. Do not count them
against a networking change. The
[open items](../../superpowers/plans/2026-12-19-sumi-phase11-followups.md)
record each one.

- **Other boots of the login image.** They have no forwards, so on x86
  they log a `netcheck: FAIL echo through 10.0.2.100:7: …` line and
  `netcheck crashed (exited with 1)`. Their checks ignore this by design.
  Every stop of a login-image boot also logs
  `dnsfake did not stop within 2 s; killed`. A short boot may log the same
  for `dnscheck`.
- **Screen-pixel timeouts.** `graphical-hd` (x86), `terminal` and
  `terminal-hd` (both architectures) failed with
  `timed out waiting for screen pixels`. The cause is not established.
  Milestone 3 touched no graphical or terminal path.
- **Kura boots.** `login-persist` (both architectures) and
  `rescue-export` and `rescue-export-pool` (aarch64) failed as they did in
  milestone 2. The record names `kura.clean … failed (Kura plan rejected)`
  at step 68 and `cannot start virtio-blk1: device: Invalid`.

A failure that is not on this list, or one of these that fails in a new
way, needs investigation before you call the run good.

## Retain the evidence and clean up

Whether the run passed or failed:

1. Release the lock: `rm -r .superpowers/qemu.lock` in the primary
   checkout. Confirm that `ls .superpowers/qemu.lock` now fails.
2. Confirm that no QEMU you started is still running, with
   `pgrep -fl qemu-system`. Stop only your own processes.
3. Keep the transcript with the revision, the jobs value and the
   architecture. Redact local paths before you share it. The log holds the
   test account's name but never its password.
4. When the transcript is no longer needed, remove it. The boot
   directories under `target/sumi/boots/` and `target/arm-boots/` are
   recreated by the next run. You may delete them to reclaim space.

Record, for each architecture: the revision, the commands, which boots
passed, each failure with its reason, which known failures appeared and
anything skipped. To find the host tests that pin these lines, see
[changing Sumi networking](../../contributing/networking/networking-changes.md).
