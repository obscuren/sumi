# Sumi hardening before phase 7: design

Status: draft for the owner · 2026-12-07. Implements the four decisions the owner made on the phase 6 final review's design agenda (follow-ups file, "Phase 7: consoles", items a–d). Tags as in the other specs: **[decided]** the owner's decision; **[proposal]** my call, open to correction; **[builder]** left to the plan.

## 1. Why, and what done looks like

Phase 6 left four holes that only a hostile program can open. Nothing on main runs one today, since every program comes from the ramdisk. Phase 7 brings a shell, and with it programs the system did not choose, so the holes close first.

Done means:
- each hole has a test that builds the attack and shows it fails;
- `docs/invariants.md` states each new rule with its test;
- `cargo xtask test` is green;
- the phase 6 boot checks still pass unchanged in what they check.

Non-goals:
- accounts, login, the privilege service and its prompt (they come with the accounts talk);
- the console;
- any new user-visible feature.

Anti-goal: a fix that moves the cliff instead of removing it (a bigger number with the same failure behind it).

## 2. Handles: 64-bit values [decided]

**Problem.** A handle value is `(generation << 13) | (slot + 1)` in a `u32`: 19 bits of generation, so a slot retires after about 524 000 reuses. One client sending garbage messages with 16 handles each retires a server's whole table in about 134 M messages.

**Design.**
- `Handle` becomes `u64`: the low 16 bits hold `slot + 1`, the next 47 the generation, and bit 63 is always clear [decided: 64-bit; 47 rather than 48 bits is the coordinator's ruling at planning, so a handle value is always a non-negative system call result and the existing "negative is an error" rule stays]. `HANDLE_TABLE_MAX` stays 4096; the 16 bits leave room to raise it later without another ABI change.
- Retirement stays, unchanged in meaning, as a backstop: at a million messages a second one group of 16 slots lasts about 4.5 years, and the whole table centuries.
- Everything that carries a handle value widens: syscall arguments and returns (already `u64` registers), message handle arrays (`*const u64`, at most 16, so 128 bytes), spawn arguments, `channel_create`'s output pair, every `sumi-rt` wrapper, `sumi-proto` and `sumi-ns` and every user program.
- A slot's stored generation becomes `u64`.
- This lands first, before anything else in this spec, and before the std port and the C library exist [decided].

**Tests.**
- The ABI host tests of `Handle::new`, `slot`, `generation` move to the new layout; 0 is still never valid.
- The kernel ktests keep stale values dead across reuses, and retirement still works with the limit forced low through the existing test hook.
- A boot runs a client that sends a server many 16-handle garbage messages and then shows the server still opens new connections. It does not have to reach the old 134 M cliff; it proves the server's own handling closes what it gets.

## 3. No user-controlled work with interrupts off [decided]

**Problem.** A timer's fire and an interrupt object's post run `notify` in interrupt context.
- `notify` restarts its walk from the head after each batch of 16 posts, about n²/32 list steps for n observations.
- A port whose last reference drops there frees its whole user-packet queue with interrupts off.
- Inserting a timer into a core's sorted queue is O(n) with interrupts off.
- With today's 24 MiB caps one program can stall a core for about 2 × 10^8 steps.

How others do it: Zircon's timer interrupt queues a DPC that signals the timer later; Linux defers to softirqs and threaded handlers; seL4 bounds every stretch with interrupts off.

**Design.**
1. **Deferred work** [decided]. Each core gets a kernel thread at the top priority, the *deferred-work thread* [builder: the name].
   - The tick only looks at the head of its core's timer queue. If the head is due, it wakes the core's thread. Constant work.
   - A device interrupt bound to an interrupt object masks a level-triggered line (as today), marks the object pending and wakes the thread. Constant work.
   - The thread runs with interrupts on and may be preempted between batches. It takes due timers off the queue in batches, posts their observations, posts pending interrupt objects, and drops what posting upgraded (ports included).
   - Result: no observer list walk and no port teardown ever runs in interrupt context. `notify_from_interrupt_if` and the interrupt-context rules that exist only for it go away; `docs/invariants.md` §7 (locks) is rewritten to match.
2. **Hard limits** [decided; numbers proposal]. Each is an invariant with a test that fills it.
   - At most **1024 live observations per object**, beside today's 64 per handle; past it `wait_async` returns `NoMemory`.
   - At most **4096 queued user packets per port**; past it `port_queue` returns `ShouldWait`. Signal packets need no limit: each is an observation, already counted.
   - At most **1024 timer objects per process**; past it `timer_create` returns `NoMemory`.
3. **The per-core timer queue becomes a binary heap** [decided], O(log n) insert and remove. A timer's place in the heap must stay O(1) to find for cancel and re-arm [builder: an index stored in the timer].
4. **An interrupts-off budget test** [decided]. A ktest fills every limit at once on one timer, one port and one interrupt object, then counts the steps the tick path takes with interrupts off and checks them against a fixed constant [builder: count loop iterations; do not time it, TCG is too noisy].

**Cost accepted.** A timer's packet now arrives one thread switch later, about a microsecond on real hardware.

## 4. Memory: reservations beside caps [decided]

**Problem.** A job limit is a cap, not a reservation. `ma` and `mizu` are never restarted, and they keep their memory only because the caps of everything beside them were picked by hand to sum below the root's pools under QEMU's 512 MiB, which a `sumi-config` host test (`caps_leave_room`) checks. That is fragile, wastes memory on a big machine, and lets one app take its supervisor down.

How others do it:
- seL4 hands out memory up front;
- Genode carves every quota out of its parent's (declined: every server gets harder, idle quota, someone sizes every program);
- Linux cgroups v2 has `memory.max` beside a hard `memory.min`;
- Zircon has no job limits at all.

**Design.**
1. **A job gets a `reserve` beside its `max`** [decided], for frames and kernel bytes (`JobLimits` gains `reserve_frames` and `reserve_kernel_bytes` [builder: names]). Strict: there is no swap to reclaim from.
2. **One accounting rule** [proposal; the kernel algorithm]. For each job, *claimed* is its direct charges plus, for each child, the larger of the child's claimed and the child's reserve.
   - A charge of `a` at job J raises J's claimed by `a`. The rise J passes to its parent is only what J's larger-of goes up by, which is zero while J stays inside its reserve. The walk goes up the tree and stops at the first level where nothing more is passed on.
   - At every level reached, claimed must stay at or under that job's `max`. At the root it must stay under the pool.
   - Creating a job with a reserve is the same walk with the reserve as the amount: it is refused when the reservation does not fit.
   - So a charge inside a job's reserve never fails, nothing else can take reserved memory, and caps may sum past the machine. `usage` still reports real use.
   - O(depth), the shape of today's walk, but under one global leaf lock: a per-level compare-and-swap cannot undo a raise when a higher level refuses [planning].
3. **Who gets a reserve** [decided; numbers builder]: `ma`, `mizu`, `fudebako` and the drivers.
   - `ma`'s is computed from its internal budgets (`sumi-ns`: client handles, node bytes, view sizes) by a host test, so the two cannot drift.
   - `mizu`'s comes from what it measures today, with margin. `mizu` runs in the root job itself, so it cannot have a reserved leaf job: `system` is capped at what the root has left minus `mizu`'s reserve instead [planning].
   - `caps_leave_room` is replaced by a check that the reserves fit.
4. **Caps as fractions** [decided; syntax proposal]: `limits = frames:75% kernel_bytes:50%`, resolved against the parent's cap in force when the job is made. That needs a way to read it [builder: a `job_info` call or an extension of `job_usage`]. Plain numbers keep working.
5. **Each app alone** [decided].
   - Every child of a supervisor already runs in its own job. It now gets a default cap when the config gives none [proposal: 50% of the supervisor's].
   - The supervisor's own process runs in a small leaf job of its own with a reserve, so children that fill the supervisor's cap cannot starve it [proposal: the mechanism].
6. **`ma`'s per-client allowances counted per app** [decided: in this round].
   - Today they are per process, so a program that starts six processes gets six allowances, enough to use up `ma`'s shared pools.
   - Per job alone is escapable: a program holding a job handle makes sub-jobs, each with a fresh allowance.
   - So a job is created either as a new **app** or inside its parent's app. `job_create` gains a flag to start a new app, which needs a new right on the parent job handle (`rights::APP`). Without the flag the new job inherits its parent's app. The root job is an app.
   - An app's id is the id of the job that started it, never reused in a boot. The kernel adds the sender's app id to the message stamp.
   - Supervisors start each child as a new app. Job handles given to children do not carry `APP` unless the configuration says so, so a child cannot mint apps. The phase 7 shell's handle is decided in the console talk.
   - `ma`'s allowances and the shared 64-connections-per-client cap (`sumi_ns::admission`) are keyed by the stamped app id. A pid stays where a process is truly meant.
   - Tests: an app that starts several processes or sub-jobs gets one allowance in total; a child whose job handle lacks `APP` cannot start an app.

## 5. Driver restart is a capability [decided]

**Problem.** Anyone whose namespace has `/svc/devices` may restart any driver. The owner ruled out a uid-0 check: the design does not hide powers behind root (desktop design §8.12, A3).

**Design.**
1. `fudebako` splits its protocol [decided]:
   - `/svc/devices` keeps `List` and live status, for anyone whose view has it;
   - the control protocol (`Restart`, later `Stop`) moves to a separate path, `/admin/devices` [planning: not `/svc/devices-admin`, since every view that keeps `/svc` would include it], that no view in the normal configuration includes.
   - `fudebako` never looks at user ids: holding the connection is the permission.
2. **Narrow grants** [proposal: built now so the privilege service has them ready]. On the control connection, `Grant { name, action }` returns a new channel that can do exactly that action to that driver, once. A second use, or any other action, is refused.
3. The test configuration gives `/admin/devices` to the test that kills a driver mid-I/O, and adds a check that a grant works once and then refuses.
4. The privilege service, its policy file and its prompt arrive with accounts. Until then the normal configuration can restart drivers only by rebooting, which nothing needs yet.
5. A new invariant: services decide by capability; only the privilege service (when it exists) decides by user and group. The file system's owner/group/mode checks are the planned exception.

## 6. Order and documents

1. Handles (§2): first, it touches everything.
2. Deferred work, limits and the timer heap (§3).
3. Reservations, fractional caps, per-app caps (§4).
4. The devices split (§5).
5. Final whole-branch review; `docs/invariants.md`, the services and security specs and the follow-ups file amended as built.

The branch is `hardening`, from the phase 6 tip; merging to `main` and pushing need the owner.
