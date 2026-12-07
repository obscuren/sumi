# Sumi Hardening (before phase 7) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the four holes only a hostile program can open (handle-table wear, user-controlled work with interrupts off, memory a neighbour can take, driver restart open to anyone), each with a test that builds the attack, before phase 7 runs programs the system did not choose.

**Architecture:**
- **Handles (Task 1):** handle values become `u64` (16 bits of `slot + 1`, 48 of generation) across the ABI, the kernel, `sumi-rt` and every program, in one commit, because the tree does not build half-converted.
- **Interrupts-off work (Tasks 2–4):** the per-core timer queue becomes an intrusive binary heap; a per-core deferred-work thread takes over everything the tick and device interrupts used to do beyond constant work; hard limits bound every list the thread walks, and a ktest counts the steps the tick path takes.
- **Memory (Tasks 5–7):** jobs gain a reserve beside their cap, accounted by the spec's "claimed" walk; jobs belong to *apps*, and the app id rides in every message stamp so `ma` and every service count client allowances per app; configs gain reserves and `%` caps, supervisors get a default 50% child cap and a reserved leaf job of their own.
- **Devices (Task 8):** `fudebako` splits read-only `/svc/devices` from a control connection published where no normal view reaches, with one-shot grants.
- Task 9 amends the documents no earlier task owns. Each task updates `docs/invariants.md` for the rules it changes.

**Tech Stack:** Rust 1.98 stable (no nightly), x86_64, QEMU q35 `-smp 4` TCG. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-07-sumi-hardening-design.md`. Every [decided] and [proposal] item is approved by the owner. One owner ruling made after the spec replaces §4.6's "per job": **budgets are counted per app** (Task 6 has the design; the coordinator amends the spec text). Also read: the "Phase 7: consoles" design agenda (a)–(d) in `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md`, and `docs/invariants.md` (its own rules: each entry stands alone, names its enforcing function and its test, ends in a status word).

## Global Constraints

All Global Constraints of the phase 4, 5 and 6 plans still apply (MIT; no ambient authority; rights only shrink; out of memory is an error, never a panic, on a user-reachable path; everything is charged to a job; ruling R12: every struct copied to user memory comes from a zeroed byte image whose size a host layout test pins; absolute deadlines; waits never keep an object open; the lock order).

- **Commands.** Host tests: `cargo test` (never `cargo test --workspace`: `sumi-rt` and every user program are target-only); one crate: `cargo test -p <crate>`. Full suite: `cargo xtask test` (about 2 minutes; prints `xtask: all tests passed`). Never wrap `cargo xtask` in an external lock and never run two at once: it locks `target/sumi/xtask.lock` itself.
- **Rust stable only.** British spelling and the existing plain voice in docs and comments.
- **Commits** end with the line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. One commit per task unless a step says otherwise; never push or merge (the owner does).
- **The spec's numbers, verbatim:**
  - a handle value's low 16 bits hold `slot + 1`, its upper 48 bits the generation; `HANDLE_TABLE_MAX` stays 4096; value 0 is never valid;
  - at most **1024** live observations per object (`wait_async` past it: `NoMemory`), and still **64** per handle;
  - at most **4096** queued user packets per port (`port_queue` past it: `ShouldWait`); signal packets are not limited;
  - at most **1024** timer objects per process (`timer_create` past it: `NoMemory`);
  - a supervised child with no frames or kernel-bytes cap gets **50%** of its supervisor's cap in force;
  - fractions are written `frames:75%` (a percentage of the parent's cap in force when the job is made); plain numbers keep working.
- **Anti-goal:** no fix that moves a cliff instead of removing it. A limit added here comes with the error past it and a test that fills it.
- **New ABI** (`sumi-abi`, each with docs in the existing style and a host test pinning it):

| Item | Value |
|---|---|
| `Handle` | `pub struct Handle(pub u64)`; `SLOT_BITS = 16`; `GENERATION_MAX: u64 = (1 << 48) - 1` |
| result convention | a system call result in `-4095..=-1` is an error, anything else a value (`ERROR_CODE_MAX = 4095`, `decode_result`) |
| `SYS_JOB_INFO` | 60: `job_info(job, out: *mut JobLimits) → 0` |
| `SYS_JOB_CREATE` | gains a third argument `flags`; `JOB_NEW_APP: u64 = 1`; unknown bits `Invalid` |
| `rights::APP` | `1 << 12`; `rights::ALL = (1 << 13) - 1`; `APP_JOB_RIGHTS = JOB_RIGHTS \| rights::APP` |
| `JobLimits` | 7 words, 56 bytes: `kernel_bytes, frames, processes, threads, max_priority, reserve_kernel_bytes, reserve_frames` |
| `Stamp` | `pid: u64` @0, `app: u64` @8, `uid` @16, `gid` @20, `ngroups` @24, `groups` @28; 92 bytes of fields, 96 in all |
| `MsgInfo` | `stamp` @0, `bytes` @96, `handles` @100; 104 bytes |
| `SpawnArgs` | `job: u64`, `elf_vmo: u64`, `handles: *const u64`, `out_process: *mut u64` (other fields unchanged) |
| `SpawnIdentity` | `authority: u64` @0, `uid` @8, `gid` @12, `ngroups` @16, `groups` @20; 84 bytes of fields, 88 in all |
| `KERNEL_BYTES_PER_HANDLE_MAX` | 512 (Task 6; see there) |

- **Protocols** (`sumi-proto`): `devices` gains `GRANT` 0x502 and `ACTION_RESTART: u32 = 1`. `dir::Open`'s `on_behalf_of` encodes `pid: u64, app: u64, uid, gid, ngroups, groups` (app added after pid).
- **Paths:** the device-control connection is published at **`/admin/devices`** (not the spec's proposed `/svc/devices-admin`: `apps` and `tests` keep `/svc` whole, and views link kept directories live, so anything bound under `/svc` would be in every app's view).
- **Boot checks match log lines** (tag, substring) as in phase 6; every new `selftest` check logs `selftest  <check> passed`, and the services boot fails on `selftest  FAILED`.

## Review Focus

1. **A handle value whose generation reaches bit 63** comes back from a system call as a negative `i64`. It must be taken as the handle, never as an error. Test: `handle_values_past_bit_63_are_results` (host) and `high_generation_values_survive_the_result_path` (ktest), Task 1.
2. **A timer re-armed or cancelled after the tick marked it due but before the deferred-work thread delivered it** must post nothing for the old deadline. Test: `stale_fire_after_deferral`, Task 3.
3. **A port whose last handle closes while the deferred-work thread is in the middle of posting to it** must be torn down in thread context, with every observation and user packet freed and charged back. Test: `port_closed_mid_batch`, Task 3.
4. **A reserved job whose processes have all exited** keeps its reserve claimed at its parent until the job itself is destroyed, and then gives back exactly the reserve. Test: `reserve_released_with_the_job`, Task 5.
5. **A `%` cap below a parent whose own limit is "none beyond the parent's" (`u64::MAX`)** resolves against the cap in force up the chain, never against `u64::MAX`. Tests: `percent_resolves_against_the_cap_in_force` (host, Task 7) and `job_info_reports_cap_in_force` (ktest, Task 5).

---

### Task 1: 64-bit handle values

**Files:**
- Modify: `crates/sumi-abi/src/lib.rs` (`Handle`, `decode_result`, syscall docs, `SpawnArgs`, `SpawnIdentity`, the layout tests); `kernel/src/object/handle.rs` (slot generation `u64`, tests); `kernel/src/user/syscalls/{mod.rs,channel.rs,process.rs}` (8-byte handle arrays, `handle_arg`, a `result_to_rax` helper out of `dispatch`); `kernel/src/user/{mod.rs,process.rs}` (test programs that parse handle values); `user/sumi-rt/src/{lib.rs,ns.rs,call.rs,serve.rs,driver.rs,file.rs,supervise.rs}`; `crates/sumi-ns/src/{server.rs,tests/*.rs}`; `crates/sumi-proto/src/{dir.rs,tests.rs}` where handle values appear; every `user/*/src` and `user/testprogs/src/bin/*.rs` that names a raw value (`grep -rn "Handle(\|AtomicU32\|\[0u32\|\*const u32\|\*mut u32" user crates kernel/src`); `docs/invariants.md`.
- Test: `crates/sumi-abi/src/lib.rs` (host), `kernel/src/object/handle.rs` (ktests), `user/testprogs/src/bin/selftest.rs` (new check).

**Interfaces:**
- Produces (`sumi-abi`):
  - `Handle(pub u64)`, `Handle::new(slot: u32, generation: u64) -> Option<Handle>`, `slot(self) -> Option<u32>` (low 16 bits; 0 or above 4096 is `None`), `generation(self) -> u64`.
  - `pub const ERROR_CODE_MAX: u64 = 4095;` `pub fn decode_result(raw: i64) -> Result<u64, Error>`: `Err(Error::from_code(raw).unwrap_or(Error::Invalid))` for `raw` in `-4095..=-1`, else `Ok(raw as u64)`. Why: a generation of 2^47 or more sets bit 63, so "negative is an error" no longer holds; the smallest such value as `i64` is below −61 440, far from the error range.
  - `channel_create`'s `out` is `*mut [u64; 2]`; `channel_write`'s `handles` `*const u64`; `channel_read`'s `handles_out` `*mut u64`; `SpawnArgs` and `SpawnIdentity` as in Global Constraints.
- Produces (kernel): `handle_arg(value: u64) -> Result<Handle, Error>` accepts any `u64` (a value with no valid slot is `BadHandle` at lookup); `fn result_to_rax(result: Result<u64, Error>) -> i64` (the end of `dispatch`), whose doc states the new convention.
- Produces (`sumi-rt`): every wrapper takes and returns `Handle(u64)`; `check` calls `sumi_abi::decode_result`; `PANIC_LOG` and `ns::ROOT` become `AtomicU64`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-abi`): `handle_encoding_is_stable` moves to the new layout: `Handle::new(0, 0) == Some(Handle(1))`, `Handle::new(0, 1) == Some(Handle(0x1_0001))`, `Handle::new(37, 1234)` gives back `(Some(37), 1234)`, `Handle::new(4096, 0)` and `Handle::new(0, GENERATION_MAX + 1)` are `None`, `Handle(0).slot()` and `Handle(0x1001).slot()` are `None`, `Handle::new(4095, GENERATION_MAX).unwrap().0 == 0xFFFF_FFFF_FFFF_1000`.
  - Host, Review Focus 1, `handle_values_past_bit_63_are_results`: for `h = Handle::new(0, GENERATION_MAX).unwrap()`, `(h.0 as i64) < -(ERROR_CODE_MAX as i64)` and `decode_result(h.0 as i64) == Ok(h.0)`; `decode_result(-4) == Err(Error::BadHandle)`; `decode_result(-4095) == Err(Error::Invalid)`; `decode_result(-4096) == Ok((-4096i64) as u64)`.
  - Host: the layout tests of `SpawnArgs` (job @0, elf_vmo @8, handles @16) and `SpawnIdentity` (offsets above, size 88, `from_bytes` round-trips a value with `authority = 0x1122_3344_5566_7788`).
  - ktest `generation_passes_19_bits` (handle.rs): `set_generation(0, 1 << 19)`; the value at that generation names the object; close it and the next insert into slot 0 has generation `(1 << 19) + 1` (under the old layout the slot was retired here).
  - ktest, Review Focus 1, `high_generation_values_survive_the_result_path` (handle.rs): `set_generation(0, GENERATION_MAX)`, insert; `h.0 >> 63 == 1`; `decode_result(result_to_rax(Ok(h.0))) == Ok(h.0)`; `handle_arg(h.0) == Ok(h)` and the table's `get(h, 0)` succeeds; closing it retires the slot (`slot_is_retired_when_its_generation_runs_out` keeps its shape with `u64`).
  - `selftest` check `garbage_handles` (spec §2's boot test), after `quota_keeper`: on `env.view` (a connection to `ma`), 4096 times: write a 16-byte message with ordinal 0xDEAD and 16 duplicates of `env.log` (rights `WRITE | TRANSFER`), then wait for and read the reply, which must be status `UNSUPPORTED` (`sumi_ns::server` answers an unknown ordinal under a valid header that way, crates/sumi-ns/src/server.rs `_ =>` arm, and closes the 16 handles first). Afterwards `ns::open(env.view, "/svc/echo", ..)` succeeds and an `Echo` of `b"after garbage"` comes back. Logs `selftest  garbage_handles passed`.
- [ ] **Step 2:** Run `cargo test -p sumi-abi`. Expected: FAIL (the old layout).
- [ ] **Step 3: Implement** as in Interfaces, everywhere at once. Each `[u8; 4 * N]` handle buffer in the kernel becomes `[u8; 8 * N]` read with `u64::from_ne_bytes`; the dispatch comment "a 32-bit handle … so they stay non-negative" is replaced by the convention. `sumi-ns`'s `OWN_HANDLES` comment loses "slots the kernel retires … can still fill it" only in Task 9 (it stays true as a backstop).
- [ ] **Step 4:** Run `cargo test`, then `cargo xtask test`. Expected: `xtask: all tests passed`; the services boot log shows `selftest  garbage_handles passed`.
- [ ] **Step 5: Invariants.** H3: a value is `slot + 1` in its low 16 bits and a 48-bit generation; retirement stays as a backstop (about 9 years per 16-slot group at a million messages a second); add `generation_passes_19_bits`, `high_generation_values_survive_the_result_path`, `selftest` `garbage_handles` to *Checked by*. Remove the "Handle-slot retirement" open gap and the retirement caveats in H3 and N7. New entry after H7, **H8. A system call result in −4095..−1 is an error; anything else is a value**, *Where:* `decode_result` crates/sumi-abi, `result_to_rax` kernel/src/user/syscalls/mod.rs; *Checked by:* the two Review Focus 1 tests. **tested**
- [ ] **Step 6:** Commit (`feat: 64-bit handle values`).

### Task 2: The per-core timer queue becomes a binary heap

**Files:**
- Modify: `kernel/src/sched/timer.rs` (the queue, its module docs, tests), `docs/invariants.md`.

**Interfaces:**
- Consumes: nothing new.
- Produces (`sched::timer`), same callers as today:
  - `TimerNode` gains `parent`, `left`, `right: *mut TimerNode` (replacing `prev`/`next`) and `seq: u64`; `TimerQueue` holds `root: *mut TimerNode`, `len: usize`, `next_seq: u64`.
  - `TimerQueue::insert(&mut self, node: *mut TimerNode)` and an internal `remove_node(&mut self, node: *mut TimerNode)`, both O(log n); `peek_deadline(&self) -> Option<u64>` (O(1)); `expire` keeps its signature and pops the minimum while it is due. `remove`, `disarm`, `arm`, `take_as_tick`, `queued_on` keep their signatures.
- **Decision (spec [builder] "a timer's place in the heap"):** an *intrusive* heap, not an array with a stored index. The node is already part of its timer (or on its waiting thread's stack), so the node pointer is the O(1) place, and neither `block_on` nor the tick ever allocates or fails (an array would have to grow).

- [ ] **Step 1: Write the failing tests** (in `sched::timer::tests`, on a private `TimerQueue::new(0)` with stack nodes; nothing is queued on a real core):
  - `heap_orders_by_deadline_then_arrival`: insert deadlines `[50, 10, 30, 10, 20]` (two 10s in that order); `expire(u64::MAX, ..)` on thread nodes yields 10 (the first), 10 (the second), 20, 30, 50.
  - `heap_removes_any_node`: 64 nodes with deadlines `i * 7 % 64`; remove every third by pointer; the rest come out sorted; `len` matches at every step.
  - `heap_random_ops_match_a_model`: seeded xorshift, 10 000 operations (insert, remove a random queued node, pop the minimum) against a sorted `Vec<(deadline, seq)>` model; after each, `peek_deadline` equals the model's head and `len` its length.
  - `heap_insert_is_logarithmic`: with 4096 nodes queued, one insert and one `remove_node` each take at most `2 * 13` link steps (a ktest-only `static HEAP_STEPS: AtomicU64` in `sched::timer`, bumped once per link step in `insert` and `remove_node`; Task 4 replaces it with `sched::budget::step()` and this test then reads `budget::measure`).
  - The existing `insert_keeps_deadline_order`, `timer_queue_no_scan`, `early_wake_unlinks_timer`, `stolen_thread_keeps_deadline` keep passing.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL (no `peek_deadline`, no step counter).
- [ ] **Step 3: Implement.** A complete binary tree: position `k` (1-based) is reached from the root by the bits of `k` below its top bit (0 left, 1 right). Insert links the node at position `len + 1`, then sifts up. Removing a node moves the node at position `len` into its place, then sifts up or down. Nodes are moved by relinking (swapping `parent`/`left`/`right` of two nodes and their neighbours), never by copying, because their owners hold pointers to them. Order is `(deadline, seq)`, `seq` from `next_seq` at insert, so equal deadlines leave in the order they came. Rewrite the module docs' "a node is inserted by walking from the tail" paragraph.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** W5 *Where:* `insert`, `remove_node` kernel/src/sched/timer.rs; add `heap_random_ops_match_a_model` to *Checked by*.
- [ ] **Step 6:** Commit (`feat: the per-core timer queue is a binary heap`).

### Task 3: The deferred-work thread

**Files:**
- Create: `kernel/src/sched/deferred.rs`.
- Modify: `kernel/src/sched/{mod.rs,timer.rs}` (the tick, `init`, `init_ap`, the "Locks" comment), `kernel/src/object/{wait.rs,timer.rs,irq.rs,port.rs,job.rs}` (module docs: "Firing from the tick", "Interrupt context", "Delivery", "Dropping what a post upgraded", "Locks"), `docs/invariants.md`.

**Interfaces:**
- Consumes (Task 2): `TimerQueue::peek_deadline`.
- Produces (`sched::deferred`; **name** decided: the *deferred-work thread*, kernel thread name `deferred`, one per core):
  - `pub const DEFERRED_BATCH: usize = 16;`
  - `pub fn create(cpu: u32)`: called by `sched::init` (core 0, beside the reaper) and `sched::init_ap` (each other core, after its idle thread); makes the core's thread at `KERNEL_PRIORITY` and places it on that core. It is not pinned: it works on core `cpu`'s queue and pending list by index, so it is correct wherever it runs.
  - `pub fn kick(cpu: u32)`: interrupt context; sets the core's pending flag and wakes its thread (one waiter on the core's own `WaiterList`). Constant work.
  - `pub fn queue_irq(cpu: u32, irq: Arc<Irq>)`: interrupt context; pushes onto the core's pending-interrupt list (an `IrqSpinLock`ed array of `DEVICE_VECTORS` slots: no allocation), then `kick`. Called only when the `Irq`'s own `pending` flag went from false to true, so an object is listed at most once and a dropped duplicate `Arc` is never the last.
  - The thread's loop: block until pending; then repeatedly, with interrupts on between batches: under core `cpu`'s timer-queue lock take at most `DEFERRED_BATCH` due nodes (waking thread nodes there, as `expire` does now; timer nodes copied out as `Fired`), release the lock, deliver the fired timers; when nothing is due, pop pending interrupt objects one at a time and deliver each. Everything it upgraded or popped is dropped by it, in thread context.
- Produces (`sched::timer`): `TimerQueue::take_due(&mut self, now: u64, wake: impl FnMut(&Thread), fired: &mut [Option<Fired>; DEFERRED_BATCH]) -> bool` (true if more are due) replaces `expire`; Task 2's heap tests call `take_due` in a loop where they called `expire`.
- Produces (ktest only, `sched::deferred::tests`): the *test gate*. `pub fn hold_before_deliver(cpu: u32)` makes that core's deferred thread stop after its next `take_due` (or interrupt pop), before delivering; `pub fn wait_held(cpu: u32)` returns once it has stopped there; `pub fn release(cpu: u32)` lets it go on. One `AtomicU8` state per core; the thread spins with `sched::yield_now` while held, so nothing else on the core starves.
- Changes (objects):
  - `sched::tick`: `wake_expired` becomes "`if peek_deadline() <= now { deferred::kick(this core) }`".
  - `timer::fire` runs in the deferred thread; its notify is `notify_unlocked_if`.
  - `Irq::fire` (interrupt context) masks a level line, counts, asserts, sets `pending` and calls `queue_irq`; new `Irq::deliver(&self)` (thread) clears `pending`, then `wake_all` and `notify_unlocked_if(SIG_SIGNALED, ..)`. X6's ordering (count before assert, clear before take) is unchanged.
  - `ObserverList::notify_from_interrupt_if` is deleted; `ObserverList::notify` asserts interrupts are on.
  - `Drop for Port`, `Drop for Timer`, `Drop for Irq` assert interrupts are on, in all builds (L5's "ktest builds only" gap closes).

- [ ] **Step 1: Write the failing tests.**
  - `tick_only_kicks` (sched): with a hook counting what the tick does, a tick with a due head calls `kick` once and wakes no thread and fires no timer itself; a tick with nothing due does neither.
  - `timer_posts_with_interrupts_on` (timer.rs): a test-only hook in `ObserverList::notify` records `interrupts::are_enabled()`; a timer with one observation fires; the recorded value is `true` and the packet arrives.
  - `irq_posts_from_the_deferred_thread` (irq.rs, MSI self-IPI as `msi_irq_self_ipi` does, on a vector it allocates; never 0x40, 0x42 or 0xc8): the observation's packet arrives, posted with interrupts on, and a second interrupt before the thread runs is counted (`ack` returns 2) and listed once.
  - Review Focus 2, `stale_fire_after_deferral`: arm a timer with an observation, let its deadline pass with the deferred thread held at a test gate (after `take_due`, before `deliver`), `timer_set` it 1 s ahead, open the gate: no packet within 100 ms and `SIG_SIGNALED` clear. Same with `timer_cancel`.
  - Review Focus 3, `port_closed_mid_batch`: 64 timers due at once, each observed on one port that also holds 100 user packets; hold the deferred thread at the gate after its first batch, close the last port handle, open the gate. No `Port::drop` assert fires, and the job's usage returns to where it started.
  - `irq_closed_while_pending` replaces `irq_closed_while_handler_holds_it`: an interrupt arrives, the last handle closes before the thread delivers; the `Irq` drops in the thread (its `Drop` assert holds), the vector is free again.
  - Every existing test of interrupt-context delivery (`grep -n "from_interrupt\|interrupt context\|hold_after_assert\|deliver_held" kernel/src/object`) is moved to the deferred path and keeps its assertion.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces. Rewrite the "Locks" sections in `wait.rs` and `sched/mod.rs` (they say the same thing): no observer list, port queue, timer lock or waiter list but the deferred thread's own is taken in interrupt context; a job's lists lock is no longer taken in interrupt context; the tick takes only its timer queue's lock (to peek) and the deferred thread's waiter list; a device interrupt takes the I/O APIC lock (masking), the irq table (to look up) and the pending list.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.**
  - New **S13. Each core has a deferred-work thread at level 32, and interrupts do only constant work.** The tick looks at its queue's head and kicks the thread; a device interrupt masks, counts, asserts, lists its object once and kicks. Waking waiters, posting observations, firing timers and dropping ports, timers and interrupt objects happen only in that thread, interrupts on, at most `DEFERRED_BATCH` due nodes per hold of a queue lock. *Where:* `deferred::kick`, `queue_irq`, the loop; `tick` sched/mod.rs; `Irq::fire`. *Checked by:* `tick_only_kicks`, `timer_posts_with_interrupts_on`, `irq_posts_from_the_deferred_thread`, `stale_fire_after_deferral`, `port_closed_mid_batch`. **tested**
  - L5 rewritten: no last reference to anything is dropped in interrupt context; ports, timers and interrupt objects assert it in their `Drop` (all builds).
  - L6 rewritten to match the new "Locks" sections (item 6 loses its interrupt-context sentence).
  - W2, W6, X6, X7 lose "interrupt handlers and the timer tick included" / "from the tick"; X7's "the interrupt path never allocates" gains *Checked by* `irq_posts_from_the_deferred_thread` only for the listing (still not asserted).
  - Open gaps: the W3 line about copying with interrupts off stays; "Interrupt-context `notify` cost (W2)" becomes "closed by S13 and Task 4's limits".
- [ ] **Step 6:** Commit (`feat: per-core deferred-work thread; interrupts do constant work`).

### Task 4: Hard limits and the interrupts-off budget

**Files:**
- Create: `kernel/src/sched/budget.rs` (ktest-only step counters).
- Modify: `kernel/src/object/{wait.rs,port.rs,timer.rs}`, `kernel/src/user/{process.rs,syscalls/port.rs}`, `crates/sumi-abi/src/lib.rs` (docs of `SYS_WAIT_ASYNC`, `SYS_PORT_QUEUE`, `SYS_TIMER_CREATE`; constants), `user/testprogs/src/bin/{port_rules.rs,timer_rules.rs}`, `docs/invariants.md`.

**Interfaces:**
- Consumes (Task 3): `deferred`, `DEFERRED_BATCH`, the test gate.
- Produces (`sumi-abi`, documented limits): `OBSERVERS_PER_OBJECT: usize = 1024`, `PORT_USER_PACKETS_MAX: usize = 4096`, `TIMERS_PER_PROCESS: usize = 1024`. (`OBSERVERS_PER_HANDLE` stays 64, kernel-side as now.)
- Produces (kernel):
  - `ObserverList` keeps `live: usize` under its lock (armed or posted, port alive); `observe` returns `NoMemory` when it is at `OBSERVERS_PER_OBJECT`, checked under the same lock as the per-handle count.
  - `Port::queue_user` returns `ShouldWait` when the port holds `PORT_USER_PACKETS_MAX` user packets (a count kept in `Queue`).
  - `Process` gains `timers: Arc<TimerCount>` (`TimerCount(AtomicUsize)`); `Timer::new(job: &Arc<Job>, count: &Arc<TimerCount>) -> Result<Arc<Timer>, Error>` takes one (`NoMemory` at `TIMERS_PER_PROCESS`) and holds it until the timer dies, wherever its handles went.
  - `sched::budget` (ktest only): `fn step()` adds one to the running core's counter; `fn measure<R>(f: impl FnOnce() -> R) -> (R, u64)`; `max_hold() -> u64`, the most steps between taking and releasing any one `IrqSpinLock` in the deferred thread since `reset_max_hold()`. `step()` is called once per loop iteration in: the tick path, `Irq::fire`, `TimerQueue::{insert,remove_node,take_due}`, `ObserverList::notify`'s walk, `Port::post`.
  - Budgets (decided: count loop iterations, never time, since TCG is too noisy): `TICK_STEP_BUDGET = 8`, `IRQ_STEP_BUDGET = 8`, `DEFERRED_HOLD_BUDGET = 1024 + 64` (one walk of a full observer list, plus a heap operation).

- [ ] **Step 1: Write the failing tests.**
  - `port_rules` additions: 4096 `port_queue`s succeed, the 4097th is `ShouldWait`; after one `port_wait`, one more `port_queue` succeeds. 17 duplicates of one timer handle with 64 `wait_async` each: the first 1024 succeed, the 1025th (on the 17th handle) is `NoMemory`; after closing one duplicate, `wait_async` on the 17th succeeds.
  - `timer_rules` addition: 1024 `timer_create`s succeed (beside the ones it already holds: count them first), the next is `NoMemory`; closing one lets one more be made; a timer moved to another process through a channel still counts for its creator.
  - ktest `observers_per_object_capped` (wait.rs): the same as the `port_rules` case on a channel end, with the job's usage back to the start once everything is closed.
  - ktest `interrupts_off_budget` (budget.rs): build every limit at once: one process with 1024 timers due at the same instant on this core, one of them observed 1024 times (16 handles × 64) on one port that already holds 4096 user packets; one MSI interrupt object observed 1024 times. Then: `measure` one tick: steps ≤ `TICK_STEP_BUDGET`; `measure` the self-IPI's handler: ≤ `IRQ_STEP_BUDGET`; let the deferred thread drain: `max_hold() ≤ DEFERRED_HOLD_BUDGET`; all 2048 signal packets arrive (keys distinct); usage returns to the start after closing everything.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** W2 adds "at most 1024 per object"; new **W7. A port holds at most 4096 user packets** (`queue_user` port.rs; `port_rules`) **tested**; new **W8. A process has at most 1024 timer objects alive** (`Timer::new`; `timer_rules`) **tested**; new **L7. The work any stretch with interrupts off does is bounded by a constant, whatever users hold** (the tick ≤ 8 steps, a device interrupt ≤ 8, a deferred-thread lock hold ≤ 1088; `interrupts_off_budget`) **tested**. Remove the "Interrupt-context `notify` cost" open gap.
- [ ] **Step 6:** Commit (`feat: hard limits on observations, packets and timers; interrupts-off budget test`).

### Task 5: Job reservations and `job_info`

**Files:**
- Create: `user/testprogs/src/bin/job_rules.rs` (registered like the other ring-3 rule tests: `TEST_JOB_RULES_ELF`, `ktest!(job_rules_hold)`, an entry in `xtask/src/user.rs`).
- Modify: `kernel/src/object/job.rs` (accounting, module docs, tests), `kernel/src/user/syscalls/{job.rs,mod.rs}`, `crates/sumi-abi/src/lib.rs` (`JobLimits`, `SYS_JOB_INFO`, the `job_create` and `job_usage` docs), `user/sumi-rt/src/lib.rs`, every `JobLimits { .. }` literal (`grep -rln "JobLimits {" kernel crates user`), `docs/invariants.md`.

**Interfaces:**
- Produces (`sumi-abi`): `JobLimits` with `reserve_kernel_bytes: u64` and `reserve_frames: u64` (names decided), 0 meaning none; `UNLIMITED` has both 0. `job_usage` reports them as 0. `SYS_JOB_INFO` (60): `job_info(job, out: *mut JobLimits)`, `job` needs `MANAGE`; writes the **caps in force** (each of `kernel_bytes`, `frames`, `processes`, `threads` the lowest of the job's own and every ancestor's, so the root's pools at the top; `max_priority` the effective ceiling) and the job's own two reserves. Errors as `job_usage`'s. `job_create`: `Invalid` if a reserve exceeds the job's own cap for that kind; `NoMemory` if the reservation does not fit (as below).
- Produces (kernel, `Job`):
  - `reserve: [u64; KINDS]` (0 for processes and threads), `claimed: [AtomicU64; KINDS]` beside `usage`.
  - The accounting rule (spec §4.2, exactly): *claimed* is a job's direct charges plus, for each child, the larger of the child's claimed and the child's reserve. A charge of `a` at J raises J's claimed by `a`; J passes up only what `max(claimed, reserve)` rises by; the walk stops at the first level where nothing is passed. At every level reached, claimed must stay ≤ that job's limit (the root's limit is the pool). Creating a job with reserve R is the same walk starting at the parent with amount R; dropping it walks R back down. `usage` is still raised and lowered on every level to the root (real use, what `job_usage` reports).
  - **Decision (concurrency):** the claimed walk is not lock-free. Today's per-level compare-and-swap cannot undo a `max()` delta when a later level refuses (another charge may have moved the level in between). So every raise and lower runs under one leaf `IrqSpinLock<()>` (`job::ACCOUNTS`): a check pass, then an apply pass, so nothing ever needs undoing. O(depth ≤ 32) under it; nothing is taken under it.
  - `fn raise_claimed(&self, kind: ChargeKind, amount: u64) -> Result<(), Error>`, `fn lower_claimed(&self, kind: ChargeKind, amount: u64)` (private; under `ACCOUNTS`); `pub fn caps_in_force(&self) -> JobLimits`; `#[cfg(feature = "ktest")] pub fn claimed(&self) -> JobLimits`.
  - `Job::new_child(parent: &Arc<Job>, limits: JobLimits) -> Result<Arc<Job>, Error>` keeps its signature (Task 6 adds the app flag).
- Produces (`sumi-rt`): `job_info(job: Handle) -> Result<JobLimits, Error>`.

- [ ] **Step 1: Write the failing tests** (ktests in `job.rs`; R = reserve):
  - `charge_inside_reserve_never_fails`: parent P (frames cap 100); child A (R 30), child B (no reserve); B charges until `NoMemory` and gets exactly 70; A then charges 30 frames, all succeed; A's 31st is `NoMemory`.
  - `claimed_passes_only_the_excess`: P unlimited, A (R 10) below it: P's claimed frames rise by 10 at A's creation; A charges 4: P's claimed unchanged, A's 4; A charges 10 more: P's claimed +4; usage of P is 14 throughout as real use.
  - `reserve_refused_when_it_does_not_fit`: P frames cap 50 with 40 charged; creating a child with R 20 is `NoMemory`, and P's claimed and usage are unchanged.
  - `reserve_above_its_cap_is_invalid`: `frames: 10, reserve_frames: 11` is `Invalid`.
  - `caps_may_sum_past_the_pool`: two children of the root, each with frames cap = the root's pool, are both created.
  - Review Focus 4, `reserve_released_with_the_job`: A (R 30) spawns `exit_zero`, which exits: P's claimed still includes 30; drop A's last reference: P's claimed and usage are back to the start.
  - `concurrent_charges_keep_claimed_exact`: 4 kernel threads, each 10 000 charge/release pairs of random sizes at four jobs in a tree with reserves; afterwards every claimed and usage is back to its start, and no charge inside a reserve failed.
  - Review Focus 5 (kernel half), `job_info_reports_cap_in_force`: root → J1 (frames 1000) → J2 (unlimited) → J3 (frames 600): `caps_in_force()` of J2 has frames 1000, of J3 600, kernel bytes the root's pool for all.
  - `job_rules` (ring 3): `job_info` of a fresh job matches what `job_create` was given, capped by its parent; `job_create` with `reserve_frames` over its cap is `Invalid`; with a reserve larger than the parent has left, `NoMemory`; `job_info` with a `READ`-only duplicate is `AccessDenied`; `job_usage` writes 56 bytes and leaves the 57th byte of its buffer alone.
  - Existing `charges_reach_ancestors`, `limit_fails_cleanly`, `sibling_unaffected` keep passing.
- [ ] **Step 2:** Run `cargo xtask test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces. Rewrite job.rs's "Accounting" module docs (claimed, reserve, the lock).
- [ ] **Step 4:** Run `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** J1 rewritten for claimed and the lock; new **J9. A charge inside a job's reserve never fails, and no other job can take reserved memory** (`raise_claimed`, `new_child` job.rs; the reservation ktests above) **tested**; new **J10. `job_info` reports the caps in force** (`caps_in_force`; `job_info_reports_cap_in_force`, `job_rules`) **tested**; L6 item 6 adds `ACCOUNTS` as a leaf.
- [ ] **Step 6:** Commit (`feat: job reservations beside caps; job_info`).

### Task 6: Apps: the app id in the stamp, per-app allowances

**Owner ruling (binding, replaces spec §4.6's "per job"):** plain per-job counting is escapable (a program holding a job handle makes sub-jobs, each with a fresh allowance), so allowances are counted per **app**. A job is created either as a new app or inside its parent's app; the app id is the id of the job that started the app.

**Files:**
- Create: `user/testprogs/src/bin/opener.rs` (test ramdisk only, `xtask/src/user.rs`).
- Modify: `crates/sumi-abi/src/lib.rs` (`rights::APP`, `ALL`, `APP_JOB_RIGHTS`, `JOB_NEW_APP`, `Stamp`, `MsgInfo`, `KERNEL_BYTES_PER_HANDLE_MAX`, layout tests); `kernel/src/object/{job.rs,handle.rs,channel.rs,mod.rs}`; `kernel/src/user/{identity.rs,process.rs,mod.rs,syscalls/job.rs}` (the stamp; init's root handle gets `APP_JOB_RIGHTS`); `crates/sumi-proto/src/{dir.rs,tests.rs}` (`on_behalf_of`); `crates/sumi-ns/src/{lib.rs,server.rs,admission.rs,tests.rs,tests/*.rs}`; `user/sumi-rt/src/{lib.rs,serve.rs,supervise.rs}`; `user/ma/src/main.rs`; `user/mizu/src/main.rs`; `crates/sumi-config/src/{lib.rs,tests.rs}` (the `app` grant); `user/testprogs/src/bin/{job_rules.rs,chan_rules.rs,ns_rules.rs,selftest.rs}`; `docs/invariants.md`.

**Interfaces:**
- Consumes (Task 5): `job_info`, `JobLimits`.
- Produces (`sumi-abi`): as in Global Constraints. `job_create(parent, limits, flags)`: with `JOB_NEW_APP` the parent handle must hold `APP` (`AccessDenied` otherwise, checked after the handle's type and `SPAWN`); the returned handle has `APP_JOB_RIGHTS` if the parent handle held `APP`, else `JOB_RIGHTS`. So a holder without `APP` can never mint an app, however deep it nests jobs. `Stamp::app`: the sending process's app id (0 in a bootstrap message, as its pid is).
- Produces (kernel): `Job::id(&self) -> u64` (from a global counter, the root 1, never reused in a boot); `Job::app(&self) -> u64` (its own id for a new app and the root, else its parent's app); `Job::new_child(parent, limits, new_app: bool)`; `Identity::stamp(&self, pid: u64, app: u64) -> Stamp`.
- Produces (`sumi-proto`): `dir::Open::on_behalf_of` carries `app`.
- Produces (`sumi-ns`), renames that change meaning (pid → app): `PerPid` → `PerApp`; `CONNECTIONS_PER_PID` → `CONNECTIONS_PER_APP` (64); `CLIENT_HANDLES_PER_PID` → `CLIENT_HANDLES_PER_APP` (512); `SCOPE_HANDLES_PER_PID` → `SCOPE_HANDLES_PER_APP` (128); `CLIENT_NODE_BYTES_PER_PID` → `CLIENT_NODE_BYTES_PER_APP` (2 MiB); `Owner { class, app }`, `Budget { .., app, per_app }`, `Payer { pool, app }`; `admission::Admitted::app` (the trusted `on_behalf_of`'s app on `outgoing`, else the stamp's); `Admission::closed(app)`, `count(app)`; new `Admission::adopt(&mut self, app: u64) -> bool`. What still needs a process keeps a pid: `own_pid` (recognising `ma`'s own forwarded opens), `on_behalf_of` naming, log lines.
- Produces (`sumi-ns`, for Task 7): `pub const MA_CAP_FRAMES: u64 = 8192`, `MA_CAP_KERNEL_BYTES: u64 = 8 << 20` and `pub const fn ma_reserve() -> (u64, u64)` (frames, kernel bytes): frames = `ceil((CLIENT_NODE_BYTES + ADMIN_NODE_BYTES + SCOPE_NODE_BYTES) * 8 / 5 / 4096) + 512` (×1.6 for the heap understatement of trust assumption 9; 512 for image, stack and heap base), kernel bytes = `HANDLE_TABLE * KERNEL_BYTES_PER_HANDLE_MAX + (1 << 20)`.
- Produces (`sumi-rt`): `job_create(parent, &limits, flags: u64)`; `serve::Server::adopt(&mut self, end: Handle, app: u64) -> Result<u64, Error>` (serves `end` as an accepted connection counted for `app`; `NoMemory` at its cap); `supervise::start_steps` creates every child's job with `JOB_NEW_APP`, hands a supervisor child `job` with `APP_JOB_RIGHTS`, any other `grants = job` child `JOB_RIGHTS` unless its grants also say `app`.
- Produces (`sumi-config`): `Grant::App`, word `app`; refused (`grant app needs job`) without `job` in the same list. Decided: the config says it this way; `selftest` and `fudebako` get no `app`.
- `mizu`: `system` is made without the flag (the root's app); `ma`'s job with it. Its root handle holds `APP` (init's bootstrap gives `APP_JOB_RIGHTS`).
- `KERNEL_BYTES_PER_HANDLE_MAX = 512`: what one handle `ma` holds may cost its job in kernel bytes (a slot, an observation, half a channel). A ktest checks it; if the ktest fails, raise it to the next power of two and say so in the commit.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-abi`): `stamp_and_msg_info_layout_is_stable` and `msg_info_bytes_have_zero_padding` move to the new offsets (tail padding bytes 92..96 zero; `MsgInfo::default().to_bytes() == [0; 104]`); `rights` test: `APP == 1 << 12`, `ALL == (1 << 13) - 1`.
  - Host (`sumi-proto`): `on_behalf_of` round-trips `app`; every truncation is still `BAD_MESSAGE`.
  - Host (`sumi-ns`): `one_app_gets_one_allowance` (admission): opens stamped with pids 10 and 11, both app 7: 64 in all are admitted, the 65th `NoMemory` whichever pid sends it; app 8 is unaffected. `views_and_handles_are_counted_per_app` (caps): two pids of one app share `CLIENT_HANDLES_PER_APP` and the per-app views cap. `ma_reserve_covers_its_budgets`: `ma_reserve().0 * 4096 >= (CLIENT_NODE_BYTES + ADMIN_NODE_BYTES + SCOPE_NODE_BYTES) * 8 / 5`, `ma_reserve().1 >= HANDLE_TABLE as u64 * KERNEL_BYTES_PER_HANDLE_MAX`, and both are within `MA_CAP_FRAMES`, `MA_CAP_KERNEL_BYTES`. The existing per-pid tests are renamed and keyed by app.
  - Host (`sumi-config`): `app_grant_needs_job`; `shipped_configs_load` pins that no shipped node has `app`.
  - ktest `apps_follow_the_flag` (job.rs): root's app is 1 and its id; A = child(root, new_app) has `app() == A.id()`; B = child(A, not new) has `app() == A.id()`; ids never repeat over 1000 creations.
  - ktest `stamp_carries_the_app` (channel.rs): a process spawned into B writes a message; its stamp's `app == A.id()` and `pid` is its pid.
  - ktest `per_handle_bound_holds` (handle.rs): `size_of::<Slot>() as u64 + OBSERVER_BYTES + CHANNEL_BYTES / 2 <= KERNEL_BYTES_PER_HANDLE_MAX` (with the kernel's own constants for a channel pair's core).
  - `job_rules` additions: `job_create(own_job, &limits, JOB_NEW_APP)` with a handle lacking `APP` is `AccessDenied`; without the flag it succeeds and the new handle lacks `APP` (`handle_duplicate(new, APP_JOB_RIGHTS)` is `AccessDenied`); `flags = 2` is `Invalid`.
  - `selftest` check `app_allowance` (after `echo_call`): spawn `opener` twice from `/boot/bin/opener`, each into its own job made below `env.job` (no flag: both inside selftest's app). The first opens `/svc/echo` until `NoMemory` or 100 opens, keeps them, and writes its count to `report`; then the second does the same. Expect the first count ≤ 64 and the second 0 (selftest closes its own echo connections first). Then close the first's `report` (it exits, closing everything) and the second, run again, gets at least 1. Also `job_create(env.job, &limits, JOB_NEW_APP)` is `AccessDenied` (selftest's `job` has no `APP`). Logs `selftest  app_allowance passed`.
  - `opener` (bootstrap `debug_log`, `ns`, `report`): opens `/svc/echo` with `ns::open` until an error or 100, writes the count as a little-endian `u32` on `report`, then waits for `PEER_CLOSED` on `report` and exits 0.
- [ ] **Step 2:** Run `cargo test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, then `cargo xtask test`. Expected: PASS, with `selftest  app_allowance passed`.
- [ ] **Step 5: Invariants.**
  - New **J11. Every job belongs to an app; only a handle with `APP` starts a new one.** (`job_create` syscalls/job.rs, `Job::new_child`; `apps_follow_the_flag`, `job_rules`, `selftest` `app_allowance`) **tested**.
  - New **I-entry in §2 Identity: the stamp carries the sender's app** (`Identity::stamp`; `stamp_carries_the_app`) **tested**.
  - N5 and N7 say "per app" (with the renamed constants); the serving helper's 64 is per app (N5); H2 notes that `APP` is granted only with the parent handle's `APP`.
- [ ] **Step 6:** Commit (`feat: apps: the app id in the stamp; allowances per app`).

### Task 7: Reserves and fractional caps in the configuration; supervisors' own leaf jobs

**Files:**
- Create: `user/testprogs/src/bin/hog.rs` (test ramdisk only).
- Modify: `crates/sumi-config/src/{lib.rs,tests.rs}` (`Amount`, `Limits`, the grammar, constants, `caps_leave_room` replaced; dev-dependency on `sumi-ns`), `crates/sumi-config/Cargo.toml`, `user/sumi-rt/src/supervise.rs` (`start_steps`), `user/mizu/{Cargo.toml,src/main.rs}` (`MA_LIMITS`, `system`'s cap), `user/conf/{services.conf,drivers.conf}`, `user/testconf/services.conf`, `user/testprogs/src/bin/selftest.rs` (`frames_cap`, new check), `xtask/src/{main.rs,user.rs}`, `docs/invariants.md`.

**Interfaces:**
- Consumes: `job_info` (Task 5); `JOB_NEW_APP`, `APP_JOB_RIGHTS`, `sumi_ns::{ma_reserve, MA_CAP_FRAMES, MA_CAP_KERNEL_BYTES}` (Task 6).
- Produces (`sumi-config`):
  - `pub enum Amount { Exact(u64), Percent(u8) }` (1..=100; `0%` or more than `100%` is an error). `Limits { kernel_bytes, frames, reserve_kernel_bytes, reserve_frames: Option<Amount>, processes, threads, max_priority: Option<u64> }`. New items `reserve_frames:N|P%`, `reserve_kernel_bytes:N[K|M]|P%`.
  - `Limits::to_job_limits(&self, in_force: &JobLimits, default_share: Option<u8>) -> JobLimits`: a percentage is `floor(in_force × p / 100)` of the same kind (in `u128`); a missing `frames` or `kernel_bytes` takes `default_share` of `in_force` when given, else `u64::MAX`; missing reserves are 0.
  - `pub const DEFAULT_CHILD_SHARE: u8 = 50;` `SELF_RESERVE_FRAMES: u64 = 512`, `SELF_RESERVE_KERNEL_BYTES: u64 = 1 << 20`; `MIZU_RESERVE_FRAMES: u64 = 2048`, `MIZU_RESERVE_KERNEL_BYTES: u64 = 4 << 20` (measured today: about 520 frames and under 1 MiB, so about 4× margin).
  - `Config::check` refuses an exact reserve above an exact cap on the same node.
- Produces (`sumi-rt::supervise::start_steps`), the steps for a child node:
  1. `in_force = job_info(ctx.job)`; `J = job_create(ctx.job, &node.limits.to_job_limits(&in_force, Some(DEFAULT_CHILD_SHARE)), JOB_NEW_APP)`.
  2. If the node is a supervisor or has `grants = job`, a leaf `L = job_create(J, &JobLimits { reserve_frames: SELF_RESERVE_FRAMES, reserve_kernel_bytes: SELF_RESERVE_KERNEL_BYTES, ..UNLIMITED }, 0)`; the child's process is spawned into `L` and `L`'s handle closed after the spawn; its `job` handle names `J`. Otherwise it is spawned into `J`. `Running::job` stays `J` (killing `J` ends `L`).
- `mizu`: `MA_LIMITS` takes `MA_CAP_*` and `ma_reserve()`; `system` is made with `frames` and `kernel_bytes` = `job_info(root)` − `job_usage(root)` − `MIZU_RESERVE_*`. **Decision:** `mizu` runs in the root job itself (`kernel/src/main.rs` spawns it there), so it cannot have a leaf job; capping `system` below what is left gives `mizu` the same guarantee with no kernel special case.
- Configs: `fudebako` gets `reserve_frames:2048 reserve_kernel_bytes:4M` (its own leaf's 512 frames plus its drivers' 576, with margin); `i8042` `reserve_frames:64 reserve_kernel_bytes:256K`; `virtio-blk` `reserve_frames:512 reserve_kernel_bytes:1M`. The comments about caps summing below the root's pools go; `apps`/`tests` keep their caps. Test config adds:
  ```text
  [supervisor hogs]
  parent = mizu
  restart = never
  limits = kernel_bytes:4M frames:4096 max_priority:16

  [service hog]
  parent = hogs
  program = /boot/bin/hog
  restart = never
  limits = frames:100% kernel_bytes:100%

  [service hogcrash]
  parent = hogs
  program = /boot/bin/alwayscrash
  restart = always
  max_restarts = 2
  backoff_min_ms = 500
  ```
- `hog` (bootstrap `debug_log`): makes 64 KiB memory objects until `NoMemory`, then single pages, then channels until `NoMemory`; logs `full at N frames and M channels`; waits forever.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-config`): `limits_take_percentages` (`frames:75% kernel_bytes:50%` parses to `Percent`; `frames:0%`, `frames:101%`, `frames:%`, `max_priority:50%` are errors naming the line); `reserve_items_parse` (`reserve_frames:512 reserve_kernel_bytes:1M`); `exact_reserve_above_cap_is_refused`; Review Focus 5, `percent_resolves_against_the_cap_in_force` (`to_job_limits` with `in_force.frames = 1000`: `75%` gives 750, a missing frames with `Some(50)` gives 500, with `None` gives `u64::MAX`; `in_force.frames = u64::MAX` never appears because `job_info` reports caps in force, so the test also pins `Percent(100)` of 1000 = 1000).
  - Host: `reserves_fit` replaces `caps_leave_room` in `shipped_configs_load`, for both configs, against QEMU's 512 MiB (`ROOT_FRAMES` 98 000, `ROOT_KERNEL_BYTES` 56 MiB, kept from today): `ma_reserve()` + `MIZU_RESERVE_*` + every node's exact reserve + `SELF_RESERVE_*` for every supervisor and `grants = job` node + every driver's reserve ≤ the pools; and for every node with an exact cap, its own leaf's reserve (if any) plus its children's reserves ≤ that cap (else `job_create` of the last child would be refused).
  - Host: `admin_devices_is_in_no_shipped_view` lands in Task 8; nothing here.
  - `selftest` `frames_cap` changes its reference: the cap is `job_info(env.job).frames`, and the check is `cap == tests_cap / 2` (selftest's config gives no frames limit, so it gets the default share of `tests`' 65 536), `frames ≤ cap`, `frames + OTHERS_MAX ≥ cap` with `OTHERS_MAX` = 1024 (only selftest's own leaf now shares that job). Rename the check `default_cap_and_frames_cap`; log line `selftest  default_cap_and_frames_cap passed`.
  - Boot check (the attack "one app takes its supervisor down"), added to `SERVICES_BOOT`: `Seen { tag: "hog", text: "full at" }`, `Seen { tag: "hogs", text: "hogcrash crashed (exited with 1); gave up, escalating" }`, `Seen { tag: "mizu", text: "hogs crashed (exited with 3)" }`; added to `SERVICES_BOOT_FAIL_ON`: `("mizu", "hogs crashed (exited with 101)")`, `("mizu", "hogs crashed (killed")`. With `hog` holding all of `hogs` but the leaf's reserve, `bunchin` still restarts, gives up, stops `hog` and escalates.
- [ ] **Step 2:** Run `cargo test -p sumi-config`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces.
- [ ] **Step 4:** Run `cargo test`, then `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Invariants.** V5 rewritten: **The services that are never restarted keep memory by reservation** (`ma`'s reserve from `ma_reserve()`, `mizu`'s by `system`'s cap, `fudebako` and the drivers by config reserves; caps may sum past the machine); *Checked by:* `reserves_fit`, `ma_reserve_covers_its_budgets`, the reservation ktests; **tested**. New **V6. Each child of a supervisor has a cap (50% of its supervisor's by default), and a supervisor's own process runs in a reserved leaf job** (`start_steps` supervise.rs; `percent_resolves_against_the_cap_in_force`, `selftest` `default_cap_and_frames_cap`, the `hogs` boot check) **tested**. N6 cites `MA_LIMITS` with its reserve. Remove the "Caps, not reservations (V5)" open gap.
- [ ] **Step 6:** Commit (`feat: config reserves and fractional caps; supervisors run in reserved leaf jobs`).

### Task 8: Driver restart is a capability

**Files:**
- Modify: `user/fudebako/src/main.rs` (module docs, `Control`), `crates/sumi-proto/src/{devices.rs,tests.rs}`, `crates/sumi-config/src/{lib.rs,tests.rs}` (node pairs in a service's `publish`), `user/sumi-rt/src/supervise.rs` (node pairs before the bare path), `user/conf/services.conf`, `user/testconf/services.conf`, `user/testprogs/src/bin/selftest.rs`, `docs/invariants.md`.

**Interfaces:**
- Consumes (Task 6): `Server::adopt`.
- Produces (`sumi-proto::devices`): `GRANT: u32 = 0x502`; `ACTION_RESTART: u32 = 1`; `Grant<'a> { name: &'a str, action: u32 }` (a `Body` like `Restart`); its reply is a status header with one handle on `OK`.
- Produces (`sumi-config`): a service's `publish` may hold node pairs beside at most one bare path: `publish = /svc/devices admin:/admin/devices`. Every path lies inside the parent's bind scope, as today.
- Produces (`supervise::start_steps`): node pairs are published (`Open(name, NODE)` on `outgoing`, then bind) before the bare path binds `outgoing`'s client end.
- Produces (`fudebako`), connection kinds by how they were opened:
  - **List** (an open of `""` on `outgoing`, that is `/svc/devices`): `List` as today; `Restart` and `Grant` are `ACCESS_DENIED`.
  - **Admin node** (`Open("admin", NODE)` on `outgoing`, from its supervisor): accepted as a node connection; opens forwarded on it with path `""` become **Admin** connections; anything else on it is `NOT_FOUND`.
  - **Admin** (`/admin/devices`): `List`, `Restart { name }`, and `Grant { name, action }` (`ACTION_RESTART` only, else `UNSUPPORTED`; an unknown driver `NOT_FOUND`): makes a channel, adopts the server end (`Server::adopt`, counted for the requester's app), replies `OK` with the client end.
  - **Granted**: exactly one `Restart` whose name is the grant's; every other request, and any second request, is `ACCESS_DENIED`. A grant is its own capability: closing the admin connection does not end it.
  - `fudebako` never reads a uid or gid.
- Configs: `fudebako`'s `publish = /svc/devices admin:/admin/devices` in both; test config adds `/admin/devices` to `tests`' and `selftest`'s `ns`.

- [ ] **Step 1: Write the failing tests.**
  - Host (`sumi-proto`): `Grant` round-trips; truncations are `BAD_MESSAGE`; random inputs never panic (the existing 10 000-input loop covers the new decoder).
  - Host (`sumi-config`): `service_publish_takes_node_pairs` (the line above parses to `[("", "/svc/devices"), ("admin", "/admin/devices")]`; two bare paths are refused); `admin_devices_is_in_no_shipped_view`: in the normal config no node's `view_keeps()` covers `/admin/devices` (`/`, `/admin` or the path itself), and only `fudebako` publishes it.
  - `selftest` check `devices_split` (after `devices_list`): on `/svc/devices`, `Restart { "i8042" }` and `Grant { "i8042", ACTION_RESTART }` reply `ACCESS_DENIED`, and `List` still works. Logs `selftest  devices_split passed`.
  - `blk_driver_restart_mid_io` and `driver_restart` open `/admin/devices` instead of `/svc/devices` and otherwise check what they checked.
  - `selftest` check `grant_once` (last): on `/admin/devices`, `Grant { "i8042", ACTION_RESTART }` replies `OK` with one handle; on it `Restart { "virtio-blk" }` and `List` are `ACCESS_DENIED`; `Restart { "i8042" }` is `OK`, and `List` (on the admin connection) shows `i8042` running with a new pid within 10 s; a second `Restart { "i8042" }` on the grant is `ACCESS_DENIED`. Logs `selftest  grant_once passed`.
- [ ] **Step 2:** Run `cargo test`. Expected: FAIL.
- [ ] **Step 3: Implement** as in Interfaces; rewrite `fudebako`'s module docs (item 4).
- [ ] **Step 4:** Run `cargo test`, then `cargo xtask test`. Expected: PASS, including `blk_driver_restart_mid_io passed` (Review Focus 3 of phase 6) and the two new checks.
- [ ] **Step 5: Invariants.** New **D6. Restarting a driver needs the control connection or a grant from it; `/svc/devices` only lists** (`Control` user/fudebako/src/main.rs; `devices_split`, `grant_once`, `admin_devices_is_in_no_shipped_view`) **tested**. New **N10. Services decide by capability; only the privilege service (when it exists) decides by user and group; the file system's owner/group/mode checks are the planned exception** (**convention**; nothing checks it). Trust assumption 14 goes.
- [ ] **Step 6:** Commit (`feat: driver restart is a capability; one-shot grants`).

### Task 9: Documents

**Files:**
- Modify: `docs/superpowers/specs/2026-12-06-sumi-services-design.md` (§11.5 budgets per app, §12.3 limits grammar with reserves and `%`, §13.1 the devices split and `/admin/devices`), `docs/superpowers/specs/2026-12-06-security-ipc-design.md` (the stamp's app id, `rights::APP`, 64-bit handles, the result convention), `docs/superpowers/plans/2026-12-06-sumi-foundations-followups.md` (agenda (a)–(d) marked built with commit hashes; anything left moved on with a reason), `docs/invariants.md` (the "As of" line, the Open gaps sweep, the Words list: *app*, *reserve*, *deferred-work thread*), `crates/sumi-ns/src/{lib.rs,server.rs}` comments that still say retired slots can fill `ma`'s table (now a 9-year backstop).
- Do not edit `docs/superpowers/specs/2026-12-07-sumi-hardening-design.md` (the coordinator amends it).

- [ ] **Step 1:** For each spec section above, write what was built, in the existing voice, citing the task's commit.
- [ ] **Step 2:** Run `cargo test` and `cargo xtask test` once more. Expected: `xtask: all tests passed`.
- [ ] **Step 3:** Check every invariant entry touched on this branch names an enforcing function that exists (`grep` each) and a test that exists (`grep -rn "<test name>" kernel crates user xtask`).
- [ ] **Step 4:** Commit (`docs: hardening as built`).

---

**After Task 9:** the spec's §6.5 final whole-branch review (requesting-code-review against `main`), then hand back to the owner for merging and pushing.
