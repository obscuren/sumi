# Sumi phase 4 design: security model, handles and IPC

Status: approved by the owner (2026-12-06). The approach (A), the trust model, root with SIP, and jobs in phase 4 are owner decisions (2026-12-06).
Related documents:
- OS design: `2026-12-06-os-design.md`, §5.2–5.4.
- Desktop design: `2026-12-06-desktop-design.md`, §9.2, §9.4, §9.7 and §10.
- Open phase-4 follow-ups: `../plans/2026-12-06-sumi-foundations-followups.md`.

Tags used below: [decided] is the owner's decision; [proposal] is the designer's proposal; [builder] is left to the builder; [as built] records what a later build changed or settled (added after it, with the design and commit it came from).

## 1. Intent and why

The owner wants a proper permission model, designed in from the start.

**Threats it must stop** [decided]
- **Attacks from outside.** Anything that reaches in over the network must land in a small isolated part of the system, not in the user's session or the kernel.
- **Programs stealing secrets.** A program the user runs, or something it pulls in, must not be able to take SSH keys, tokens or other secrets and send them off. Examples: an npm package under Claude Code, or a hostile page in the browser.

**The model fits how the owner works** [decided]
- They use the shell heavily, so day-to-day behaviour is **Unix-style**.
- Protection comes from three things together:
  - a small set of areas even root cannot touch;
  - secrets that are never plain files;
  - a handle-based kernel underneath, so narrowing a program is possible whenever it is wanted.

Phase 4 builds the kernel half of this. That means handles with rights, IPC channels, memory objects, and messages stamped with the sender's identity. Every later service enforces its rules on top of these: namespace, filesystem, keyring, `sudo`, login, desktop.

## 2. The security model (system-wide)

### 2.1 Trust model: Unix-style [decided]

- A program the user starts can reach everything the user's account can reach: files, services and the network, the same as on Linux.
- Narrowing is available on request (for example `run --only ~/project claude`), because spawning takes an explicit set of handles (§3.6). Narrowing is never the default.
- Every process has a **user id and groups**. Services enforce Unix-style owner/group/other permissions using the identity the kernel stamps on each request (§3.4).

### 2.2 Root with protected areas, like macOS SIP [decided]

- **What root and `sudo` can do:** what they do on Unix for files, users, services and installing software.
- **What even root cannot do:**
  1. Read or use the keyring's secrets.
  2. Read or write another process's memory, unless it was handed the right (§3.3, `INSPECT`).
  3. Replace the kernel or the boot files while the system runs.
- **Turning the protection off happens only at boot**, through an option in the boot menu, never from a running system. [proposal]
- **Kernel updates** go through an update service that holds the right to write the boot files. [proposal; that right arrives with the filesystem in phase 10]

### 2.3 Secrets live in a keyring service [proposal, owner agreed]

- Keys are not readable files. Programs ask the keyring to *use* a key (sign, decrypt) and never receive the key itself. This is `ssh-agent`, made the only path.
- The keyring arrives in a later phase (services, phase 6+). Phase 4 provides what it relies on: no process can read its memory without `INSPECT` (§3.3).

### 2.4 Privilege changes go through services, not setuid [proposal, owner agreed]

- There are no setuid binaries.
- `sudo` asks a privileged service. The service checks the password and group, then spawns the command with root's identity.
- In the kernel, only a holder of the **identity authority** (§3.5) can create a process with a different identity.

### 2.5 Network exposure [proposal, owner agreed]

- The network stack is its own process and the only holder of the network device. That arrives in phase 11.
- Accepting incoming connections requires a handle that allows it. Nothing listens by default.

## 3. Kernel design for phase 4

### 3.1 Approach: handles with rights, Zircon-style [decided, owner picked A]

Approaches considered:

| | Approach | Trade-off |
|---|---|---|
| **A** | **Per-process handle tables; each handle carries rights; a handle can be duplicated with fewer rights; handles move through channels; an object dies when its last handle closes; peers are notified** | Proven (Fuchsia), simple, fast, and works well across many CPUs. Matches the desktop design's needs closely. "Revoke everything I gave out" is built by services closing their channel ends; there is no kernel-wide revocation. |
| B | Derivation tree with recursive revocation (seL4) | Strongest revocation. Complex, uses more memory, slower, and hard to get right on SMP (phase 5). |
| C | Few kernel objects; services decide by the stamped identity alone (Mach / early Unix) | Smallest kernel. Authority drifts back to "anyone who can name it", which undermines the protected areas of §2.2. |

### 3.2 Kernel objects in phase 4 [proposal]

| Object | What it is | Used for |
|---|---|---|
| **Channel** | A pair of connected ends. Messages are bytes plus handles. | All communication between actors |
| **Memory object** | A set of pages that can be mapped into one or more address spaces | Shared memory, ELF images, framebuffers later |
| **Process** | An address space, a handle table and an identity | Spawning, killing, waiting for exit, inspection |
| **Thread** | A schedulable thread inside a process | Exit codes, joining |
| **Job** | A node in a tree of jobs. Every process belongs to exactly one job. A job carries resource limits, and its holder can list and end everything below it. | Limits per program, per session and per user; `kill`, `top`, End program |
| **Identity authority** | A kernel singleton; holding it allows spawning with any identity | The login, `sudo` and init services |
| **Debug log** | The kernel log as an object; holding it allows writing to the boot log | Replaces today's ambient `debug_write` |

Later phases bring the other objects: interrupt, I/O port range, MMIO region and timer in phase 6. They use the same handle machinery.

### 3.3 Handles and rights [proposal]

- **Handle table.** Each process has a table of handles. A handle is an index into that table and is meaningless in any other process. Every table has a fixed upper limit [builder: e.g. 4096]; reaching it returns an error and never panics.
- **Rights** form a bitmask on each handle. The set is: `READ`, `WRITE`, `MAP`, `EXECUTE` (map as code), `DUPLICATE`, `TRANSFER`, `WAIT`, `INSPECT` (read/write a process's memory and registers), `MANAGE` (kill, suspend), `SPAWN_AS` (on the identity authority). The exact set is [builder] but must include the ones §2 depends on.
- **Duplicate** creates a new handle with the same or fewer rights, never more. It needs `DUPLICATE`.
- **Transfer.** Sending a handle in a message *moves* it out of the sender's table. It needs `TRANSFER`. A channel end without `DUPLICATE` therefore can be moved but not copied (desktop §10, item 2).
- **Close.** Closing the last handle to an object destroys it. For a channel, the peer end gets **peer-closed** (desktop §10, item 3).
- **No ambient authority.** Every system call that acts on an object takes a handle and checks its rights. The calls that act only on the caller itself (exit, yield, close) are the only exceptions.
- **`INSPECT` and the SIP rule.**
  - A spawner receives the new process's handle *with* `INSPECT`, so you can debug what you start.
  - Nothing else grants `INSPECT`. Being root does not grant it.
  - Services that must stay private, such as the keyring, are started by init, which never hands that handle on.
- [as built: hardening spec §2, 12a003b] **A handle value is 64 bits.** Its low 16 bits hold `slot + 1`, the next 47 the slot's generation, and bit 63 is always clear, so a handle returned by a system call is always a non-negative result and the "negative is an error" rule stays (`Handle(pub u64)`, `SLOT_BITS` 16, `GENERATION_BITS` 47). Value 0 is never valid, and any value with bit 63 set names nothing (`BadHandle`). Everything that carries a handle widened with it: system call arguments and results, message handle arrays (`*const u64`, at most 16), `SpawnArgs`, `SpawnIdentity`'s authority, `channel_create`'s output pair, `sumi-rt`, `sumi-proto` and `sumi-ns`. The table still holds at most 4096 handles; 16 bits leave room to raise that without another ABI change. Freeing a slot bumps its generation, and a slot whose generation runs out is retired for good, but only as a backstop: at a million messages a second, each carrying 16 handles its server closes, a group of 16 slots lasts about 4.5 years. Before, with 19 bits of generation, one client could retire a server's whole table in about 134 M garbage messages.
- [as built: hardening spec §4.6, 4defd7e] **A new right, `rights::APP`** (bit 12; `rights::ALL` is now bits 0–12), on a job handle allows `job_create` with `JOB_NEW_APP`, which starts a new *app* (below, §3.5). A job made through a handle with `APP` gets a handle with it (`APP_JOB_RIGHTS`), one made through a handle without it gets `JOB_RIGHTS`, so rights still only shrink. Init's `root_job` carries it.

### 3.4 Channels and the identity stamp [proposal; stamp contents decided]

- **Message.** A message is up to N bytes plus up to M handles [builder: e.g. 64 KiB and 16 handles; desktop §10 item 5 needs several].
- **Queues.** Each channel end has a bounded queue [builder: size]. Sending to a full queue returns an error, or blocks if the call asks to block. The kernel never allocates without bound because of user actions.
- **Stamp.** On every message the kernel writes the sender's **process id, user id, primary group and supplementary groups** into a header the sender cannot write [decided, OS design §5.2, desktop §9.7]. The receiver reads it alongside the payload.
  - [as built: hardening spec §4.6, 4defd7e] The stamp also carries the sender's **app id** (`Stamp { pid: u64, app: u64, uid, gid, ngroups, groups }`, 96 bytes; `MsgInfo` 104). A kernel-sent message carries app 0, as it carries pid 0. Services count their per-client allowances by it, because counted per process they are escapable by starting more processes. `sumi-proto`'s `on_behalf_of` carries the app after the pid. The uid, gid and groups are for the file system's owner/group/mode checks and the coming privilege service only: other services decide by the connection a client holds, never by user or group (hardening spec §5.5; `docs/invariants.md` N10).
- **Call/reply.** There is a synchronous call path: send a message plus a fresh reply channel end, then block for the reply. Its mechanics are [builder].
- **Copying.** Payloads are copied through the kernel. Bulk data travels through memory objects.

### 3.5 Jobs and resource limits [decided: jobs in phase 4; mechanics proposal]

- **The tree.** Jobs form a tree. The kernel creates the root job at boot and hands it to init. Init gives the process service (phase 6) the root job, so that service can reach every process on the system.
- **Spawning needs a job.** Every `spawn` names a job handle, and the child is placed in that job. A job handle with `SPAWN` is required. So creating processes is not ambient, and a narrowed program given no job handle cannot spawn at all.
- **Creating sub-jobs.** A holder of a job handle can create a child job under it.
- **Charging.** Every kernel allocation made for a process is charged to its job and to every ancestor job, and released when the object dies. That covers:
  - handle-table entries;
  - channels;
  - queued messages, including the handles parked inside them;
  - memory-object pages;
  - kernel stacks;
  - page tables.
- **Limits.** A job may set limits on memory, process count and kernel-object count. An allocation that would exceed the limit on the job or on any ancestor fails with an error. When the whole machine is out of memory, allocations also fail with an error, and the kernel never panics.
- **Ending a job.** It ends every process below it.
- **Listing.** A job's processes and child jobs can be listed.
- **Rights on job handles.** Rights on a job handle never include `INSPECT` on the processes found through it. A job handle gives `MANAGE` (end and suspend) and the ability to list. It never gives the right to read memory, so the SIP rule of §2.2 holds.
- **Identity checks on ending a process.** The kernel only checks the job handle. The process service applies the Unix rule on top of that: the same user, or admin, may end a process.
- **Process ids.** They are 64-bit and never reused during a boot, so a stamped pid and `kill <pid>` can never refer to a different, later process.
- **Limits used by phase 4 itself.** Default limits live in init's configuration. Phase 4 needs only the mechanism and a test that one job running out of memory leaves its siblings unaffected.
- [as built: hardening spec §4, 0432fe4, 4defd7e] **Reserves, caps in force, and apps.**
  - A job may hold a **reserve** of frames and of kernel bytes beside its caps (`JobLimits` is 7 words: `kernel_bytes`, `frames`, `processes`, `threads`, `max_priority`, `reserve_kernel_bytes`, `reserve_frames`). A job's claim is its own charges plus, for each child, the larger of the child's claim and its reserve; a charge passes up only what its job's larger-of rises by, under one global leaf lock, and must keep every claim it reaches within that job's cap. So creating a job whose reserve does not fit is `NoMemory`, a charge inside a reserve never fails, nothing else can take reserved memory, and caps may sum past the machine. The reserve is given back when the job is destroyed.
  - **`job_info(job, out)`** (`SYS_JOB_INFO`, 60; needs `MANAGE`) reports the caps in force: for each resource the lowest of the job's own cap and every ancestor's, and the job's own reserves.
  - **Apps.** Every job belongs to an app. `job_create(parent, limits, flags)` with `JOB_NEW_APP` starts a new one (needs `rights::APP` on `parent`), whose id is the new job's id (never reused in a boot); without it the job is in its parent's app; the root job is an app. Supervisors start each child as an app, and the kernel stamps the sender's app on every message (§3.4).

### 3.6 Identity [proposal]

- **Inheritance.** A process's identity is set when it is spawned and never changes afterwards. A child gets its parent's identity unless the spawner holds the identity authority with `SPAWN_AS` and asks for another.
- **At boot.** init runs as user 0 (root) and receives the identity authority. In later phases init passes it only to the services that need it (login, `sudo`).
- **The SIP limit on root.** Being user 0 changes nothing inside the kernel: the kernel checks handles, never user ids. Root's power comes from what services grant to identity 0, and §2.2 lists what they never grant.
- **Turning SIP off at boot.** It is a kernel command-line option, read once at boot [proposal]:
  - When it is set, the kernel creates a **debug authority**: an object that turns any process into a handle *with* `INSPECT`. Init hands it to a debugger service.
  - When it is not set, no such object exists, so nothing on the running system can read another process's memory except a spawner reading its own children.

### 3.7 Spawning, memory objects and waiting [proposal]

- **Spawn.** `spawn(job, elf: memory object, handles: [..], identity?)` creates a process from an ELF image held in a memory object, using `sumi-elf` and today's loader. It passes the initial handles through a bootstrap channel. It returns a process handle and a thread handle. Narrowing is simply passing fewer handles. This is spawn, not fork (OS design §5.4).
- **Memory objects** [desktop §10 item 4]:
  - created with a fixed size;
  - mapped read-only or read-write according to the handle's rights;
  - cannot shrink while mapped anywhere;
  - a writer cannot harm a reader that has the object mapped read-only. The reader may see torn data but never faults because of the writer.
- **Waiting.**
  - Objects have signals: readable, writable, peer-closed, exited.
  - A thread can wait on one handle, or on a set of handles (a port or wait-set [builder]), with a timeout.
  - Waiting is what blocks. Every blocking path re-enables interrupts (§3.8).
- **User threads.** Creating additional threads inside a process is in scope if it costs little [builder]; it is otherwise deferred to phase 5.

### 3.8 Kernel follow-ups this phase must close

These come from `2026-12-06-sumi-foundations-followups.md`, "Phase 4":
- **Interrupts in syscalls.** Syscall bodies must run with interrupts enabled. Blocking IPC requires it. klog must not hold its lock with interrupts off while it draws large outputs.
- **Structured exit status.** Process exit reports *exited(code)* or *killed(reason)*, so a program cannot pass itself off as having been killed.
- **No panics on out-of-memory** anywhere on the spawn, handle, channel or memory-object paths. Return errors instead.
- **Map and unmap validation.** Unaligned or out-of-range arguments return errors (`MapError::Unaligned`) before map syscalls exist.
- The smaller items in that section.

## 4. Goals, non-goals, anti-goals (phase 4)

**Goals**
1. Two user programs talk over a channel. Each sees the other's stamped identity, and neither can forge it.
2. Handles move between programs. Rights only ever shrink, never grow.
3. A program can share memory read-only with another.
4. A spawner can spawn a narrowed child, and the child cannot reach anything it was not given.
5. Nothing a user program does panics the kernel. Everything it allocates in the kernel is charged to its job, and a job that hits its limit, or a machine that runs out of memory, produces errors, never crashes.
6. A job holder can list and end every process under it, but cannot read their memory.

**Non-goals for phase 4.** These come later:
- the keyring, `sudo`, login and accounts (before phase 7);
- the namespace service and path lookup (phase 6);
- file permissions (phase 10);
- networking (phase 11);
- SMP (phase 5);
- kernel-wide revocation (not planned).

**Anti-goals**
- Ambient authority creeping back: any syscall that acts on an object without a handle.
- A forgeable identity stamp.
- Any path, root included, that reads another process's memory without `INSPECT`.
- Userspace being able to panic, deadlock or exhaust the kernel through IPC.

## 5. Testing [proposal]

- **Hostile user test programs, like the phase-3 `bad_ptr`.** Each of these must fail with an error and never panic the kernel:
  - forging the stamp;
  - using a handle without the right;
  - using a closed or transferred handle;
  - raising rights by duplicating;
  - overflowing the handle table;
  - flooding a queue;
  - sending malformed or oversized messages;
  - mapping beyond a memory object;
  - shrinking a mapped object;
  - root reading another process's memory without `INSPECT`;
  - exhausting a job's memory or object limit (its sibling job keeps working);
  - spawning without a job handle;
  - using a job handle to gain `INSPECT`.
- **A two-process round trip in the boot log.** It shows the receiver printing the stamped sender identity.

## 6. Left to the builder

- Syscall numbers and ABI layout.
- The exact rights bits.
- Message and queue size limits.
- The handle-table data structure.
- How call/reply works.
- The wait-set design.
- Whether user thread creation lands in this phase.
- The order of work inside the phase.
