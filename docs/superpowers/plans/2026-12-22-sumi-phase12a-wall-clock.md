# Phase 12, part A: the kernel's wall clock — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development
> (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use
> checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every program on Sumi can read the date from the kernel, whatever its view.

**Architecture:** The kernel holds the wall time at boot. Two system calls read and set it, and
setting needs a new authority that `init` grants to `clockd` alone. `clockd` reads the hardware
clock once at start. `std`, C programs and the services that read `/dev/rtc0` today use the kernel
instead, and the device leaves every view but `clockd`'s.

**Tech Stack:** Rust: the kernel, `no_std` user programs, the pinned nightly's `std` with Sumi's
overlay. No new dependency.

**Spec:** `docs/superpowers/specs/2026-12-22-sumi-phase12-https-design.md`, §4, §7 and §8 rule 1.

## Global Constraints

- Setting the clock is never gated on uid 0 (invariant N10): only the clock authority counts.
- Services get descriptive names. No model identifiers in commit messages.
- `wall_clock_get` needs no handle and no right. Values are nanoseconds since 1970, UTC.
- A program without a date behaves as today: 1970 plus the time since boot, and no error.
- Tests on the Mac are focused: `cargo test -p <crate>`, never `--workspace`. `cargo xtask` only
  while no other session uses it. QEMU only with the owner's word and the QEMU lock.
- Never read or change `conf/accounts.local`, a personal disk or a personal pool.
- Each entry in `docs/invariants.md` stands on its own.
- Each task is a Full-tier change (kernel interface, start-up): verifier, spec review, quality
  review, each PASS, then the coordinator commits.

## Review Focus

1. The hardware clock says a date before 2026, or a negative one: "no date", and nobody waits.
2. The clock is set while programs run: the next reading is the new time, also in a process that
   had read it before.
3. No clock device at all: the system still starts, `clockd` says "no date" after the 5 s wait for
   the device.
4. `wall_clock_set` with a time not after boot, or beyond `i64::MAX`: `Invalid`, and the old value
   stays.
5. Two cores read while one sets: a reader gets the old or the new time, never a mix.

---

### Task 1: The kernel clock

**Files:**
- Modify: `crates/sumi-abi/src/lib.rs`, `kernel/src/object/authority.rs`, `kernel/src/object/mod.rs`,
  `kernel/src/object/wait.rs`, `kernel/src/user/mod.rs`, `kernel/src/user/syscalls/mod.rs`,
  `user/sumi-sys/src/lib.rs`, `user/sumi-rt/src/lib.rs`
- Create: `kernel/src/user/syscalls/wall_clock.rs`

**Interfaces — produces:**
- `sumi_abi`: `SYS_WALL_CLOCK_GET: u64 = 84`, `SYS_WALL_CLOCK_SET: u64 = 85` (check `main` for the
  next free numbers first), `rights::SET_CLOCK: u32 = 1 << 15` (so `ALL = (1 << 16) - 1`),
  `HANDLE_KIND_CLOCK_AUTHORITY: u32 = 23`,
  `CLOCK_AUTHORITY_RIGHTS = SET_CLOCK | DUPLICATE | TRANSFER`.
- `sumi_sys`, re-exported by `sumi_rt`:
  `wall_clock_get() -> Result<Option<u64>, Error>` (`Ok(None)` is "no date", `Err(ShouldWait)` "not
  yet") and `wall_clock_set(authority: Handle, ns: Option<u64>) -> Result<(), Error>` (`None` passes
  0; `Some(0)` is `Invalid`).
- `sumi_rt::wall_clock_wait(deadline_ns: u64) -> Option<u64>`: tries every 10 ms while the answer is
  `ShouldWait`; `None` for "no date" and when the deadline passes.
- init's bootstrap handle `clock_authority`, right after `power_authority`.

**Behaviour:**
- `ClockAuthority` in `authority.rs`, made in `init()` as `PowerAuthority` is. Its method
  `set(&self, ns: u64, now: u64) -> Result<(), Error>` stores into one
  `static WALL_AT_BOOT: AtomicU64`: `u64::MAX` is "not yet", 0 "no date", anything else the wall time
  at boot. `ns` 0 stores 0. `ns <= now` or `ns > i64::MAX as u64` is `Invalid` and stores nothing.
- `wall_clock_get()`: 0 gives `Ok(0)`, `u64::MAX` gives `ShouldWait`, else the sum with the
  monotonic clock, held at `i64::MAX`.
- `wall_clock_set(h, ns)` checks in the order of `system_power`: `BadHandle`, `WrongType`,
  `AccessDenied` without `SET_CLOCK`, then `Invalid`.

- [ ] **Step 1:** In `sumi-abi`, write `wall_clock_numbers_are_stable` (84, 85, `1 << 15`, kind 23,
  the three rights) and add both calls to the list of all system calls and the kind to the list of
  kinds. Run `cargo test -p sumi-abi`: it fails to compile. Add the constants with their
  documentation. It passes.
- [ ] **Step 2:** Write the kernel tests in `wall_clock.rs`, in the style of `power.rs`'s:
  - `wall_clock_states`: "not yet" gives `ShouldWait`; after `set(ns)` a reading is at least `ns` and
    at most `ns` plus the time that passed; after `set(0)` it is `Ok(0)`; after a second, earlier
    `ns` it follows. The test puts the old value back at its end.
  - `wall_clock_set_refuses`: a channel gives `WrongType`, the authority without `SET_CLOCK`
    `AccessDenied`, a closed handle `BadHandle`; `ns` = now, `ns` = `i64::MAX + 1` and `ns` =
    `u64::MAX` give `Invalid`. The value is unchanged after each.
  - In `authority.rs`, `clock_authority_only_in_init_bootstrap`: one handle of that kind, named
    `clock_authority`, right after `power_authority`, with `CLOCK_AUTHORITY_RIGHTS`.
- [ ] **Step 3:** Implement the kernel side. Every `match` over `Object` that names `PowerAuthority`
  gets `ClockAuthority` beside it.
- [ ] **Step 4:** Add the `sumi-sys` wrappers and `sumi_rt::wall_clock_wait`.
- [ ] **Step 5:** Build the kernel for both architectures, with and without the `ktest` feature, the
  way the repository's other plans do. The ktests themselves run in Task 5.

### Task 2: `clockd`

**Files:**
- Create: `user/clockd/Cargo.toml`, `user/clockd/src/main.rs` (after `user/rtc`)
- Modify: `crates/sumi-rtc/src/lib.rs`, `crates/sumi-config/src/lib.rs` and its tests,
  `user/sumi-rt/src/supervise.rs`, `user/init/src/main.rs`, `user/devd/src/main.rs`,
  `user/supervisor/src/main.rs`, `user/conf/services.conf`, the six `user/testconf/*.conf` whose
  first stage has `devd` (`arm-boot-services`, `consoles`, `desktop`, `kura`, `login`, `services`),
  `xtask/src/user.rs`, `xtask/src/image.rs`, the root `Cargo.toml`

**Interfaces — consumes:** Task 1's calls. **Produces:** `Grant::ClockAuthority` (word
`clock_authority`), `CLOCK_AUTHORITY_HOLDER: &str = "clockd"`, `Ctx::clock_authority`,
`sumi_rtc::EARLIEST: i64 = 1_767_225_600` and `sumi_rtc::date(unix_seconds: i64) -> Option<u64>`
(nanoseconds; `None` before `EARLIEST` or on overflow).

**Configuration:**

```
[service clockd]
parent = init
program = /boot/bin/clockd
restart = on-crash
grants = clock_authority
ns = /boot /dev/rtc0
ns_optional = /dev/rtc0
```

It stands right after `devd`, so before `dispd`, `kurafsd` and the tests. Its limits are the
smallest its neighbours of that size use.

`sumi-config` allows `ns_optional` outside the rescue stage only for `netd`'s `/dev/net0`
(`net_device_optional`). It gets one more case: `clockd`'s `/dev/rtc0`, and nothing else of
`clockd`'s. The error message and the documentation of `Config::check` name both.

- [ ] **Step 1:** Failing tests in `sumi-rtc`: `date(1_767_225_599)`, `date(-1)` and
  `date(i64::MAX)` are `None`; `date(1_767_225_600)` is `Some(1_767_225_600_000_000_000)`. Then
  implement.
- [ ] **Step 2:** Failing tests in `sumi-config`: `only_clockd_takes_the_clock_authority` (any other
  name is refused with `grant clock_authority is only for clockd`; below a supervisor it is refused
  as the other authorities are), `clockd_is_configured` (the block above, before `dispd` and
  `kurafsd`, in every shipped and test first stage that has one),
  `only_the_network_card_and_the_clock_may_be_optional` (`ns_optional = /dev/rtc0` is accepted for
  `clockd` and refused for any other first-stage node), and that the shipped rescue stage
  still loads with `clockd` running and not held. Then implement.
- [ ] **Step 3:** `init` takes `clock_authority` from its bootstrap and passes it in `Ctx`;
  `devd` and `supervisor` pass `None`.
- [ ] **Step 4:** Write `clockd`. It opens `/dev/rtc0` and sends `GetTime`, with one second for each
  try and three tries in all. A date sets the clock and logs `the date is YYYY-MM-DD HH:MM UTC`.
  Otherwise it sets "no date" and logs one of `no clock device: the date is not known`,
  `the clock does not answer: the date is not known`,
  `the clock says a time before 2026: the date is not known`. Exit 0 in all four cases; 1 without its
  bootstrap handles; 2 if the kernel refuses the call.
- [ ] **Step 5:** Add it to the boot image for every image kind and both architectures, and to the
  tests that list the early programs (`boot_module_is_the_early_set` and its neighbours).
- [ ] **Step 6:** `cargo test -p sumi-rtc -p sumi-config -p sumi-supervise`, the xtask tests that
  list programs, and `cargo check` of the user programs for both architectures.

### Task 3: Programs read the kernel's clock

**Files:**
- Modify: `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/time.rs`,
  `user-std/sumi-posix/src/{sys,calls}.rs` and its tests, `user-std/kurafsd/src/mount.rs`,
  `user-std/ramfsd/src/main.rs`, `user-std/dispd/src/program.rs`,
  `user-std/dispd/src/program/devices.rs`, `user-std/appd/src/{consent.rs,driver/desktop.rs,fixture/editor.rs}`,
  `user-std/sumi-shell/src/guest.rs`, `user-std/tools/src/bin/uptime.rs`, the crate documentation of
  each

**Interfaces — consumes:** Task 1's `wall_clock_get` and `wall_clock_wait`.

- [ ] **Step 1: `std`.** `SystemTime::now()` calls `wall_clock_get` each time. `Ok(None)` and any
  error give the time since boot. `WALL_AT_BOOT`, the request to `/dev/rtc0` and their imports go.
- [ ] **Step 2: C programs.** The `Os` method `wall_at_boot_ns` becomes `wall_ns(&mut self) -> u64`,
  read at each `clock_gettime(CLOCK_REALTIME)`, without a kept value. A failing host test first:
  `realtime_follows_a_changed_clock` (the fake system changes its wall time between two calls).
  Phase 13's branch `claude/phase13a-…` changes the same files, so keep the change small and
  tell its session.
- [ ] **Step 3: `kurafsd` and `ramfsd`.** `read_clock` becomes `wall_clock_wait` with the limit it
  has now, and the same log line when there is no date.
- [ ] **Step 4: `dispd`.** It waits with its present limit at start, for its first screen, and then
  reads the kernel's clock whenever it needs the time. `wall_s` and `mono_ns` go. The minute timer
  is set from the fresh reading. Its answer to `GetTime` on the consent connection goes.
- [ ] **Step 5: The panel.** It reads `SystemTime::now()`. `consent::clock_sample` and
  `SUMI_BOOT_UTC` go everywhere.
- [ ] **Step 6:** Host tests of every crate touched, and the guest `cargo check` for both
  architectures.

### Task 4: The clock device leaves the views

**Files:**
- Modify: `user/conf/{services,services-system,rescue}.conf`, every `user/testconf/*.conf` that names
  `/dev/rtc0`, `crates/sumi-config/src/{lib,session_view,tests}.rs`, `user-std/logind/src/session.rs`,
  `user-std/rescued/src/view.rs`, `user/testprogs/src/bin/selftest.rs`, `xtask/src/main.rs`

- [ ] **Step 1:** Failing test in `sumi-config`: `only_clockd_keeps_the_clock_device`. In every
  shipped configuration no other node's `ns` holds `/dev/rtc0`, `/dev` whole or `/`, and neither
  `KEEP` nor `DESKTOP_VIEW` names it. A test configuration may keep it for `selftest`, whose
  `rtc_time` checks the driver itself.
- [ ] **Step 2:** Take it out of the configurations, the session views and `rescued`'s views. Change
  the comments that explain it.
- [ ] **Step 3:** Guest checks, written now and run in Task 5:
  - `selftest` gets `wall_clock`: it waits for the clock with `wall_clock_wait` (10 s at most). The
    time is a year of at least 2026, and is within two seconds of the driver's; `wall_clock_set` with a handle that is not the authority gives
    `WrongType`, run as root.
  - The login boot's `only /tmp -- uptime` (ruling L21) now expects the real year and not
    `Thu 1 Jan 1970`. The same line under `only net` does too, and so does `uptime` in the
    desktop's terminal, in the boot that already types there.
  - `selftest`'s `wall_clock` also starts a child with no `ns` handle, which reads the clock.
  - The login boot waits for `clockd`'s `the date is ` line.
- [ ] **Step 4:** Host tests of every crate touched.

### Task 5: Documents and guest checks

- [ ] **Step 1:** `docs/invariants.md`: spec §8 rule 1, with where it lives and what checks it, and
  every entry that names `/dev/rtc0` or the views' clock. Also B3 (init's bootstrap handles: add
  `clock_authority`, and `power_authority`, which it lacks today) and the two entries that say
  `ns_optional` is for `netd` alone (K-R4 and the one near line 3258). `docs/hierarchy.md`,
  `docs/naming-inventory.md`, and the pages for the affected readers in `docs/README.md` (system
  calls, services, the start-up order). Follow `docs/AGENTS.md` and each audience's own.
- [ ] **Step 2:** With the owner's word and the QEMU lock, on x86 and ARM: the kernel tests of Task 1,
  the services boot (`selftest`), the login boot, the rescue boot and the desktop boot. Compare with
  `main`'s known failures (`graphical-hd`, `terminal`, `terminal-hd`).
- [ ] **Step 3:** `cargo xtask docs check` is green.
- [ ] **Step 4:** Fix what was collected as minor, review the whole branch, and go on to part B.
