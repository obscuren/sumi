# Sumi Shutdown (`sudo shutdown`, power-off, reboot) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Integration record, 15 December 2026.** Tasks 1–7 came from the
shutdown branch. Tasks 8–12 and authenticated desktop integration landed
on the Stage 4 worktree. The original task checklists below are the
historical procedure. See the [design changes](../specs/2026-12-14-sumi-shutdown-design.md#14-changes-during-integration)
and the build record below for the actual implementation and verification.

**Goal:** `sudo shutdown now` stops every service in reverse start order (each told `STOP`, then killed at its deadline), `kurafsd` commits a last time, and the kernel turns the machine off through ACPI S5 (or restarts it); a pending shutdown counts down on every console and `shutdown -c` cancels it.

**Architecture:** Four parts and a docs task.
- **A** (Tasks 1–4) are host-tested pieces and the kernel: S5 found in the ACPI tables, the power authority and `system_power`, the schedule crate `sumi-power` with the wire formats, and the configuration's new rules with the supervisor's `stop_all`.
- **B** (Tasks 5–7) is the stop: the `lifecycle` start handle and `Children::stop_all` in `sumi-rt`, then every service's answer to `STOP` (`kurafsd`'s last commit its own task).
- **C** (Tasks 8–10) is the shutdown itself: `init`'s power node and stop, the tools, and `dispd`'s countdown and broadcast lines.
- **D** (Task 11) are the two boots; Task 12 the docs and the close.

**Tech Stack:** Rust 1.98 (workspace toolchain). Kernel and `user/` programs `no_std`; `user-std` programs `std` with `sumi-rt`. New host crate `crates/sumi-power` (`no_std` + `alloc`). xtask host `std`.

**Spec:** `docs/superpowers/specs/2026-12-14-sumi-shutdown-design.md` (all sections; section numbers below are the spec's).

**Base.** Main at 5cb8391. Another session's branch `kurafsd-quiet` changes `user/conf/services.conf` (the `apps` subtree removed), `xtask/src/main.rs` and `user-std/kurafsd/src/main.rs`. Task 0 rebases on main once it has merged; until then the build starts from 5cb8391 and Task 0 is the first step of whichever task first touches those files.

## Global Constraints

- **Standing rules.**
  - Never push, never merge. Merges happen in `/Users/jeffrey/dev/os` on the owner's word only.
  - `--offline` on every cargo command.
  - Never read, print or copy `conf/accounts.local` or `conf/doom.local`.
  - Never `git stash`. Never touch another worktree.
  - Work only in this session's worktree, `/Users/jeffrey/dev/os/.claude/worktrees/zealous-benz-c92675`, branch `claude/shutdown-5ed232` (the app keeps this session there; it is a worktree, so `dev/os` stays on main untouched). Stage files by explicit path.
  - Commits end with the co-author trailer of the model that wrote them.
- **Formatting.** `cargo fmt -p <package>` per root package touched, never at the root; `cargo fmt --manifest-path user-std/Cargo.toml -p <package>` for `user-std`; `rustfmt --edition 2024 <file>` for xtask files you edited, never `cargo fmt -p xtask`.
- **`cargo xtask`.** Before every run, `pgrep -x xtask`; if one runs (another session's), do not start one: write the boot steps, ledger the run and report it as owed. No `cargo xtask` at all while another session is using it (owner rule).
  - One full `cargo xtask test` per task that changes boot behaviour, the kernel or xtask. A boot task may show its RED with `cargo xtask test --boots`.
  - Three full runs only at the close (Task 12), on the final tree.
- **Test commands.**
  - Root host crates: `cargo test -p <crate> --offline` (never `--workspace`).
  - `user-std` host tests: `cargo test --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p <package>`.
  - Clippy: `cargo clippy -p <package> --offline --no-deps -- -D warnings` for root packages; `user-std` through xtask's build.
  - One ktest: `cargo xtask ktest <name>`.
- **Every new test is seen failing once (RED) before it passes**; the task report quotes the failure.
- **No uid gates.** Nothing checks uid 0; xtask's `no_uid_gates` must stay green and its `ALLOWED` list must not grow.
- **Names.** Services keep descriptive names; every new path goes into `docs/hierarchy.md` in the task that first uses it.
- **Paces.** Only Critical and Important review findings block a task; Minors go to "Minors left" and the final fix wave.
- **Invariants.** Task 12 adds section 17 (O1–O6) to `docs/invariants.md`; each task's report names the entry its code enforces.

### Fixed names and numbers (used verbatim)

**Kernel and ABI (Task 2)**
- `sumi_abi::rights::POWER: u32 = 1 << 14`; `rights::ALL = (1 << 15) - 1`.
- `sumi_abi::POWER_AUTHORITY_RIGHTS: u32 = rights::POWER`.
- `sumi_abi::SYS_SYSTEM_POWER: u64 = 79`; `sumi_abi::POWER_OFF: u64 = 1`, `sumi_abi::RESTART: u64 = 2`.
- Kernel object `Object::PowerAuthority(&'static authority::PowerAuthority)`; init bootstrap name `power_authority`, appended after `log_source` (before the optional `framebuffer` and `debug_authority`).
- `sumi_rt::system_power(authority: Handle, op: u64) -> Error` (returns only on failure).
- Kernel lines (tag `power`): `powering off`, `restarting`, `power off did not take; halted`; `reset::restart` takes the tag: `restarting through {way}` under `panic` or `power`.
- Kernel lines (tag `acpi`): `power off: pm1a port {p:#x}, s5 type {a}`, `no S5 sleep type: power off will halt`.
- `ioport`'s reserved set gains, at boot, the FADT's `PM1a_CNT_BLK`..+2, `PM1b_CNT_BLK`..+2, `SMI_CMD`..+1 and an I/O reset register's port..+1 (`ioport::reserve_power_ports(ranges)`, called once from `acpi::init_power` before any user process runs).

**ACPI (Task 1, `crates/sumi-acpi`)**
- `pub struct SleepControl { pub pm1a_cnt: u16, pub pm1b_cnt: Option<u16>, pub smi_cmd: u16, pub acpi_enable: u8, pub dsdt: u64 }`; `Fadt::sleep_control(&self) -> Option<SleepControl>` (`None` without a PM1a control block in I/O space).
- `pub fn find_s5(aml: &[u8]) -> Option<(u8, u8)>` (`SLP_TYPa`, `SLP_TYPb`).
- FADT offsets (ACPI 6.x, table 5.9): `DSDT` 40 (u32), `SMI_CMD` 48 (u32), `ACPI_ENABLE` 52 (u8), `PM1a_CNT_BLK` 64 (u32), `PM1b_CNT_BLK` 68 (u32), `X_DSDT` 140 (u64), `X_PM1a_CNT_BLK` 172 (GAS), `X_PM1b_CNT_BLK` 184 (GAS).
- `SLP_EN = 1 << 13`, `SLP_TYP_SHIFT = 10`, `SCI_EN = 1`.

**Protocols (Task 3, `crates/sumi-proto`)**
- `sumi_proto::power`: `SCHEDULE: u32 = 0x1900` (`Schedule { action: u8, delay_s: u32, message: &str }`), `CANCEL: u32 = 0x1901` (`Cancel { message: &str }`); `ACTION_POWER_OFF: u8 = 1`, `ACTION_REBOOT: u8 = 2`; `MESSAGE_MAX: usize = 200`; `DELAY_MAX_S: u32 = 604_800`. Replies are bare statuses: `OK`, `BUSY`, `NOT_FOUND`, `INVALID`.
- `sumi_proto::lifecycle`: `STOP: u32 = 0x1910` (`Stop { reason: u8 }`, reason = the `ACTION_*` value).
- `sumi_proto::screen`: `NOTICE: u32 = 0x0860` (`Notice { kind: u8, action: u8, deadline_ns: u64, message: &str }`; `NOTICE_SCHEDULED = 1`, `NOTICE_REMINDER = 2`, `NOTICE_CANCELLED = 3`, `NOTICE_GOING_DOWN = 4`), `BROADCAST: u32 = 0x0861` (`Broadcast { text: &str }`, at most 512 bytes).

**Schedule (Task 3, `crates/sumi-power`, lib `sumi_power`)**
- `pub enum Action { PowerOff, Reboot }`; `pub struct Pending { pub action: Action, pub deadline_ns: u64, pub message: String }`.
- `pub struct Schedule`; `Schedule::new()`, `schedule(&mut self, action, delay_s: u32, message: &str, now: u64) -> Result<Due, Refused>`, `cancel(&mut self, message: &str) -> Result<Due, Refused>`, `tick(&mut self, now: u64) -> Option<Due>`, `next_deadline(&self) -> Option<u64>`, `pending(&self) -> Option<&Pending>`, `stopping(&self) -> bool`.
- `pub enum Due { Notice { kind: u8, action: Action, deadline_ns: u64, message: String }, Stop(Action) }`; `pub enum Refused { Busy, NothingPending, Invalid }`.
- `REMINDERS_S: [u64; 3] = [600, 300, 60]`.
- `pub fn clean_message(raw: &str) -> Result<String, Refused>`.

**Configuration (Task 4, `crates/sumi-config`)**
- Key `stop_wait = N`, seconds, `1..=120`, any node; `Node::stop_wait_s: u32`. A service's default is `DEFAULT_STOP_WAIT_S: u32 = 2`; a supervisor's default is the sum of its children's plus 1, filled in by `Config::check`; a written one below that is refused.
- `POWER_NODE: &str = "/admin/power"`; `POWER_NODE_HOLDER: &str = "privd"`; `NOTICE_NODE: &str = "/admin/display/notice"`.
- `session_view::ROOT_EXTRA: &[&str] = &["/admin/power"]`.
- Shipped `stop_wait`s: `kurafsd` 20, `devd` 7 (written); `consoles` 11 (worked out). Test configurations need no new lines.

**Supervision (Tasks 4, 5)**
- `sumi_supervise::Supervisor::stop_all(&mut self) -> Vec<usize>`: the indices of running children, last first; from then on `exited` and `tick` return no `Action` and nothing is `Waiting`.
- `sumi_rt::supervise::Running` gains `lifecycle: Handle` (the supervisor's end).
- `sumi_rt::supervise::Children::stop_all(&mut self, ctx: &Ctx, reason: u8)`; `devd`'s drivers' `stop_wait` comes from `drivers.conf` (same key).
- `sumi_rt::serve::Server::add_node(&mut self, end: Handle) -> Result<u64, Error>`: serves `end` as a node connection with no parent (Task 8).
- `kurafsd` test argument `commit_interval_s N` (replaces `COMMIT_INTERVAL_NS` with N s; Task 7). The shutdown boots' image: `image::Ramdisk::LoginShutdown`, the login image whose `services.conf` is `login.conf` with `args = commit_interval_s 3600` added to `[service kurafsd]` (Task 11).
- `sumi_rt::lifecycle::{take() -> Option<Handle>, watch(h: Handle, port: Handle, key: u64) -> Result<(), Error>, read_stop(h: Handle) -> Option<u8>}`; `std` programs: `std::os::sumi::startup::take("lifecycle")` and the same `watch`/`read_stop`.

**Lines** (tags in front)
- `init`: `power off in {s} s asked by pid {p} (uid {u})` (`reboot in …`), `power off cancelled by pid {p} (uid {u})`, `power off: stopping the system` (`reboot: …`), `stopped {name} ({how}) in {ms} ms`, `{name} did not stop within {s} s; killed`, `powering off` / `restarting`, `power off failed: {error}; the system is stopped`, `notice not shown: {why}`.
- `kurafsd`: `pool closed clean at commit {n}`, `closing the pool failed: {error}`, `pool in RAM dropped`.
- `dispd`: `notice: {kind} {action} at {hh:mm}, to {n} screens` (`kind` one of `scheduled`, `reminder`, `cancelled`, `going down`; `action` `power off` or `reboot`).
- `consoled`: `console {n}: broadcast shown`.
- Tool messages: `shutdown: run it with sudo`, `shutdown: no shutdown is pending`, `shutdown: the system is already going down`, `shutdown: invalid time: {word}`, `shutdown: -k is not supported`, `Power-off scheduled for {date}; shutdown -c cancels it.`, `Reboot scheduled for {date}; shutdown -c cancels it.`

## Review Focus

1. **A child that exits on its own during the stop** (a console whose session ended): `init` must not wait its whole `stop_wait` for an exit that already came, and must not restart it. Owned by Task 5 (`stop_all_child_already_gone`).
2. **`shutdown -c` racing the stop**: a cancel that arrives after the deadline fired must be `BUSY`, never undo a stop half done. Owned by Task 3 (`cancel_after_stop_is_busy`) and Task 8's handler.
3. **`HH:MM` on a DST day and at the minute it names**: `shutdown 14:05` at 14:05:30 means tomorrow; at 02:30 on a spring-forward night the next valid local time. Owned by Task 9 (`hhmm_now_is_tomorrow`, `hhmm_across_dst`).
4. **`kurafsd` asked to stop while a `SYNC` or a client write is in flight**: the write that was answered `OK` must be in the last commit; nothing answered after it. Owned by Task 7 (`stop_after_answered_write_is_committed` in `sumi-kurafs-serve` or `kurafsd`'s decide module).
5. **A message of only control characters or of 200 multi-byte characters**: cleaned, never split inside a character, never empty-with-garbage on the screen. Owned by Task 3 (`clean_message_cases`).

---

### Task 0: Rebase on `kurafsd-quiet` (only once it has merged)

- [ ] **Step 1:** `git -C /Users/jeffrey/dev/os log --oneline -3 main`; if main contains `kurafsd-quiet`'s merge, `git rebase main` here (no other branch is touched) and resolve. If not, go on from 5cb8391 and repeat this check before Tasks 4, 5, 7 and 11 (they touch `services.conf`, `kurafsd` or xtask).

### Task 1: S5 in the ACPI tables (`sumi-acpi`)

**Files:**
- Modify: `crates/sumi-acpi/src/lib.rs` (+ its tests module)

**Interfaces:**
- Produces: `SleepControl`, `Fadt::sleep_control`, `find_s5` (Fixed names).

- [ ] **Step 1: Write the failing tests** in the crate's test module, on the synthetic tables it already builds (`fadt(mem)`):
  - `sleep_control_32bit`: an FADT with `PM1a_CNT_BLK = 0x604`, `PM1b_CNT_BLK = 0`, `SMI_CMD = 0xB2`, `ACPI_ENABLE = 2`, `DSDT = 0x7FE0_1000` gives `Some(SleepControl { pm1a_cnt: 0x604, pm1b_cnt: None, smi_cmd: 0xB2, acpi_enable: 2, dsdt: 0x7FE0_1000 })`.
  - `sleep_control_prefers_x_fields`: `X_PM1a_CNT_BLK` (I/O, 0x1004) and `X_DSDT` set and non-zero win over the 32-bit ones; a memory-space `X_PM1a` with a zero 32-bit field gives `None`.
  - `sleep_control_short_fadt`: a 116-byte FADT reads only the 32-bit fields.
  - `s5_found`: `08 5F 53 35 5F 12 06 04 00 00 00 00` (`Name(_S5_, Package(4){0,0,0,0})`) gives `Some((0, 0))`; with `0A 05 0A 05` values `Some((5, 5))`; with `01` (`OneOp`) `Some((1, …))`; with a `\` (`5C`) or `^` (`5E`) prefix before `_S5_`, the same.
  - `s5_not_found`: no `_S5_`; `_S5_` not followed by `12`; a package cut short: all `None`.
  - `s5_never_panics`: every prefix of the found table, and 10 000 random 64-byte tables from a fixed seed, return without panicking.
- [ ] **Step 2: Run** `cargo test -p sumi-acpi --offline`. Expected: FAIL (no `sleep_control`, `find_s5`).
- [ ] **Step 3: Implement** `Fadt::sleep_control` and `find_s5`. `find_s5` scans for `_S5_` preceded by `08` (or `08 5C`, `08 5E`), then `12`, a PkgLength (1–4 bytes, lead byte's bits 7–6 give the extra bytes), the element count, then two values each `00`, `01`, `0A n` (`FF` = `Ones` refused). No indexing that can panic (`get`).
- [ ] **Step 4: Run** the crate's tests and clippy. Expected: PASS.
- [ ] **Step 5: Commit** `feat(acpi): find the PM1 control blocks and the S5 sleep type`.

### Task 2: The power authority and `system_power` (kernel)

**Files:**
- Modify: `crates/sumi-abi/src/lib.rs` (rights, constants, the syscall number, its tests), `kernel/src/object/authority.rs`, `kernel/src/object/mod.rs`, `kernel/src/object/wait.rs` (the new variant in each exhaustive match), `kernel/src/user/mod.rs` (`init_bootstrap`, `test_hooks::power_authority`), `kernel/src/user/syscalls/mod.rs` and a new `kernel/src/user/syscalls/power.rs`, `kernel/src/arch/x86_64/acpi.rs` (`init_power`, `power_off`), `kernel/src/arch/x86_64/reset.rs` (`restart_tagged(tag)`; `restart()` keeps `panic`), `kernel/src/object/ioport.rs` (`reserve_power_ports`), `user/sumi-rt/src/lib.rs` (`system_power`), the `std` port's syscall list if it mirrors `sumi-abi` (`grep -rn SYS_PROCESS_INFO` to find every list)

**Interfaces:**
- Consumes: Task 1's `sleep_control`, `find_s5`.
- Produces: `power_authority` in init's bootstrap; `sumi_rt::system_power`.

- [ ] **Step 1: Write the failing tests.**
  - `sumi-abi`: `power_right_and_all` (`rights::ALL == (1 << 15) - 1`, `POWER_AUTHORITY_RIGHTS == rights::POWER`), the syscall-number uniqueness test the crate has extended to 79.
  - ktests: `acpi_s5_found` (`acpi::sleep_state()` is `Some` with `pm1a_cnt == 0x604` and S5 type `(0, 0)` on q35); `system_power_refuses` (a channel handle: `WrongType`; the authority duplicated by the test hook with `rights::READ` only: `AccessDenied`; `op = 3`: `Invalid`; none returns); `power_authority_only_in_init_bootstrap` (`init_bootstrap` holds exactly one `PowerAuthority`, rights `POWER`, named `power_authority`); `power_ports_reserved` (through the hardware authority's test hook, an `IoPorts` over `0x604..0x606` and over `0xB2..0xB3` is refused as a reserved range is today, and `0x600..0x604` still works).
- [ ] **Step 2: Run** `cargo test -p sumi-abi --offline` and `cargo xtask ktest acpi_s5_found` (and the other two). Expected: FAIL.
- [ ] **Step 3: Implement.**
  - `acpi::init` calls `init_power(rsdp)` after `init_reset`: keeps `SleepControl` and the S5 type in a `spin::Once` (maps the DSDT with `bytes(dsdt, len)` reading its header's length first) and logs the `acpi` line.
  - `acpi::power_off() -> ()` (returns only if the machine did not turn off): the `SCI_EN`/`SMI_CMD` step with a 1 s `SpinDeadline`, then the PM1 writes, then `pause` 1 s.
  - `syscalls/power.rs`: checks as spec §7.2, logs, `interrupts::disable()`, `smp::stop_other_cores()`, then `acpi::power_off()` + the halt line + `hlt` loop, or `reset::restart_tagged("power")`.
- [ ] **Step 4: Run** the ktests, then one full `cargo xtask test` (init ignores the new bootstrap handle until Task 8: unclaimed, closed with the bootstrap). Expected: PASS.
- [ ] **Step 5: Commit** `feat(kernel): the power authority and system_power, ACPI S5 and restart`.

### Task 3: The schedule and the wire (`sumi-power`, `sumi-proto`)

**Files:**
- Create: `crates/sumi-power/{Cargo.toml,src/lib.rs,src/tests.rs}` (add to the root `Cargo.toml`'s `members` and `default-members`)
- Modify: `crates/sumi-proto/src/{lib.rs,screen.rs,tests.rs}`, create `crates/sumi-proto/src/power.rs` and `crates/sumi-proto/src/lifecycle.rs`

**Interfaces:**
- Produces: every name under "Protocols" and "Schedule" in Fixed names.

- [ ] **Step 1: Write the failing tests.**
  - `sumi-proto`: round trips of `Schedule`, `Cancel`, `Stop`, `Notice`, `Broadcast`; a `Schedule` whose message is over `MESSAGE_MAX` or not UTF-8 fails to decode; a `Broadcast` over 512 bytes fails.
  - `sumi-power`:
    - `schedule_then_tick`: `schedule(PowerOff, 900, "m", 0)` gives `Due::Notice { kind: NOTICE_SCHEDULED, deadline_ns: 900 s, .. }`; `next_deadline()` is 300 s (the 10-minute reminder); ticks at 300 s, 600 s, 840 s give reminders; at 900 s `Due::Stop(PowerOff)` and `stopping()`.
    - `reminders_only_ahead`: `schedule(_, 120, …)` reminds only at 60 s left; `schedule(_, 0, …)` gives the notice and `next_deadline() == Some(now)`.
    - `replace`: a second `schedule` replaces the first (new deadline, new notice).
    - `cancel_nothing_pending` → `Refused::NothingPending`; `cancel` of a pending one → `Due::Notice { kind: NOTICE_CANCELLED, .. }` and `pending()` is `None`.
    - `cancel_after_stop_is_busy` and `schedule_after_stop_is_busy` → `Refused::Busy`.
    - `delay_over_a_week` → `Refused::Invalid`.
    - `clean_message_cases`: `"a\x1b[2Jb"` → `"a?[2Jb"`; `"\u{9b}x"` → `"?x"`; `"  a \t\n b  "` → `"a b"`; 201 bytes → `Invalid`; 66 `'€'` (198 bytes) kept whole; `"\x07\x07"` → `"??"`.
- [ ] **Step 2: Run** `cargo test -p sumi-proto -p sumi-power --offline`. Expected: FAIL.
- [ ] **Step 3: Implement.** `sumi-power` depends on `sumi-proto` (for the `NOTICE_*` constants) and nothing else; times are `u64` nanoseconds of the monotonic clock passed in.
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS.
- [ ] **Step 5: Commit** `feat(power): the shutdown schedule and its wire formats`.

### Task 4: Configuration rules and the supervisor's `stop_all`

**Files:**
- Modify: `crates/sumi-config/src/{lib.rs,session_view.rs,tests.rs}`, `crates/sumi-supervise/src/{lib.rs,tests.rs}`, `user/conf/services.conf`, `user/testconf/login.conf`, `user/testconf/kura.conf`

**Interfaces:**
- Produces: `Node::stop_wait_s`, `DEFAULT_STOP_WAIT_S`, `POWER_NODE`, `POWER_NODE_HOLDER`, `NOTICE_NODE`, `session_view::ROOT_EXTRA`, `Supervisor::stop_all`.

- [ ] **Step 1: Write the failing tests.**
  - `sumi-config`: `stop_wait_parsed` (absent → 2; `20` → 20; `0`, `121`, `x` refused with the line number); `supervisor_stop_wait_worked_out` (five children of 2, no line → 11; a nested supervisor counts its own worked-out value); `supervisor_stop_wait_covers_children` (`stop_wait = 10` over those five refused, 12 accepted); `devd_covers_its_drivers` (over the shipped `services.conf` and `drivers.conf`: `devd`'s `stop_wait` ≥ the drivers' sum + 1); `power_node_rules` (a `publish` at `/admin/power` or inside it refused; `ns = /admin/power` on a node not named `privd` refused; `ns = /admin` or `/` refused for any node, as for the storage node); `notice_node_kept_by_none` (any `ns` keep at or inside `/admin/display/notice` refused); `session_keep_lacks_power` (`KEEP` holds no path at or inside `POWER_NODE`; `ROOT_EXTRA == [POWER_NODE]`); `shipped_configs_check` (the existing test over the shipped files stays green with the new lines).
  - `sumi-supervise`: `stop_all_reverse` (three running children → `[2, 1, 0]`); `stop_all_skips_waiting` (child 1 `Waiting` → not listed, and `tick` after `stop_all` returns no `Start`); `stop_all_then_exit_is_quiet` (`exited(0, Crash, …)` after `stop_all` returns `[]` and the state is `Stopped`); `stop_all_after_escalation` (returns `[]`).
- [ ] **Step 2: Run** `cargo test -p sumi-config -p sumi-supervise --offline`. Expected: FAIL.
- [ ] **Step 3: Implement**, and edit the configurations (spec §8): `privd`'s `ns` + `/admin/power`; `kurafsd` `stop_wait = 20`; `devd` `stop_wait = 7`, in the shipped `services.conf` (and the test configurations that carry `privd` or `kurafsd`: `login.conf`, `kura.conf`). Each new line gets a comment in the file's style saying why. `dispd`'s `publish` line waits for Task 10 (ruling P1).
- [ ] **Step 4: Run** the host tests and clippy, then one full `cargo xtask test`: `privd`'s view now names `/admin/power`, which nothing binds until Task 8, so check that a keep of an unbound path is accepted by `nsd` at derive time; if it is refused, move `privd`'s `ns` edit into Task 8 and say so in the report. Expected: PASS.
- [ ] **Step 5: Commit** `feat(config): stop_wait, the power node and the notice node`.

### Task 5: The `lifecycle` handle and `Children::stop_all` (`sumi-rt`, `supervisor`, `devd`)

**Files:**
- Modify: `user/sumi-rt/src/supervise.rs`, `user/sumi-rt/src/lib.rs` (`pub mod lifecycle`), create `user/sumi-rt/src/lifecycle.rs`, `user/supervisor/src/main.rs`, `user/devd/src/main.rs`
- Test: `user/testprogs` (a `stopper` test program, below), xtask's services boot

**Interfaces:**
- Consumes: Task 3's `lifecycle::Stop`, Task 4's `Supervisor::stop_all`, `Node::stop_wait_s`.
- Produces: `Running::lifecycle`, `Children::stop_all`, `sumi_rt::lifecycle::{take, watch, read_stop}`.

- [ ] **Step 1: Write the failing test.** A services-boot case: a test configuration subtree (in `user/testconf/services.conf`) with a `supervisor` named `stoptest` (its `stop_wait` worked out: 2 + 2 + 1, + 1 = 6) over two `testprogs` children `stopper` (handles `STOP`: logs `stopper {arg}: stop {reason}` and exits 0) and `deaf` (ignores it, `stop_wait = 1`). A test hook in `selftest` cannot reach `init`'s children, so the case is driven by `stoptest`'s argument `stop_after_ms 2000`: the supervisor calls `Children::stop_all(ctx, ACTION_POWER_OFF)` on itself after 2 s (test argument, as `kurafsd`'s `exit_after_commit`). Expected lines in order: `stopper b: stop 1`, `supervisor` `stopped stopper-b (exited with 0) in`, `deaf did not stop within 1 s; killed`, `stopper a: stop 1`, `stopped stopper-a (exited with 0) in`. Also `stop_all_child_already_gone`: `stopper a` is started with `exit_after_ms 500`, so it has ended (and, `restart = never`, stays down) before the stop, and no line names it during the stop.
- [ ] **Step 2: Run** `cargo xtask test --boots`. Expected: FAIL (no such lines).
- [ ] **Step 3: Implement.**
  - `start_child`: one `channel_create` per instance; the child's end in its bootstrap as `lifecycle`; `Running.lifecycle` keeps the other; closed by `after_exit`.
  - `Children::stop_all(ctx, reason)`: for each index from `Supervisor::stop_all`, `channel_write(lifecycle, Stop)`; wait for `SIG_EXITED` up to `stop_wait_s` (through `ctx.wait` generalised to a signal set, so `init` keeps serving `/boot`; others wait with `wait_one`); `job_kill` at the deadline; `hooks.ended`, `after_exit`; the two log lines.
  - `supervisor`: watches its own `lifecycle` (key outside its children's); on `STOP`, `children.stop_all(&ctx, reason)` and exit 0.
  - `devd`: the same over its drivers.
- [ ] **Step 4: Run** one full `cargo xtask test`. Expected: PASS, and every existing boot still green (children that ignore `lifecycle` are unaffected outside a stop).
- [ ] **Step 5: Commit** `feat(supervise): a lifecycle handle per child and a polite stop_all`.

### Task 6: Every service answers `STOP` (all but `kurafsd`)

**Files:**
- Modify: the main loops of `user-std/consoled`, `user-std/privd`, `user-std/logind`, `user-std/ramfsd`, `user-std/accountd`, `user-std/dispd`, `user/sysfsd`, `user/virtio-blk`, `user/i8042`, `user/rtc`

**Interfaces:**
- Consumes: Task 5's `sumi_rt::lifecycle`.

- [ ] **Step 1: Write the failing tests.** Nothing stops `init`'s tree before Task 8, so the boot check of this task's behaviour is Task 11's ordered `stopped {name} (exited with 0)` lines (a service killed at its deadline fails them). Here the RED is the two host-testable decisions: `privd`'s `pending_answered_unavailable_on_stop` (every request it holds is answered `UNAVAILABLE`) and `logind`'s `sessions_ended_on_stop` (every session's job is in the list to kill).
- [ ] **Step 2: Run** the `user-std` host tests for `privd` and `logind`. Expected: FAIL.
- [ ] **Step 3: Implement** spec §6.5's table for each program: watch `lifecycle` on the program's port under a key of its own; on `STOP` do the row and `exit(0)`. `virtio-blk` answers the requests it holds before exiting.
- [ ] **Step 4: Run** the host tests and one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(services): every service stops on STOP`.

### Task 7: `kurafsd`'s last commit

**Files:**
- Modify: `user-std/kurafsd/src/main.rs`, `user-std/kurafsd/src/decide.rs`, possibly `crates/sumi-kurafs-serve` (a `Fs::close` if the commit path needs one)

**Interfaces:**
- Consumes: Task 5's `lifecycle`.
- Produces: the lines `pool closed clean at commit {n}`, `closing the pool failed: {error}`, `pool in RAM dropped`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-kurafs-serve` on `SimDisk`): `stop_after_answered_write_is_committed` — a write answered, then the close path: the pool reopened from the sim disk holds the write; `close_with_nothing_changed_writes_nothing` (no new commit number).
  - `kurafsd`'s `decide` tests: `commit_interval_arg` (`["commit_interval_s", "3600"]` → 3600 s; `0`, a missing number and a non-number are exit 2, as a bad argument is today; combined with `exit_after_commit`).
  - The boot check is Task 11's `shutdown` boot (its RED takes this task's handler out); this task's RED is the host tests.
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs-serve --offline`. Expected: FAIL.
- [ ] **Step 3: Implement.** The argument replaces the interval `Fs::commit_due` uses (log nothing extra). On `STOP`: stop waiting on client connections (requests already drained are answered first), commit if `Fs` has changes (the commit already ends with `FLUSH`), log, exit 0; the RAM pool logs `pool in RAM dropped`.
- [ ] **Step 4: Run** the host tests and one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(kurafsd): a last commit on STOP`.

### Task 8: `init`: the power node, the schedule, the stop, the power-off

**Files:**
- Modify: `user/init/src/main.rs`, `user/sumi-rt/src/serve.rs` (`Server::add_node`, checked by this task's boot step), `user-std/privd/src/program.rs` (`root_view` keeps `ROOT_EXTRA`), `docs/hierarchy.md` (`/admin/power`)

**Interfaces:**
- Consumes: Tasks 2, 3, 4, 5.
- Produces: `/admin/power` bound before any child starts; the `init` lines of Fixed names.

- [ ] **Step 1: Write the failing test.** A login-boot step (it already logs `shelltest` in and runs `sudo`): `sudo ls /admin > /tmp/w1.out` lists `power` (`checker  w1.out: power`), and `ls /admin > /tmp/w2.out; echo $? >> /tmp/w2.out` without `sudo` does not reach it (`w2.out` holds no `power`; the existing view tests show `/admin` absent from a session). Host: `privd`'s `root_view_keeps_power` over its keep-list builder.
- [ ] **Step 2: Run** `cargo xtask test --boots` and the `privd` host test. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - Take `power_authority` from the bootstrap (missing: log `no power authority: shutdown will fail` and go on).
  - Bind `/admin/power` (channel pair; the server end through `Server::add_node`; the client end `ns::bind(admin_client, POWER_NODE, …)`) before `children.start`. The `Boot` handler routes the new node's connections to the power protocol; a request's sender comes from the message's kernel stamp.
  - The handler decodes `Schedule`/`Cancel`, calls `sumi_power::Schedule`, logs with the request's stamp, answers the status, and acts on the returned `Due`.
  - One timer keyed `POWER_TIMER_KEY` armed at `next_deadline()`.
  - `Due::Notice` → open `NOTICE_NODE` in `admin_client`'s view, write `Notice`, close (1 s deadline, `notice not shown: {why}` on failure; until Task 10 this logs that line).
  - `Due::Stop(a)` → spec §6.4 steps 1–5: `children.stop_all(&ctx, a)` then `system_power`.
- [ ] **Step 4: Run** one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(init): the power node, the shutdown schedule and the stop`.

### Task 9: `shutdown`, `poweroff`, `reboot`

**Files:**
- Create: `user-std/tools/src/bin/{shutdown.rs,poweroff.rs,reboot.rs}`, `user-std/tools/src/power.rs` (the shared command line and the call)
- Modify: `user-std/tools/src/{lib.rs,specs.rs}`, xtask's image lists that place tools in `/sys/bin` (find where `sudo` is listed)

**Interfaces:**
- Consumes: Task 3's `power` protocol; `sumi-tz` on the `timezone` line of `/etc/console.conf`, read by the tool itself; `TZ` is ignored (spec §5.1).
- Produces: `tools::power::{Request, parse(args: &[String], now_unix: i64, zone: &sumi_tz::Rule) -> Result<Request, String>}` with `Request::Schedule { action, delay_s, message, at_unix }` / `Request::Cancel { message }`.

- [ ] **Step 1: Write the failing tests** (`tools` host tests): `parse_now` (`["now"]` → delay 0), `parse_default` (`[]` → 60 s, power off), `parse_plus` (`["+5","bye","now"]` → 300 s, message `"bye now"`), `parse_reboot` (`["-r","now"]`), `parse_h_is_poweroff`, `hhmm_later_today` (14:00:00 CET, `"14:05"` → 300 s), `hhmm_now_is_tomorrow` (14:05:30, `"14:05"` → 86 370 s), `hhmm_across_dst` (`CET-1CEST,M3.5.0,M10.5.0/3`, the night of 29 Mar 2026 at 01:00 local, `"03:30"` → the instant of 03:30 CEST, 1 h 30 min of real time), `message_without_time_refused` (`["bye"]` → `invalid time: bye`), `cancel_with_message`, `k_refused`, `plus_over_a_week_refused` (`+10081`), `poweroff_operand_refused`, `tz_ignored` (the zone comes only from the `console.conf` text handed to the reading function, whatever `TZ` holds).
- [ ] **Step 2: Run** the `tools` host tests. Expected: FAIL.
- [ ] **Step 3: Implement** `parse`, then the Sumi side: open `POWER_NODE` (`NOT_FOUND` → `shutdown: run it with sudo`, exit 1), send, map the reply (spec §5.1's messages and exit codes), print the schedule line with `date`'s format. `poweroff`/`reboot` are `parse` with fixed arguments.
- [ ] **Step 4: Run** the host tests and one full `cargo xtask test` (the image gains three files). Expected: PASS.
- [ ] **Step 5: Commit** `feat(tools): shutdown, poweroff and reboot`.

### Task 10: `dispd`'s countdown and broadcasts; `consoled` shows them

**Files:**
- Modify: `user-std/dispd/src/{program.rs,status.rs,state.rs}` (+ a `program/notice.rs` beside `prompt.rs`), `user-std/consoled/src/program.rs` (or its screen-message handler), the configurations' `dispd` `publish` line (`notice:/admin/display/notice`), `docs/hierarchy.md` (`/admin/display/notice`)

**Interfaces:**
- Consumes: Task 3's `Notice`, `Broadcast`; Task 8 sends.
- Produces: the `dispd` and `consoled` lines of Fixed names.

- [ ] **Step 1: Write the failing tests** (`dispd` host tests): `countdown_text` (deadline 14:05 CET, 4 min 32 s left → right part contains `⏻ off 14:05 · 4:32`; 2 h 3 min left → `· 2:03`; reboot → `↻ reboot`); `countdown_warn_last_minute` (the span's colour is `STATUS_WARN` at 59 s); `broadcast_texts` (the three texts of spec §9 for power off and reboot, with and without a message, exactly); `going_down_fronts_the_log` (the state's front becomes `LOG_SCREEN`).
- [ ] **Step 2: Run** the `dispd` host tests. Expected: FAIL.
- [ ] **Step 3: Implement.** The `notice` node accepts an open of `""` (as `marks`); a `Notice` updates the pending countdown, sends `Broadcast` to screens 1–5, logs; a one-second timer runs only while a countdown shows. `consoled` writes a `Broadcast`'s text into its terminal as output, a blank line before and after, and logs.
- [ ] **Step 4: Run** the host tests and one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(dispd): the shutdown countdown and broadcast lines`.

### Task 11: The `shutdown` and `shutdown-cancel` boots

**Files:**
- Modify: `xtask/src/qemu.rs` (`Step::Ends { within_s: u64 }`: met when QEMU exits by itself with status 0 within that many seconds of the steps before it; any other exit or a timeout fails), `xtask/src/image.rs` (`Ramdisk::LoginShutdown`: `login.conf` with `args = commit_interval_s 3600` on `[service kurafsd]`, made by xtask, never a second file in `testconf`), `xtask/src/main.rs` (the two boots, by `login_persist_boot_check`'s mechanism, on `LoginShutdown`)

**Interfaces:**
- Consumes: everything above.

- [ ] **Step 1: Write the boots** exactly as spec §10 "Boots" says, with `Step::Ends { within_s: 90 }` closing boot 1 of `shutdown` and the `shutdown-cancel` boot. The ordered `Expect`s of the stop name every direct child of the login configuration in reverse order (`checker` and `verifytest` first, killed or exited). A host test for `Ends` in `qemu.rs`'s tests (a fake child that exits 0 meets it; exit 1 fails; no exit times out).
  With `commit_interval_s 3600` only the last commit (or 64 changing calls, which the steps after `echo kept > ~/sd` do not reach) can write `~/sd`, so the timer cannot be what saved it. A host test for `LoginShutdown`'s derived configuration (it parses, `check`s, and differs from `login.conf` only in that line).
- [ ] **Step 2: Show the RED:** with `kurafsd`'s `STOP` handler commented out (killed at its deadline), boot 2 fails at `cat ~/sd`. Revert.
- [ ] **Step 3: Run** one full `cargo xtask test`. Expected: PASS, the two boots under 80 s each (split `shutdown-cancel` if not).
- [ ] **Step 4: Commit** `test(shutdown): a clean shutdown keeps unsynced writes; cancel, refusal and reboot`.

### Task 12: Docs and the close

**Files:**
- Modify: `docs/invariants.md` (section 17, O1–O6 as spec §11, each with *Where* and *Checked by* naming the functions and tests above; the "As of" line), `docs/hierarchy.md` (checked), the spec (a section 14 "Changed by the build" for every departure), this plan's "Rulings made during the build" and "Minors left", `docs/superpowers/plans/2026-12-14-sumi-phase10-followups.md` (a "Shutdown" section: polite stop for user programs, `\_PTS`/AML, the power button, polite restarts)

- [ ] **Step 1: Write** the above.
- [ ] **Step 2:** The controller runs three full `cargo xtask test`s on the final tree after the final review's fix wave.
- [ ] **Step 3: Commit** `docs(shutdown): invariants O1–O6, hierarchy, rulings, follow-ups`.

---

## Rulings this plan makes

- **P1.** `dispd`'s `publish` line lands with Task 10, not Task 4, so no boot between them publishes a node nobody serves.
- **P2.** `Children::stop_all` waits through `ctx.wait` generalised to a signal set, so `init` serves `/boot` during the stop exactly as during a start.
- **P3.** The `stoptest` subtree of Task 5 proves the order and the deadline in the services boot, before any service handles `STOP`.

## Rulings made during the build

- Integrated the two boot stages and the existing desktop protocol.
  `b9075de4` preserves the shutdown history and incorporates the pending
  supervisor and power work.
- `159dc61f` adds the three tools and `9b9c0689` the display notices.
  The absolute port deadline replaces a separate timer object.
- `c00299c9` adds the authenticated menu and app negotiation.
  `be15373d` extends the panel clock and prevents expired votes from
  committing a shutdown.
- `a8450361` adds the console and graphical checks. `7971d731` tests
  an actual warm restart and a second login in interactive QEMU's mode.
- The delayed-commit image derives directly from the login archive.
  Only its first-stage configuration changes. The test checks that
  `verifytest` exited normally before stop and that the live checker
  reached its deadline.


## Verification record

The [desktop release review](../../desktop-release.md#shutdown-integration-on-the-kura-branch)
records the host, kernel and guest checks. An isolated negative control
also verified that an ignored stop loses the unsynced file. The no-pool
handler can stop without opening a filesystem. No user disk or account
seed was used by the automated boots.

## Minors left

See [Shutdown follow-ups](2026-12-14-sumi-phase10-followups.md#shutdown)
for console job shutdown, the greeter, hardware coverage and restarts.
