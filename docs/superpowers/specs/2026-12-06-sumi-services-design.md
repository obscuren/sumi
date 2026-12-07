# Sumi phase 6 design: services, namespaces and drivers

Status: approved through the owner's pre-answers (2026-12-06). The owner settled the six questions of the phase 6 design talk in advance (§1.1); everything else is the designer's call, marked [proposal] with its reason, so that the phase can be built overnight without asking anyone. A builder check (a fresh reader planning the build from this spec alone) raised 36 questions; the answers are folded into the sections they concern, marked [proposal].
Related documents:
- OS design: `2026-12-06-os-design.md`, §5.2, §5.3, §5.7 (initial ramdisk) and §7 (roadmap item 6).
- Phase 4 design: `2026-12-06-security-ipc-design.md` (handles, channels, jobs, identity, SIP).
- Phase 5 design: `2026-12-06-sumi-smp-threads-design.md` (cores, priorities, threads, futexes, absolute deadlines, fault-tolerant copies). Everything in it is assumed to exist when this phase starts.
- Desktop design: `2026-12-06-desktop-design.md`, §8.11 (Devices: "5 crashes in 60 s, then give up").
- Open follow-ups: `../plans/2026-12-06-sumi-foundations-followups.md`, section "Phase 6: services", plus whatever phase 5 moved there.
- Names: `../../names.md` (the new names are provisional, §12.6).

Tags used below: [decided] is the owner's decision; [proposal] is the designer's call, open to correction; [builder] is left to whoever builds it; [as built] records what the build settled where it differs from the text or answers what the text left open (added after the build, with the review or ruling it came from).

## 1. Intent and why

Roadmap item 6 is "init + supervisor tree, per-process namespaces, drivers (keyboard, mouse, virtio-blk), initial ramdisk". It turns the kernel of phases 1–5 into a system: a first process that starts services and keeps them running, a way for processes to find each other by name without ambient authority, drivers that run as ordinary processes, and a place to keep programs other than the kernel image.

The owner will not use Sumi until a terminal runs (phase 7). This phase builds only what phase 7 needs, and builds it so it does not have to be redone:
- **Phase 7's console** reads keys from a keyboard driver, finds it by name, runs as a supervised service, and starts shells with a narrowed namespace.
- **Phase 7's login and shell** need programs loaded from somewhere other than the kernel image, and an event loop that waits on many things at once (keys, timers for the cursor and key repeat, child processes, client connections).

### 1.1 The owner's decisions [decided, 2026-12-06]

1. **Services:** an Erlang-style supervisor tree started by init. Each supervisor restarts crashed children by a declared policy (`always`, `on-crash`, `never`) with backoff and a retry cap, and escalates to its own parent when a child keeps crashing. The policy is a small static config in the initial ramdisk.
2. **Namespaces:** per process, passed to each process at spawn as a handle and narrowed by the spawner. Resolved by a userspace namespace service speaking a directory protocol over channels (Fuchsia-style). `/svc/...`, `/dev/...` and later files share one tree. **The kernel does not resolve paths.**
3. **Driver hardware access:** handle-only kernel objects for an IRQ, an I/O port range and an MMIO region. Only a device-manager service holds the authority to create them, and it hands each driver exactly its device. Interrupts are delivered as packets; DMA uses pinned memory objects; a crashed driver is restarted like any service.
4. **Ports replace wait sets:** objects post packets to a port's queue; there is no cap; one wait serves any number of clients. This design decides whether wait sets stay (§5.6: they are retired) and how interrupts and timers become packets (§5.3, §5.4).
5. **Who pays for a client's state inside a service: the kernel charges the client's job.** A service can charge memory it keeps for a client to that client's job, through a handle the client passes. No service can charge a job it was not given authority over (§7).
6. **Names:** init, the supervisor, the namespace service, the device manager and any other new major program get ink-theme names, marked PROVISIONAL in `docs/names.md`; the owner settles them later (§12.6).

**One phase, two milestones** [proposal, as phase 5 did]:
- **Milestone A, kernel:** ports and signal packets, timers, hardware-access objects, quotas, the initial ramdisk as a boot module, and the phase 6 kernel follow-ups. Everything is tested from ring 3 test programs and ktests, before any service exists.
- **Milestone B, services:** the user heap and runtime, the wire protocols, the namespace service, init and supervisors, the device manager, the PS/2 and virtio-blk drivers, and a boot that shows them working.

The split keeps every kernel interface proven before the services that rely on it are written, and lets a failure in Milestone B be debugged against a kernel already known to be right.

**The phase runs on its own** [decided]: this spec and its plan settle every decision up front. The only stop is the final review before merge.

## 2. Goals, non-goals, anti-goals

**Goals**
1. The kernel starts one program, init, from the initial ramdisk. Every other program is started by init or by a supervisor, from the ramdisk, according to the config file in it.
2. A service that crashes is restarted by its supervisor by policy, with backoff. A service that keeps crashing makes its supervisor give up and escalate; the root gives up on that subtree and the rest of the system keeps running.
3. Every process gets a namespace handle at spawn. A process can open only paths in its own namespace, and a spawner can give a child less than it has itself, never more.
4. Drivers are processes with exactly their device's interrupts, ports and registers. A driver that crashes is restarted, and its device cannot write to memory that has been freed meanwhile.
5. One event loop waits on any number of channels, processes, timers and interrupts with one call.
6. A service can make a client's job pay for what the service keeps for that client.
7. Nothing a user program does through the new calls panics, stalls or leaks the kernel. Every phase 4 and 5 guarantee still holds.

**What the owner sees at the end** [proposal]
- The boot log shows the ramdisk, init, the namespace service, the device manager finding the virtio disk and the PS/2 controller, and the drivers coming up.
- Typing in the QEMU window shows each key in the boot log (`devdemo  key A down`), and moving the mouse shows its movement. The demo also reads the first sector of the virtio disk and calls the echo service through `/svc/echo`.
- `cargo xtask test` boots a test configuration that crashes services on purpose, kills a driver in the middle of disk I/O, sends keys and mouse moves through the QEMU monitor, and ends with `selftest  all checks passed`.

**Non-goals** [proposal]
- **The console, framebuffer handover, login and shell** (phase 7). The kernel keeps drawing the boot log; the framebuffer is not handed to user space in this phase.
- **Files.** `/boot` is a read-only view of the ramdisk; the filesystem is phase 10. No write, rename or delete in the directory protocol.
- **virtio-input, USB, real hardware drivers.** PS/2 covers keyboard and mouse under QEMU (§13.4); virtio-input comes with the desktop if its pointer needs it (phase 8); real hardware is phase 16.
- **IOMMU.** Without one, a driver that programs DMA can reach any physical memory. Driver isolation in this phase protects the system from driver *bugs* (crashes, wild pointers in the driver process), not from a hostile driver. Drivers are system code shipped in the ramdisk (§14).
- **Reboot and power-off** (they arrive with the desktop's Shut down, phase 8).
- **Graceful service shutdown.** Services are stopped by killing their job; they must tolerate it.
- **Per-service user accounts.** Services run as uid 0 in this phase; accounts come before phase 7's login.
- **Job suspend** and buffered serial (deferred, §16).

**Anti-goals**
- Ambient authority creeping back: a path any process can open without it being in its namespace, a hardware object any process can create, a charge to a job nobody handed over.
- The namespace service, init or the device manager crashing, stalling or running out of memory because of what a client sends.
- A device writing to memory after it was freed (a driver crash with DMA in flight).
- A lost interrupt or a lost signal: a driver or service waiting forever although its event happened.
- Restart storms: a crashing service restarted in a tight loop, or a restart that leaks a little each time.

## 3. Constraints

- Everything from phases 1–5 stays: Rust 1.98 stable, no nightly; existing crates (`x86_64` 0.15, `spin` 0.12, `linked_list_allocator` 0.10) plus `sumi-*` crates, no new external crate without a written reason; x86_64 only with CPU code under `kernel/src/arch/x86_64`; QEMU under TCG on an Apple Silicon Mac, slow, so every test is bounded in time and iterations; MIT. [decided, from phases 1–5]
- All phase 4 and 5 rules stay: no ambient authority; rights only shrink; out of memory is an error, never a panic, on any user-reachable path; everything is charged to a job; SIP; ruling R12 (every struct copied to user memory is written from a zeroed byte image and its size is pinned by a host test); absolute deadlines; waits never keep an object open; an address-space lock is never taken with interrupts off; no last reference to an object whose teardown does work is dropped under a spinning lock.
- **The kernel resolves no paths and parses no configuration.** [decided] It parses exactly two byte formats it must: ACPI's MADT (to route interrupts) and the ramdisk's archive (to find init). Both parsers live in host-tested `no_std` crates.
- **Logic in host-tested crates, binaries as thin loops** [proposal]. QEMU under TCG is slow, so everything that can be decided without hardware (the namespace tree, supervisor policy, the config grammar, wire formats, the archive format, scancode decoding, virtqueue bookkeeping, MADT parsing) lives in a `crates/sumi-*` library with host tests. The programs in `user/` wire those libraries to system calls.
- **Services are single-threaded event loops over one port** [proposal]. Init, the namespace service, the supervisor, the device manager and both drivers each run one thread. It keeps them simple and their state free of locks; nothing in this phase needs more.

## 4. Approaches considered

**Where namespaces live** (decision 2 fixed "userspace service, directory protocol"; the shape was open):

| | Approach | Trade-off |
|---|---|---|
| A | A flat table per process inside its own runtime (Fuchsia's fdio): the spawner passes a list of (path prefix, directory channel) pairs | No central service, nothing to crash. But narrowing a process means building a new list by hand at every spawn, and a service that starts after the child (a device bound late) never appears in it. |
| **B** | **One namespace service holding every process's view as a tree of nodes; a process's namespace handle is a channel to its view; views derived from another view link its nodes live** | One place for the rules (no `..`, no widening, bind scopes), late services appear in every view that kept their directory, and narrowing is one message. The service is critical: if it dies, every namespace handle dies with it (§11.7). |
| C | The kernel resolves paths (Plan 9 / Unix) | Excluded by decision 2. |

**Picked: B.** It is what decision 2 describes ("a userspace namespace service"), and it keeps live updates (devices and services that appear after a process started) without each process tracking them.

**How a process waits for many things** (decision 4 fixed "ports"; the delivery was open):

| | Approach | Trade-off |
|---|---|---|
| A | Special bindings per kind: interrupts bind to a port, timers bind to a port, objects bind to a port (Zircon has `interrupt_bind`, timer slack, signals) | Each kind gets the cheapest path. Three mechanisms to get right. |
| **B** | **Everything that can happen is a signal on an object, and one call (`wait_async`) asks for a one-shot packet when a signal is raised. Interrupts and timers are objects with a signal** | One mechanism, tested once. `wait_one` keeps working on every kind of object. Costs a little latency for interrupts, which do not matter at PS/2 and virtio-blk rates. |

**Picked: B.**

**How drivers reach I/O ports** [proposal]: through system calls on an I/O port object (`ioport_read`, `ioport_write`), not through the TSS I/O permission bitmap. The bitmap would have to be switched on every context switch on every core (phase 5 has a TSS per core) and costs 8 KiB per process; the only port users in this phase (PS/2 and nothing else) move a few bytes per event. Drivers use `sumi-rt`'s `IoPorts` wrapper, so a later switch to the bitmap changes no driver.

**How a service charges a client** (decision 5 fixed "the kernel charges the client's job"; the mechanism was open):

| | Approach | Trade-off |
|---|---|---|
| A | The client creates the memory and hands it over | Already works. But the client keeps a handle, can write into the service's state at any time, and the service must treat its own data structures as hostile. |
| **B** | **The client creates a quota (a capped right to charge its own job) and passes it; the service creates memory objects against the quota that only the service holds** | The service's state is its own, the client's job pays, and the cap bounds how much a service can charge. One new object, one new call. |
| C | The kernel charges service heaps to clients automatically | The kernel cannot see what in a service's heap belongs to whom. (Queued messages are a separate matter, settled in §7.4 by charging the channel's creator.) |

**Picked: B** (§7).

**Initial ramdisk format** (OS design §5.7 left it to the builder) [proposal]: **POSIX ustar**. Standard tools read it (`tar tvf target/sumi/sumi.initrd`), the format is a sequence of 512-byte headers that a small parser handles without allocation, and xtask writes it with its own few lines of code. A custom format would allow page-aligned data for zero-copy mapping later; nothing needs that yet.

## 5. Kernel: ports, signals and timers (Milestone A)

### 5.1 Signals [proposal]
Signals stay as in phase 4: a set of bits an object asserts, computed from its state. One new bit:
- **`SIG_SIGNALED`** (16): a timer has fired (§5.4), or an interrupt arrived that has not been acknowledged (§6.3).

Objects with signals: channel ends (`READABLE`, `WRITABLE`, `PEER_CLOSED`), processes and threads (`EXITED`), ports (`READABLE` while a packet is queued), timers and interrupts (`SIGNALED`). Every other object is `WrongType` for `wait_one` and `wait_async`. A port works with `wait_one`, but `wait_async` on a port is `WrongType` [proposal: a port posting into a port, or into itself, would need rules against cycles, and nothing needs it].

### 5.2 Ports [decided: ports, no cap; mechanics proposal]
A **port** is a queue of packets.
- **`port_create() -> port`**: rights `READ | WRITE | WAIT | DUPLICATE | TRANSFER` (`PORT_RIGHTS`). Takes no handle, like `channel_create`: it creates a new object charged to the caller's job.
- **`port_wait(port, deadline, out: *mut Packet)`** needs `READ`. Takes the oldest packet, or blocks until one arrives or the absolute deadline passes (`TimedOut`; `0` polls; `WAIT_FOREVER`). Several threads may wait on one port; each packet goes to exactly one of them, oldest waiter first. Like every wait since phase 5, it holds the port only weakly: closing the port handle wakes it with `BadHandle`. If writing the packet to `out` faults, the packet goes back to the head of the queue and the call returns `Fault` (phase 5's commit-point rule: a bad pointer loses nothing).
- **`port_queue(port, packet: *const Packet)`** needs `WRITE`. Queues a user packet (its `kind` is set to `PACKET_USER`). The packet is charged to the caller's job until it is read or the port dies (`NoMemory`).
- **A packet** is 48 bytes: `key: u64`, `kind: u32`, 4 reserved bytes (zero), `data: [u64; 4]`.
  - `PACKET_SIGNAL` (1): `data[0]` the signals asked for, `data[1]` every signal the object asserted when the packet was posted, `data[2]` the clock (`clock_get`) at posting.
  - `PACKET_USER` (2): `data` as queued.
- A port has **no cap** on how many objects post to it [decided]. What bounds it is charging: every observation and every user packet is charged to the job that asked for it.
- [as built: hardening spec §3.2, e7e9d48] **A port holds at most 4096 queued user packets**: `port_queue` past it is `ShouldWait`, and reading one makes room for one. Charging alone let one program queue until its job ran dry and left a reader an unbounded backlog. Signal packets are not counted: each is part of an observation, which is limited (§5.3). How many objects may post to a port is still not capped.

### 5.3 `wait_async`: from a signal to a packet [proposal]
**`wait_async(h, signals, port, key)`**: `h` needs `WAIT`, `port` needs `WRITE`, `signals` must not be 0.
- It registers a **one-shot observation** of `h`'s object. If any of `signals` is already asserted, the packet is queued at once; otherwise it is queued the first time one is. Then the observation is gone. To keep watching, a loop calls `wait_async` again after handling the packet. One-shot keeps the queue bounded (one packet per observation at most) and matches level-triggered signals: re-arming while a signal is still asserted posts again at once, so nothing is missed.
- **Posting never allocates and never fails.** The packet is part of the observation, allocated and charged (to the caller's job) by `wait_async`. Posting links it into the port's queue. So posting works from an interrupt handler and from the timer tick.
- **An observation follows its handle** (ruling R17 carried over from wait sets): it is tied to the handle value in the caller's table it was made through. When that handle is closed or moves away (written into a channel, passed at spawn), the observation is cancelled, and a packet it already queued that nobody has read yet is **removed from the port**. A port never reports a packet for a handle that no longer names its object. An observation holds no reference to its object and only a weak reference to its port and process.
- **A port that dies** frees its queue; observations aimed at it become dead and are freed, with their charge, when they next trigger or when their handle is closed.
- Several observations of one handle are allowed (each posts once), at most 64 live ones per handle (`NoMemory` beyond) [proposal: a loop that re-arms without consuming meets a clear error instead of slowly filling its job].
- [as built: hardening spec §3, 8acf4a3, e7e9d48] **No posting in interrupt context, and at most 1024 live observations per object.** Posting still never allocates or fails, but it no longer runs in an interrupt handler or the tick: each core's *deferred-work thread* (a kernel thread at level 32) fires due timers and posts interrupt objects with interrupts on, and drops what posting took a reference to, ports included. Beside the 64 per handle, an object takes at most 1024 live observations through all its handles (`wait_async` past it: `NoMemory`; observations whose port is gone do not count). Before, one program could pile some 80 000 observations on one timer and keep a core's interrupts off for about 2 × 10^8 list steps in one tick. `docs/invariants.md` S13, W2 and L7 state the rules.
- **States and locks** [proposal]: an observation stays on its object's observer list, *armed* or *posted*, until it is consumed (`port_wait` returns its packet) or cancelled (its handle closed or moved, its port dead). Posting turns armed into posted and links the packet; `port_wait` takes the packet under the port lock, then unlinks the observation from its object's list after dropping that lock. **Lock order:** handle table → observer list → port → waiter list. An object's own state lock is never held while any of these is taken.
- **Lost-wakeup rule:** an observation is linked into the object's observer list, then the signals are checked, exactly as a waiter is linked before it checks (phase 4 `wait.rs`). Every place that calls `wake_all` after a state change also notifies observers there, after the object's own lock is released.

### 5.4 Timers [proposal]
A timer turns a deadline into a signal, so a service loop waits on timers through the same port as everything else. `port_wait`'s deadline is enough for one timeout; services need several (restart backoff per child, phase 7's cursor blink and key repeat).
- **`timer_create() -> timer`**: rights `WAIT | WRITE | DUPLICATE | TRANSFER` (`TIMER_RIGHTS`). Charged to the caller's job.
- **`timer_set(t, deadline)`** needs `WRITE`: clears `SIG_SIGNALED` and arms the timer for the absolute `deadline`, replacing any earlier one. A deadline already past asserts `SIG_SIGNALED` at once.
- **`timer_cancel(t)`** needs `WRITE`: disarms it and clears `SIG_SIGNALED`.
- At its deadline the timer asserts `SIG_SIGNALED`, which stays until `timer_set` or `timer_cancel`. It fires on the first tick at or after the deadline (4 ms granularity at 250 Hz).
- An armed timer sits in the per-core timer queue of phase 5 [proposal]:
  - The queue holds a weak link to the timer, never a reference that keeps it alive; the timer's `Drop` (its last handle closed) unlinks it.
  - The tick moves every fired timer out of the queue under the queue lock, and asserts their signals (and notifies their observers) after releasing it.
  - `timer_set` and `timer_cancel` bump the timer's generation; a fire carrying an older generation does nothing. So a re-arm that races a fire on another core never leaves the signal asserted for the old deadline.
- [as built: hardening spec §3, 86167a3, 8acf4a3, e7e9d48] **The per-core timer queue is a binary heap** (O(log n) insert and remove; a timer keeps its index in it, so a cancel or re-arm finds it at once). **The tick only looks at the heap's root**: if it is due, it wakes the core's deferred-work thread, which takes due timers off at most 16 per hold of the queue lock and fires them with interrupts on. The generation rule holds across that deferral too: a timer set again or cancelled after the thread took it, but before it fired, posts nothing for the old deadline. **A process has at most 1024 timer objects alive** (`timer_create` past it: `NoMemory`); a timer counts for the process that made it until it dies, wherever its handles went.

### 5.5 What stays
`wait_one` stays unchanged for the simple case (one object, one thread blocked).

### 5.6 Wait sets are retired [decided: ports replace them; retirement proposal]
`waitset_create`, `waitset_add`, `waitset_remove` and `waitset_wait` are removed in this phase. Their numbers (10–13) return `BadSyscall` and are never reused. Every test and `sumi-rt` user moves to ports.
- Reason: two mechanisms for the same job would double the hardest code in the kernel (`wait.rs`, with rulings R15 and R17), and nothing outside tests uses wait sets yet. Their rules carry over to observations: an entry (now an observation) is reported only while its handle names the object, and holds no object open.
- `WAITSET_MAX` (64) goes with them; ports have no cap.

## 6. Kernel: hardware access (Milestone A)

### 6.1 The hardware authority [decided: only the device manager may create hardware objects; mechanics proposal]
- A new kernel singleton, like the identity authority: the **hardware authority**. The kernel makes it at boot and gives it to init, which passes it to the device manager and to nobody else (§12.2).
- A new right, **`rights::HARDWARE`** (bit 11), on the authority handle allows creating hardware objects. `HARDWARE_AUTHORITY_RIGHTS = HARDWARE | DUPLICATE | TRANSFER`.
- Every call that creates a hardware object takes the authority as its first argument and needs `HARDWARE` on it.
- **Exclusivity:** at most one live object per interrupt line, per I/O port, per MMIO page and per PCI function's DMA (§6.7). Creating an object that overlaps a live one fails with a new error, **`Busy`**. When a driver dies, its objects close with its handle table; the device manager waits for the driver's `SIG_EXITED` (raised after its handles are released) before creating new objects for the next instance.
- **Kernel-owned resources are refused** with `AccessDenied`, whoever asks (§6.2–6.5 list them).

### 6.2 Routing interrupts: ACPI and the I/O APIC [proposal]
The kernel needs to know where the I/O APIC is and how ISA interrupts are wired. It reads that from ACPI:
- Limine's RSDP request gives the root table. The kernel walks the XSDT (or the RSDT) to the **MADT** and reads its I/O APIC entries (id, address, first GSI) and its interrupt source overrides (ISA IRQ → GSI, polarity, trigger). The parser is `crates/sumi-acpi` (host-tested on byte images, never panics on malformed tables). [builder: map table pages through `vmm::map_mmio` if the HHDM does not cover them]
- Every I/O APIC redirection entry starts masked. An entry is programmed only when an interrupt object for it is created, and masked again when the object dies.
- **Device vectors** come from a kernel pool, `0x50..=0xBF` (the ktest vectors 0x40, 0x42 and 0xC8 and phase 5's 0xF0–0xF3 are outside it). An exhausted pool is `NoMemory`. Vectors are handed out round-robin, so a freed vector is not reused until the pool wraps (a late interrupt on a vector just freed cannot reach its next owner). The generic handler sends EOI for a vector that has no owner, and counts it.
- **Every device interrupt is delivered to core 0** [proposal]: fixed delivery, physical destination, the BSP's APIC id. Spreading interrupts across cores can come later without an ABI change.
- The boot log gains `acpi  ioapic 0 at 0xfec00000, gsi 0-23  ok`.

### 6.3 Interrupt objects [decided: handle-only, delivered as packets; mechanics proposal]
- **`irq_create(hw, kind, number, out_msi: *mut MsiInfo) -> irq`**:
  - `kind = IRQ_ISA` (0): ISA line `number` (0–15), routed through the MADT overrides. Lines the kernel owns are refused with `AccessDenied`: 0 (the PIT), 2 (the cascade), 4 (COM1, the kernel's serial port). `out_msi` must be null.
  - `kind = IRQ_MSI` (1): the kernel allocates a vector and writes to `out_msi` the message address and data a device must use (`MsiInfo { address: u64, data: u32, reserved: u32 }`, 16 bytes; address `0xFEE0_0000 | (bsp_apic_id << 12)`, data = the vector, edge, fixed). `number` must be 0. If writing `out_msi` faults, the object is dropped (its vector freed) and the call returns `Fault`.
  - Rights `WAIT | WRITE | TRANSFER` (`IRQ_RIGHTS`): no `DUPLICATE`, so an interrupt has one holder.
- **Delivery:** when the interrupt fires, the kernel's handler counts it, asserts `SIG_SIGNALED` and sends the local APIC its EOI. A level-triggered line is also masked in the I/O APIC until the next acknowledgement (no line used in this phase is level-triggered, but the rule is built and tested with a ktest hook). Interrupts that arrive while the signal is already asserted are counted, not queued: they coalesce.
- **`irq_ack(irq) -> count`** needs `WRITE`: clears `SIG_SIGNALED`, unmasks a level-triggered line, and returns how many interrupts arrived since the last acknowledgement (0 if none).
- **A driver's loop is: packet → `irq_ack` → service the device until it has nothing pending → `wait_async` again.** Acknowledging *before* servicing means an interrupt that arrives while the driver works raises the signal again, and the re-armed observation posts at once. This order is written into the ABI documentation; the driver library follows it.
- An interrupt that fires before anyone observes it leaves the signal asserted; the first `wait_async` posts at once.
- [as built: hardening spec §3.1, 8acf4a3] The handler does constant work: it masks a level-triggered line, counts, asserts `SIG_SIGNALED`, lists the object once on its core's pending list and wakes that core's deferred-work thread, which wakes the object's waiters and posts its observations with interrupts on. No observer list is walked and no object is dropped in the handler.
- Closing the last handle masks the line (or frees the MSI vector) and unregisters the handler.

### 6.4 I/O port objects [decided: handle-only; mechanics proposal]
- **`ioport_create(hw, base: u16, count: u16) -> io`**: rights `READ | WRITE | TRANSFER` (`IOPORT_RIGHTS`). `count` ≥ 1 and `base + count` ≤ 0x10000, else `Invalid`.
- Refused with `AccessDenied` if the range overlaps a port the kernel owns: 0x20–0x21 and 0xA0–0xA1 (the PICs), 0x40–0x43 (the PIT), 0xF4–0xF7 (QEMU's debug-exit device, which ends the VM), 0x3F8–0x3FF (COM1), 0xCF8–0xCFF (PCI configuration, reached only through §6.6).
- **`ioport_read(io, port, width) -> value`** needs `READ`; **`ioport_write(io, port, width, value)`** needs `WRITE`. `width` is 1, 2 or 4, and `port .. port + width` must lie inside the object's range (`Invalid` otherwise).

### 6.5 MMIO objects [decided: handle-only; mechanics proposal]
- **`mmio_create(hw, phys, size) -> memory object`**: a memory object of a new kind, **physical**: it names a fixed range of physical addresses and owns no frames. `phys` and `size` are multiples of 4096, `size` > 0, the range lies below 2^52 (else `Invalid`).
- Rights `READ | WRITE | MAP | TRANSFER` (`MMIO_RIGHTS`): never `EXECUTE`, never `DUPLICATE`.
- Refused with `AccessDenied` if the range overlaps any memory-map entry Limine reports as usable, bootloader-reclaimable, kernel-and-modules, ACPI (reclaimable or NVS) or framebuffer (the framebuffer is phase 7's), or the local APIC page, or an I/O APIC page.
- It is mapped with the existing `vmo_map`, **uncached** (PCD and PWT set). `vmo_read`, `vmo_write` and `dma_pin` on a physical object are `Invalid`: device registers are read and written through the mapping, with the widths the device needs.
- Its pages are never returned to the frame allocator. It is charged as kernel bytes (its record), not as frames.

### 6.6 PCI configuration [proposal]
PCI configuration space is reached through the legacy mechanism (ports 0xCF8/0xCFC), which needs an address write and a data access as one step. Two system calls on separate port objects could be interleaved by another process, so the kernel does it:
- **`pci_config_read(hw, bdf, offset, width) -> value`** and **`pci_config_write(hw, bdf, offset, width, value)`**, both needing `HARDWARE` on the authority. `bdf` is `bus << 8 | device << 3 | function`; `offset` < 256 and a multiple of `width` (1, 2 or 4), else `Invalid`. The kernel holds one lock across the address write and the data access.
- The legacy mechanism reaches the first 256 bytes of a function's configuration space, which holds every capability this phase needs (virtio's and MSI-X's). ECAM (PCIe extended configuration) comes with real hardware.

### 6.7 DMA [decided: pinned memory objects; mechanics proposal]
Sumi never moves or swaps a memory object's frames, so every object is already "pinned" in the sense that its frames stay put. What a driver needs is (1) the physical address of each page and (2) a guarantee that the frames are not freed while its device may still write to them.
- **`dma_create(hw, bdf) -> dma`**: a DMA object for one PCI function. Rights `WRITE | DUPLICATE | TRANSFER` (`DMA_RIGHTS`). `Busy` while a live DMA object exists for that function: one owner decides when its pins may go.
- **`dma_pin(dma, vmo, out: *mut u64, max) -> pages`** needs `WRITE` on `dma` and `READ | WRITE` on the memory object. It pins the whole object to this DMA object and writes one physical address per page to `out` (`Invalid` if `max` is smaller than the page count, if the object is physical, if it is mapped executable anywhere (§8.3), or if it is already pinned here). The object stays alive while it is pinned, even if every handle and mapping goes. Each pin record is charged to the caller's job. If writing the addresses to `out` faults, the pin is undone and the call returns `Fault`.
- **`dma_unpin(dma, vmo)`** needs `WRITE`: releases that pin (`Invalid` if there is none).
- **Quarantine on death:** when the DMA object's last handle closes, the kernel first **clears Bus Master Enable** in that function's PCI command register (stopping all DMA from the device), then releases every pin. So a driver that crashes with I/O in flight can never have its device write into frames that were freed and reused.
- **The device manager keeps its own handle** to each DMA object and gives the driver a duplicate with `WRITE | TRANSFER`. A driver's death therefore does not release the pins; the device manager closes its handle once the driver has exited (which turns bus mastering off and then frees the pins), and, before re-enabling bus mastering for the next instance, resets the device (§13.1), so it has forgotten the queue addresses of the instance that died. If the device manager itself dies, the last handles close with it and the kernel's rule still holds.
- No physically contiguous allocation in this phase [proposal]: every DMA structure the virtio-blk driver needs fits in one page (a queue of 64 entries is 1.7 KiB), so one address per page is enough.

## 7. Kernel: charging a client's state to its job (Milestone A) [decided: the kernel charges the client's job; mechanism proposal]

### 7.1 Quotas
- **`quota_create(max_pages) -> quota`**: a **quota** bound to the caller's own job: a right to charge up to `max_pages` pages of memory objects to that job. Rights `READ | WRITE | DUPLICATE | TRANSFER` (`QUOTA_RIGHTS`). It takes no handle: like `vmo_create`, it acts on the caller's own job, and creating it charges nothing but the quota's own record.
- The client passes the quota to a service (keeping, if it likes, a `READ`-only duplicate to watch usage).
- **`vmo_create_charged(quota, size) -> memory object`** needs `WRITE` on the quota. It creates a memory object exactly like `vmo_create`, except that its frames and its record are charged to **the quota's job** and its pages count against the quota. `NoMemory` if the quota's remaining pages, the job's limits or the machine are short; `Invalid` if the quota's job has been killed. The handle goes to the caller (the service), with `VMO_RIGHTS`.
- **`quota_used(quota) -> pages`** needs `READ`.
- **Release:** when such a memory object dies (its last handle and mapping are gone), its pages leave the quota and its charge leaves the job, exactly like any other memory object. The quota itself can die before the objects made from it; they stay charged to the job until they die.
- **No other way to charge another job exists.** A quota is made only by a process in the job it charges, and only for that job. A service holding no quota can charge only its own job, as before.

### 7.2 How services use it [proposal]
- **Bulk state lives in charged objects.** A service that keeps a buffer for a client (a file copy, later a terminal's scrollback) creates it against the client's quota.
- **Small state is covered by a deposit.** A service that keeps a small structure in its own heap for a client (a namespace view, §11.4) takes from the client's quota a deposit of charged pages at least as large as that structure, and holds it, mapped and with its handle closed, for as long as it keeps the structure. The client's job then always pays at least what the service holds for it, so **a client can make a service hold at most what its own job is allowed** — the property decision 5 is after. The deposit wastes a little memory (up to a page per structure); a charge that allocates no frames can replace it later without changing the protocol.
- Deposits are mapped and their handles closed, so they never fill the service's handle table.

### 7.3 Uses in this phase
- `/boot` file copies (`GetVmo`, §10.5): the copy is created against the client's quota. Init never pays for a client's files.
- Namespace views (`Derive`, §11.4): each derived view is covered by a deposit from the requester's quota.
- The test service of §15 checks the release rules end to end.

### 7.4 Queued messages are charged to the channel's creator [proposal; changes a phase 4 rule]
Phase 4 charged a queued message (its bytes and handle slots) to the writer's job until it was read. A client that never reads its replies then makes the service pay: up to `CHANNEL_QUEUE_MAX` (64) replies of up to 64 KiB per connection, in the service's job, while the client's job pays nothing. Decision 5 rules that out, so this phase changes the rule:
- **A queued message is charged to the job that created the channel**, whichever end wrote it, until it is read or the channel dies. The channel core was already charged to its creator (phase 4); now its messages are too.
- Connections are made by clients (`Open` carries a server end the client created, §10.4), so a client pays for its requests and for the service's replies alike.
- `channel_write` is `NoMemory` when the creator's job is at its limit, whoever writes. A killed job takes no new charges; in practice both ends of a channel it created belong to processes that die with it.
- **Services protect themselves** [proposal]: a reply write that fails with `ShouldWait` (the client's queue is full) or `NoMemory` (the client's job cannot pay) closes that connection, and each service accepts at most 64 connections per client pid (§10.2, §11.5).
- A mount channel (§11.1) is created by whoever published the node (a supervisor, the device manager, init for `/boot`), so the opens `ma` forwards into it are charged to that job: at most 64 queued opens of about 1 KiB each, a bounded cost.

## 8. Kernel: boot, the ramdisk and the follow-ups (Milestone A)

### 8.1 The initial ramdisk [proposal; format decided in §4]
- xtask packs the ramdisk as a ustar archive, `target/sumi/esp/boot/sumi.initrd`, and Limine loads it as a module of the kernel entry.
- Layout:
  - `bin/` — every user program except test fixtures: `mizu` (init), `ma`, `bunchin`, `fudebako`, `i8042`, `virtio-blk`, `echo`, `cores` (phase 5's demo, now started by the config), `devdemo`;
  - `etc/services.conf`, `etc/drivers.conf` (§12.3, §13.1).
  The test build adds the test services and `etc/services.conf` from `user/testconf/` instead (§15.3).
- The kernel finds the module through Limine's module request (the one whose path ends in `/sumi.initrd`), copies it into a read-only memory object charged to the root job, and finds `bin/mizu` in it with `crates/sumi-initrd`.
- **The kernel no longer embeds init or echo** (non-test builds). It spawns `bin/mizu` from the ramdisk as the first process. Test fixtures stay embedded in ktest builds as today. A missing ramdisk or a missing `bin/mizu` is a boot failure (a panic with a clear message), not a user-reachable path.
- The boot log gains `initrd  14 files, 1.2 MiB  ok` (the real numbers).

### 8.2 What init starts with [proposal]
Init's bootstrap handles become: `debug_log`, `root_job`, `identity_authority`, `hardware_authority` (new), `initrd` (the ramdisk, `READ | MAP | DUPLICATE | TRANSFER`, no `WRITE`), and `debug_authority` only with SIP off. `echo_elf` goes (echo is in the ramdisk).

### 8.3 W^X across mappings [proposal; follow-up]
W^X held per mapping only: one memory object could be mapped writable in one space and executable in another. Now each memory object counts its writable and executable mappings:
- `vmo_map` with `MAP_EXEC` is `Invalid` while the object has a writable mapping anywhere, and `MAP_WRITE` is `Invalid` while it has an executable mapping anywhere.
- `vmo_write` and `dma_pin` are `Invalid` while it has an executable mapping, and `MAP_EXEC` is `Invalid` while it is pinned for DMA anywhere (a device can write it).
- Nothing in this phase hands out `EXECUTE` (spawn copies the image), so the rule is tested through a ktest hook that grants it. It must hold before anything does (a dynamic loader, phase 12–13).

### 8.4 The root job cannot be killed [proposal; follow-up R24]
`job_kill` on the root job is `AccessDenied`, whoever holds it. Killing every process, init included, has no legitimate use, and init keeps the root job to itself anyway (§12.2): everything else runs in a `system` job below it.

### 8.5 Spawn refuses duplicate names [proposal; follow-up]
`spawn` with two handles under the same name is `Invalid` (before anything moves), because `Bootstrap::take` could never take the second one. The name check is quadratic over at most 64 names.

### 8.6 Job usage [proposal]
**`job_usage(job, out: *mut JobLimits)`** needs `MANAGE`: writes the job's current usage (its subtree's, as the kernel counts it) as a `JobLimits` image; `max_priority` is a ceiling, not a usage, and reads 0. Supervisors use it to check that a child's job is empty once the child has ended (§12.4), which is how a leak in the restart path shows; later, `top` and the Devices window need the same number.

## 9. ABI changes [proposal; numbers fixed in the plan]

| Call | Arguments | Result | Authority |
|---|---|---|---|
| `port_create` | — | port | caller's job |
| `port_wait` | port, deadline, out | 0 | `READ` on port |
| `port_queue` | port, packet | 0 | `WRITE` on port |
| `wait_async` | h, signals, port, key | 0 | `WAIT` on h, `WRITE` on port |
| `timer_create` | — | timer | caller's job |
| `timer_set` | timer, deadline | 0 | `WRITE` |
| `timer_cancel` | timer | 0 | `WRITE` |
| `irq_create` | hw, kind, number, out_msi | irq | `HARDWARE` |
| `irq_ack` | irq | count | `WRITE` |
| `ioport_create` | hw, base, count | io | `HARDWARE` |
| `ioport_read` | io, port, width | value | `READ` |
| `ioport_write` | io, port, width, value | 0 | `WRITE` |
| `mmio_create` | hw, phys, size | memory object | `HARDWARE` |
| `pci_config_read` | hw, bdf, offset, width | value | `HARDWARE` |
| `pci_config_write` | hw, bdf, offset, width, value | 0 | `HARDWARE` |
| `dma_create` | hw, bdf | dma | `HARDWARE` |
| `dma_pin` | dma, vmo, out, max | pages | `WRITE` on dma, `READ|WRITE` on vmo |
| `dma_unpin` | dma, vmo | 0 | `WRITE` on dma |
| `quota_create` | max_pages | quota | caller's job |
| `quota_used` | quota | pages | `READ` |
| `vmo_create_charged` | quota, size | memory object | `WRITE` on quota |
| `job_usage` | job, out | 0 | `MANAGE` |

Changed or removed:
- `waitset_create`, `waitset_add`, `waitset_remove`, `waitset_wait` are removed (`BadSyscall`); `WaitResult` and `WAITSET_MAX` go.
- `job_kill` on the root job is `AccessDenied`; `spawn` with duplicate names is `Invalid`; `vmo_map`, `vmo_write` follow §8.3.
- Queued messages are charged to the channel creator's job (§7.4). `wait_async` on a port is `WrongType`. `port_wait`, `irq_create` and `dma_pin` undo their effect when writing their output faults.
- New error `Busy`. New signal `SIG_SIGNALED`. New right `HARDWARE` (`rights::ALL` grows to bit 11).
- New object types: port, timer, interrupt, I/O ports, DMA, quota, the hardware authority; physical memory objects are a kind of memory object.
- New structs, each with a host layout test (ruling R12): `Packet` (48 bytes), `MsiInfo` (16 bytes).
- Calls that take no handle and create an object charged to the caller's job grow by `port_create`, `timer_create` and `quota_create` (alongside `channel_create` and `vmo_create`). The caller-only list of phase 5 is unchanged.

## 10. User runtime and protocols (Milestone B)

### 10.1 A heap for user programs [proposal]
Services need `alloc` (trees, strings, lists). `sumi-rt` gains a global allocator: `linked_list_allocator`'s `Heap` behind `sumi-rt`'s futex `Mutex` (phase 5), growing by mapping memory objects contiguously from `HEAP_BASE = 0x0000_1000_0000_0000`, each of `max(64 KiB, the request rounded up to a page plus its alignment)`. Out of memory (the job's limit) aborts the program with a log line, which its supervisor sees as a crash. Programs that never allocate pay nothing.

`sumi-rt` also gets an allocator of virtual addresses for mappings (`vm::map_anywhere`, `vm::unmap`), from `0x0000_2000_0000_0000` up; an unmapped range is reused first-fit by the next mapping of the same size (`ma`'s deposits come and go in a few sizes), shared with phase 5's thread stacks if phase 5 placed them elsewhere [builder: reuse whatever phase 5 built for thread stacks].

### 10.2 Messages and the call helper [proposal; follow-up]
- **Every protocol message starts with a 16-byte header**: `txid: u32`, `ordinal: u32`, `status: i32`, `flags: u32`, little-endian. Requests carry a nonzero `txid`; a reply carries the request's `txid`, the request's `ordinal` and a status. Events (messages nobody asked for) carry `txid` 0.
- **`sumi_rt::call(ch, request, handles, reply_buf, reply_handles, deadline) -> Result<MsgInfo, Error>`** (the follow-up's helper) sets a fresh `txid` (a per-process counter, never 0), writes the request, then waits for a reply with that `txid`. Messages with another `txid` (late replies to an earlier call that timed out) are discarded and their handles closed. The one event on a request-reply connection is its `OnOpen` (§10.4), which `sumi_rt::ns::open` reads before it returns the connection, so `call` never meets an event. A client with several requests in flight (the block protocol, §13.5) reads replies itself and matches them by `txid`.
- **Services cap and shed connections** [proposal; as built]: a service accepts at most 64 connections per client pid (from the message stamp) and closes a connection whose reply write fails with `ShouldWait` or `NoMemory` (§7.4). As built (`sumi_ns::admission::serve_failure`, used by `sumi-rt`'s serving helper; `ma` decides the same for its own): any failed reply write sheds the client's connection; only `PEER_CLOSED` ever ends `outgoing`; a read or watch that fails for the service's own trouble (`NoMemory`: its handle table or job is full) is logged and leaves the message queued, and the channel is watched again only once the service has let go of something, so it never spins. [as built: hardening spec §4.6, 4defd7e] The 64 are counted per client app (the stamp's `app`), not per pid, so a program's processes and sub-jobs share them (§11.5).
- This replaces spec §3.4's "send a fresh reply channel end with each call": no allocation per call, and Fuchsia-style pipelining comes from `Open` carrying the new connection's server end (§10.4).
- All wire formats live in **`crates/sumi-proto`**, with hand-written encode and decode functions over byte slices, host tests for every message, and **no panic on any input**: a malformed message decodes to an error.
- **Protocol status codes** (`i32`): 0 ok; the kernel's `Error` codes (−1 to −12) passed through; and `NOT_FOUND` −100, `NOT_DIR` −101, `UNSUPPORTED` −102, `UNAVAILABLE` −103 (a mounted server is gone or full), `BAD_PATH` −104, `IO` −105 (a device error), `BAD_MESSAGE` −106, `BUSY` −107.

### 10.3 Paths [proposal]
- UTF-8, at most 1024 bytes (`PATH_MAX`), components separated by `/`, each 1–255 bytes, without NUL.
- **No `.` or `..` components**: a connection to a directory can never climb above it, so handing out `/dev/blk0` never hands out `/`.
- A path given to a view's root may start with one `/`. Empty components (`a//b`), a trailing `/` and `.`/`..` are `BAD_PATH`.

### 10.4 The directory protocol [decided: a directory protocol over channels; contents proposal]
Every connection to a node (directory, file or service) understands:
- **`Open { flags, path }`** + one handle, the **server end** of a fresh channel the client created. No reply on this channel: the server's answer goes to the new connection. Its first message is always **`OnOpen { status, kind }`** (an event, `txid` 0); on success the connection then speaks the opened node's protocol, on failure the server closes it after `OnOpen`. The client may write requests before `OnOpen` arrives (pipelining).
  - `path` "" opens the node itself (a new connection to it).
  - `flags`: `NODE` (1) asks for a **node connection**, which speaks only this directory protocol even if the node is a file or service (used to bind a node into a namespace, §11). Without `NODE`, a directory speaks this protocol, a file the file protocol (§10.5), a service its own protocol. Unknown flag bits are `BAD_MESSAGE`.
  - [as built: Task 12 review] **A `NODE` open is accepted only on a service's `outgoing`**, its mount connection, where the supervisor that started it asks for the node to bind (§12.2, §13.1). On any connection the service accepted it is `ACCESS_DENIED`, before the service's handler sees it (`sumi_ns::admission`, which `sumi-rt`'s serving helper applies for every service; the drivers' input and block nodes and `/boot` included). Otherwise any client could get a node connection and, through it, open past the namespace service's caps (for example extra readers of an input node).
  - `kind` in `OnOpen`: `DIR` 1, `FILE` 2, `SERVICE` 3.
- **`ReadDir { cursor }`** → `{ next_cursor, entries: [(kind, name)] }`, at most 8 KiB of entries per reply; `next_cursor` 0 means the end. `kind` may also be `REMOTE` 4 (a mount the namespace service has not looked into).
- Requests a node does not support reply `UNSUPPORTED`.

The namespace service adds `Derive`, `Bind`, `Unbind` and `BindScope` on view connections (§11). Unlike `Open`, these are ordinary requests with a status reply on the connection they were sent on. The new connection end that `Derive` and `BindScope` carry receives no `OnOpen`: it is live once the reply says ok, and the service closes it on failure.

### 10.5 The file protocol (for `/boot`) [proposal]
- **`Stat`** → `{ size, kind }`.
- **`Read { offset, len }`** → the bytes (`len` at most 32 KiB; fewer at the end).
- **`GetVmo`** + one handle, a **quota** → a handle to a new memory object holding a copy of the file, created against the quota (`VMO_RIGHTS` minus `WRITE`; size rounded up to pages). Too small a quota is `NoMemory`.

## 11. The namespace service: `ma` (Milestone B) [decided: userspace, directory protocol, per-process, narrowed by the spawner; design proposal]

### 11.1 Model
- The service keeps a tree of **nodes**. A node is a **directory** (named children, served by the service itself) or a **mount** (a channel to a node in another server, to which every open at or below it is forwarded).
- A **view** is a root directory: what one process (or a group of processes) can see. The service starts with one, the **system view**, holding empty `/svc` and `/dev` directories and `/boot` mounted to init's ramdisk server.
- **A process's namespace handle is a connection to its view's root** (bootstrap name `ns`). It is a channel end, so it cannot be duplicated; a process that wants to share its view with a child derives one (an exact copy is `Derive` with `keep = ["/"]`).

### 11.2 Opening [proposal]
`Open` on a view root (or on a directory the service serves) walks the path through the view's tree:
- It ends at a directory of the service: the service serves the new connection itself.
- It reaches a mount: the service forwards `Open { flags, rest of the path }` with the client's server end to the mount's channel and steps out. Everything after `OnOpen` flows between the client and the server directly.
- Nothing there: `OnOpen { NOT_FOUND }` on the client's server end.
- If the forward fails (the server is gone, its queue is full, or it has no memory), the service answers `OnOpen { UNAVAILABLE }` itself. It never blocks on a server.
- **A forwarded `Open` carries the client's stamp** (`on_behalf_of`). A server can trust it on its mount connection, whose other end only the namespace service holds (§11.5); it is how phase 10's filesystem will check permissions at open time.
- [as built: Task 12 review] **`ma` refuses a `NODE` open that resolves into a mount** with `OnOpen { ACCESS_DENIED }`, whoever sends it: forwarded, it would arrive on the service's `outgoing` and be trusted (§10.4), and quietly stripping the flag would answer something the client did not ask for. A `NODE` open of one of `ma`'s own directories is served as a plain one (a directory connection speaks only this protocol anyway). A side effect: `Derive`'s `add` (§11.4) cannot get a node connection into a mount through `ma`; a spawner adds a node it holds itself (as a supervisor holds a service's `outgoing`).
- `sumi-rt`'s serving helper hands `on_behalf_of` to a server only for opens that arrive on its mount connection (the `outgoing` end it was started with); anywhere else the field is ignored, since any client could write it.
- **`ma` watches every mount channel** it holds: anything a server writes into one (for example an `OnOpen` answering a `NODE` open pipelined through it) is read and discarded, its handles closed; `PEER_CLOSED` makes the mount dead (§11.3).

### 11.3 Binding: how things appear in the tree [proposal]
- **`Bind { path }`** + one handle, a node connection: mounts it at `path` in the view, creating intermediate directories. A bind at a path that is already a mount **replaces the mount's channel in place**: the node keeps its identity, so every view that linked it (§11.4) reaches the new server. That is how a restarted service or driver comes back under its old name. A bind at a path that is a directory is `BAD_PATH`.
- **`Unbind { path }`** closes a mount's channel but leaves its node in place, **dead**: opens through it answer `UNAVAILABLE`, and a later `Bind` at the path revives the same node. A mount whose server closed its end is dead in the same way. So a view that kept the node never loses it, and nothing has to tell views that a service restarted.
- **A mount belongs to the connection that bound it** [proposal]: only that connection may rebind or unbind it (`AccessDenied` otherwise). When that connection closes, the mount becomes dead and ownerless, and any connection whose scope covers it may bind it again (a restarted device manager rebinding `/dev/kbd0`). `ma` checks nothing further: whoever holds a scope is trusted within it.
- **Bind scopes:** `Bind` and `Unbind` work only on a connection that carries a bind scope, and only below that scope. Init's connection to the system view has scope `/`. **`BindScope { scope }`** + a server end makes a new connection to the same view with a narrower scope (at or below the caller's). Init gives supervisors `/svc` and the device manager `/dev`. No other connection has a scope, and derived views never have one, so **only the system view is ever bound into**, and only within a scope someone was given.

### 11.4 Narrowing: `Derive` [decided: narrowed by the spawner; mechanics proposal]
**`Derive { keep: [path], add: [path] }`** + handles, in this order: the new view's server end, a **quota** (§7), and one node connection per `add` path. Allowed on a view root connection; answered with a status (§10.4). It makes a new view:
- each `keep` path must name a node of `ma`'s own tree in the caller's view (a directory or a mount node; a path inside a mount is `NOT_FOUND`, since `ma` cannot link what another server holds). `/` keeps the whole view. Two keep paths of which one lies inside the other are `BAD_PATH`. The new view gets the node at that path **linked live** (the same node, not a copy), with plain directories created above it. Keeping `/dev` therefore shows devices bound later; keeping `/dev/kbd0` shows only that device.
- each `add` path is mounted to its connection in the new view only. An `add` path inside a kept path is `BAD_PATH` (it would bind into a shared node).
- The new view can see nothing the caller's view could not, plus what the caller added from its own connections: **a spawner can narrow, never widen.**
- Limits: at most 64 `keep` and 14 `add` paths (a message carries at most 16 handles: the server end, the quota and the adds).
- **The requester pays:** the service takes a deposit from the quota covering the view's size (at least one page; §7.2). No quota or too small a quota is `NoMemory`. `ma` closes the quota once the deposit is taken (it keeps no client's quota). When the view's last connection closes, the view and its deposit are freed.

### 11.5 What it serves and holds [proposal]
- Started by `mizu` itself, first and outside the config (§12.5), in a job with fixed limits (`kernel_bytes` 8 MiB, `frames` 8192, `processes` 1, `threads` 1, `max_priority` 24), with: `debug_log`; `boot`, a node connection to init's `/boot` server; `admin`, the server end of init's system-view connection (scope `/`).
- Per client process (by stamped pid) it accepts at most 64 connections to its own directories and 64 derived views, and at most 3072 client connections in all; beyond that, `NoMemory`. A service's handle table holds 4096 handles, so these caps are what keep clients from filling it (§16 records the general problem). An open that `ma` receives stamped with its own pid (forwarded to itself through a mount) counts against its `on_behalf_of` pid.
- [as built: hardening spec §4, 0432fe4, 4defd7e, 0b16ab3] **Budgets per app, and a reserve.**
  - Every allowance in this section that reads "per pid" (the 64 connections and 64 views, the 512 client handles, the 128 scope handles, the 2 MiB of client node bytes) is counted **per app**: by the app id the kernel stamps on each message (`Stamp::app`, beside the pid), or for an open `ma` forwarded to itself, by its `on_behalf_of`'s app. Counted per pid, a program that started six processes got six allowances, enough to use up the shared pools; counted per job, a program holding a job handle could make sub-jobs, each with a fresh allowance. A job is made either as a new app (`job_create` with `JOB_NEW_APP`, which needs `rights::APP` on the parent's handle) or inside its parent's app, and supervisors start each child as a new app. `ma` still recognises its own forwarded opens by pid. The constants are `sumi_ns`'s `CONNECTIONS_PER_APP`, `CLIENT_HANDLES_PER_APP`, `SCOPE_HANDLES_PER_APP` and `CLIENT_NODE_BYTES_PER_APP`; `PerApp` is the counter, also used by every service's serving helper (§10.2), so the general 64 connections per client are per app too.
  - **`ma`'s job has a reserve** beside its caps: `sumi_ns::ma_reserve()`, computed from the budgets below so the two cannot drift: 7066 frames (every node byte its three pools allow, times 1.6 for the heap's overhead, plus 512 pages for its image, stack and the heap's base) and 5 MiB of kernel bytes (a full 4096-entry table at `KERNEL_BYTES_PER_HANDLE_MAX`, 1024 bytes a handle, plus 1 MiB). Its caps are `MA_CAP_FRAMES` (8192) and `MA_CAP_KERNEL_BYTES` (8 MiB), which `mizu`'s `MA_LIMITS` takes from `sumi_ns`. A charge inside a reserve never fails and nothing beside `ma` can take it (`docs/invariants.md` J9, V5), so what §12.3 says about `ma`'s limits guaranteeing it nothing no longer holds.
- [as built: Task 10 review rulings; `sumi_ns`'s constants] **Every handle `ma` keeps for someone is paid from a pool**, so the handles it keeps never fill its 4096-entry table:
  - **clients:** 3072 in all, at most 512 per pid: their directory connections, their derived views' connections and the `add` mounts those views hold (a derived view costs 1 + its adds);
  - **init's admin connection:** a pool of its own, 128: the scope connections it gives out, the mounts it binds, the connections and views it makes there;
  - **other scope holders** (supervisors, the device manager): 384 in all, at most 128 per pid;
  - **`ma`'s own:** the 512 left (`debug_log`, `admin`, its port, the first `/boot` mount, a message's handles while it handles it, a deposit's quota and memory object).

  The pool is split because a single one lets clients exhaust it and lock init out of `Bind` (and a supervisor out of rebinding a restarted service), which is what these caps exist to prevent. Only the admin connection and init's `/boot` mount cost nothing; **no other mount is ever unpaid**: a bind or rebind whose payer is at its cap is `NoMemory` and leaves the old mount as it was, except that a payer at its cap may rebind its own mount in place (the charge moves to the new mount), so a restarted service can return under its name.

  [as built: final review I4] **The pools bound live handles only; the table can still fill.** A handle slot whose 19-bit generation runs out (about 524 000 reuses) is retired for good, and a message brings up to 16 handles that `ma` closes when the message is malformed. So about 16.8 M garbage messages retire the 512 slots of `ma`'s own headroom (the pools' guarantee breaks), and about 134 M retire the whole table, after which `ma` can read no message that carries a handle (`NoMemory`); every `Open` carries one, so a client gets no answer before its deadline, and `ma` stalls for good. Every long-lived server is exposed the same way, `mizu`'s `/boot` server included. Not a memory-safety hole and not reachable by anything on main (every program comes from the ramdisk); the kernel fix is the first item of phase 7's design (follow-ups, "Phase 6: services — deferred", Kernel).

  [as built: hardening spec §2, 12a003b] **Closed: handle values are 64-bit.** A value holds `slot + 1` in its low 16 bits and a 47-bit generation above them, with bit 63 always clear, so it is always a non-negative system call result. Retirement stays only as a backstop: at a million garbage messages a second, each with 16 handles, one group of 16 slots lasts about 4.5 years and the whole table centuries. So the pools above are what keeps `ma`'s table from filling. `selftest`'s `garbage_handles` sends `ma` 4096 messages of 16 handles each and then opens `/svc/echo`.
- [as built: Task 10 review rulings] **`ma`'s heap is bounded by its own caps**, not by client deposits (its death is unrecoverable, §11.7): a derived view is at most 64 KiB of `view_size` (16 pages; `NoMemory` beyond), and the bytes of live nodes and views are counted, per pool, until each node is freed (a node outlives its view while another view links it): clients 12 MiB in all and at most 2 MiB per pid, init 2 MiB, other scope holders 2 MiB; a derive or bind past them is `NoMemory`.
- [as built: Task 10 ruling] **A view's deposit (§11.4) is freed when its last connection closes**, even while views derived from it keep its nodes alive: the client stops paying for nodes it still makes `ma` hold, up to its 2 MiB share. A charging inaccuracy, not a denial of service (the node budget above bounds the heap); tying deposits to node lifetime is a follow-up.
- It never trusts a message: every request is decoded by `sumi-proto` and any decode error is answered `BAD_MESSAGE` (or, for an `Open`, ends with closing the server end).

### 11.6 The library
The tree logic is `crates/sumi-ns`: views, nodes, `resolve(view, path)` (to a directory of the service, or a mount and the rest of the path), `bind`, `unbind`, `derive`, `read_dir`, view release. Mounts are opaque ids; the program `ma` maps them to channel handles. Host tests cover every rule of this section.

### 11.7 If the namespace service dies [proposal]
Every view lives in it, so its death closes every process's namespace handle and nothing can rebuild them. It is therefore **never restarted**: `mizu` starts it outside the config (§12.5) and, if it ends, logs the failure, kills the `system` job and keeps the boot log on screen (§12.4). A robust namespace service matters more than a restartable one; that is why it is small, single-threaded, host-tested and caps what each client can make it hold.

## 12. Init and supervisors (Milestone B)

### 12.1 Shape [decided: Erlang-style tree started by init; shape proposal]
- **`mizu`, init.** The first process. It serves `/boot` from the ramdisk, starts the namespace service, and is the **root supervisor**: it starts the top of the tree from `etc/services.conf` and never exits.
- **`bunchin`, a supervisor.** One program, run once per supervisor node below the root. It supervises the children the config gives that node.
- **`fudebako`, the device manager**, is a child of `mizu` that supervises drivers (§13).
- Policy logic is one library, `crates/sumi-supervise`: a state machine fed with "child exited (how)" and "time is now", answering with actions (start, stop, give up, escalate, next deadline). It knows nothing about system calls; host tests drive it with a fake clock. `mizu`, `bunchin` and `fudebako` all use it.

### 12.2 What each child gets [proposal]
For each child, its supervisor does the following. The numbers name the steps; since the hardening round they run in a different order, given in the [as built] note after this list (the steps the supervisor pays for first, then the child's job).
1. creates a **job** for it below the supervisor's own (`limits` from the config). **A child is stopped by killing its job**, which ends everything it started too.
2. **derives a namespace** for it from the supervisor's own view, keeping the config's `ns` paths (and nothing if there are none).
3. if the config says `publish = /svc/name`: creates the child's **outgoing channel**, binds the client end at that path (through the supervisor's bind scope) **before** the child starts, and passes the server end as `outgoing`. Opens sent to the service before it runs simply wait in its channel, so nothing needs a readiness protocol and no client sees `NOT_FOUND` because it started first.
4. if the config says `bind = /dev` (or another path): a connection to the same view with that bind scope, as `ns_bind`.
5. `grants`: `job` gives the child a handle to its own job, to spawn into (every supervisor and `fudebako` get it); `hardware_authority` and `identity_authority` are held only by the root and passed only to its direct children (`fudebako` gets the first; nobody gets the second in this phase).
6. a supervisor child also gets `name`, a channel with one message holding its node name; it reads `etc/services.conf` through its own `/boot` (a supervisor's view always keeps `/boot`, added automatically unless its `ns` already lists it: pre-flight F34) and supervises the nodes whose `parent` is that name.
7. gets the ELF from `/boot` (`GetVmo`, paid for from a quota of the supervisor's) and spawns it as `name` with `debug_log`, `ns`, and the handles above.
8. reduces the child's process handle to `WAIT | MANAGE` at once (a supervisor never holds `INSPECT` for long), and watches its `SIG_EXITED` through its port.

Init holds the root job and never passes it on. It creates one child job, **`system`**, and everything else lives below it (§8.4).

[as built: hardening spec §4, 4defd7e, e9278d7, 0b16ab3, f30d596, f0f0690] **What changed in each step, and their order.** `sumi-rt`'s `start_steps` (with `start_child`, which spawns) runs them in this order:
1. a duplicate of the supervisor's `debug_log`;
2. the ELF (step 7's `GetVmo`, from a quota of the supervisor's);
3. the view (step 2, its deposit from a quota of the supervisor's), but none for a child the supervisor starts inside its own app (`Ctx::new_apps` false: `fudebako`'s drivers), which gets no `ns` connection at all, so that it holds no connection to `ma` through which it could use up its supervisor's per-app allowances there (e9278d7); each driver checks it holds none (`sumi_rt::driver::holds_no_namespace`) and exits if it does;
4. the job (step 1): a new app (`JOB_NEW_APP`) when the supervisor starts apps (`mizu`, `bunchin`; `Ctx::new_apps` true), else inside the supervisor's app. Its caps are the node's `limits` resolved against the caps in force of the job it is made below (the supervisor's; `system` for `mizu`), read with `job_info` (§12.3's `%`); a node with no `frames` or `kernel_bytes` cap gets 50% of that cap in force (`DEFAULT_CHILD_SHARE`), never "no limit beyond the parent's";
5. for a supervisor or a `grants = job` node (`fudebako` and `selftest` among them; drivers never), a **leaf job** below that job, in its app, with no caps of its own and a reserve of 512 frames and 1 MiB (`SELF_RESERVE_FRAMES`, `SELF_RESERVE_KERNEL_BYTES`); the process is spawned into the leaf and the leaf's handle closed, so children that fill the node's cap cannot take what its own process needs to restart, give up, stop and escalate;
6. publish (step 3): a service's node pairs first (`node:/path`, each an `Open(node, NODE)` on the client end of `outgoing`, bound at its path), then its bare path, which binds the client end itself (f0f0690); then the bind scope (step 4), the grants (step 5), the name (step 6), the spawn and step 8.

The steps the supervisor pays for itself (1–3, charged to its own process's job: its leaf, or for `mizu` the root) come before those its job pays for (the child's job and everything after it), so that children that have filled the supervisor's cap make a start fail only at a step the job pays for: in the old order a start failed at `job` before any step the leaf pays for was tried, and the leaf's frames reserve could not be tested (f30d596). Nothing the child sees changes, and a start that fails at any step closes what the earlier steps made. Among the grants, a supervisor's `job` handle carries `APP` (`APP_JOB_RIGHTS`), so it can start its children as apps; any other child's `job` handle carries `APP` only with the `app` grant, so a child cannot mint apps. The `job` handle names the child's job, not its leaf, and killing that job ends the leaf too. `mizu` makes `system` inside the root's app (its handle keeps `APP`) and `ma`'s job as an app of its own.

### 12.3 The configuration [decided: a small static config in the ramdisk; format proposal]
`etc/services.conf` is a line format parsed by `crates/sumi-config` (host-tested, errors carry the line number):

```
# A comment. Sections are "[kind name]"; keys are "key = value"; lists are space-separated.
[service fudebako]
parent = mizu
program = /boot/bin/fudebako
grants = job hardware_authority
ns = /boot
bind = /dev
publish = /svc/devices
limits = kernel_bytes:8M frames:8192 processes:16 threads:64 max_priority:24

[supervisor apps]
parent = mizu
restart = on-crash
max_restarts = 3
window_s = 60
ns = /boot /svc /dev
bind = /svc
# As built (pre-flight F42): below the drivers' level, so a busy app cannot starve a driver.
# As built (final review I1): frames and kernel bytes capped too (see below).
limits = kernel_bytes:24M frames:65536 max_priority:16

[service echo]
parent = apps
program = /boot/bin/echo
restart = always
publish = /svc/echo

[service devdemo]
parent = apps
program = /boot/bin/devdemo
restart = never
ns = /dev /svc/echo

[service cores]
parent = apps
program = /boot/bin/cores
restart = never
```

- Kinds: `service`, `supervisor`. Names are unique, 1–32 bytes of `[a-z0-9-]`. `parent` names `mizu` or an earlier `supervisor`.
- Keys: `parent`, `program` (services; a `/boot` path), `restart` (`always`, `on-crash`, `never`; default `on-crash`), `max_restarts` (default 5), `window_s` (default 60), `backoff_min_ms` (default 100), `backoff_max_ms` (default 5000), `ns` (paths kept from the parent's view), `bind` (a bind scope at or below the parent's), `publish` (a path inside the parent's bind scope), `grants` (`job`; `hardware_authority` and `identity_authority` for root's direct children only), `limits` (`kernel_bytes`, `frames`, `processes`, `threads`, `max_priority`; sizes accept `K` and `M`). `ma` is not in the config: `mizu` starts it before reading the file (§12.5).
- A supervisor's `ns` and `bind` must cover what its children ask for. That is checked when the config is loaded, not when a child starts.
- [as built: hardening spec §4, 4defd7e, 0b16ab3, f0f0690] **The grammar's additions:**
  - `limits` takes two more items, `reserve_kernel_bytes` and `reserve_frames`: a guaranteed minimum beside the cap (below).
  - `kernel_bytes`, `frames` and the two reserves accept a **share**, `frames:75%` (1–100): that percentage, rounded down, of the cap in force of the same kind, when the child's job is made, of the job it is made below (its supervisor's; `system` for `mizu`'s children) (the lowest cap up the chain, read with `job_info`, so a share below a parent with no cap of its own resolves against a real number). A reserve share resolves against the cap in force too. `%` on `processes`, `threads` or `max_priority` is an error; `K` and `M` apply to the two kernel-bytes items only.
  - A child with no `frames` or `kernel_bytes` cap gets 50% of its supervisor's cap in force for it (`sumi_config::DEFAULT_CHILD_SHARE`), so every app has a cap of its own inside its supervisor.
  - A reserve above its cap is refused when both are exact or both are shares (they resolve against the same cap in force).
  - `grants` takes `app`, which needs `job` in the same list: the child's `job` handle then carries `APP` and it may start apps of its own. A supervisor's `job` handle carries `APP` without it.
  - A service's `publish` takes `node:/path` pairs beside at most one bare path: each pair binds a node connection of the service at that path, before it runs (`fudebako`: `publish = /svc/devices admin:/admin/devices`, §13.1). A supervisor still takes exactly one path.
- [as built: final review I1] **A job limit is a cap, not a reservation**, so every child of `mizu` has a `frames` and a `kernel_bytes` cap. A charge is raised on every ancestor up to the root, and the root's pools (the kernel heap less 8 MiB: 56 MiB; the frames free at boot less 1024: about 98 500 under QEMU's 512 MiB) are shared by everything. `ma`'s own limits (§11.5) therefore guarantee it nothing: an app that took the root's frames or kernel bytes first (a leak is enough) would make `ma`'s next heap chunk fail, and `ma`'s death stops the system (§11.7); `mizu`'s heap is charged to the root and would fail the same way. The caps are sized so that, with `ma`'s, they sum to less than the root's pools and leave room for `mizu` itself (measured: about 520 frames and well under 1 MiB of kernel bytes):
  - `etc/services.conf`: `apps` 65 536 frames and 24 MiB, beside `ma`'s and `fudebako`'s 8192 frames and 8 MiB each: 81 920 frames and 40 MiB in all.
  - The test configuration (§15.3): `tests` 65 536 frames and 24 MiB, `crashy` and `flaky` 2048 frames and 2 MiB each: 86 016 frames and 44 MiB in all.
  - `sumi-config`'s host test checks both sums against the root's pools less 8192 frames and 8 MiB for `mizu`; `selftest`'s `frames_cap` fills `tests` to its cap and checks that `NoMemory` came from that cap and that `ma` and `mizu` still answer.

  A cap protects only what lies outside it: inside `apps`, the children share its cap with each other and with their supervisor, so a leak there can end the `apps` supervisor (which `mizu` restarts, killing the subtree). The numbers are sized for QEMU's 512 MiB; a smaller machine needs smaller caps. The real fix, a guaranteed minimum (a reservation) for the services that cannot be restarted, or `ma` and `mizu` growing their heaps to their caps' bound at start, is a phase 7 design item (follow-ups, phase 7's design agenda).

  [as built: hardening spec §4, 0432fe4, 0b16ab3, f30d596] **Reservations beside caps.** The kernel gives a job a reserve of frames and kernel bytes beside its caps (`JobLimits::reserve_frames`, `reserve_kernel_bytes`). A job's *claim* is its own charges plus, for each child, the larger of the child's claim and the child's reserve; a charge passes up only what its job's larger-of rises by, and must keep the claim within the cap at every level it reaches (the pool at the root). So a reserve is claimed at the parent when the job is made (`NoMemory` if it does not fit), a charge inside it never fails, nothing beside the job can take it, and it is given back when the job is destroyed. Caps are no longer what protects anyone, and may sum past the machine (`docs/invariants.md` J1, J9, V5):
  - `ma`: its reserve is `sumi_ns::ma_reserve()`, 7066 frames and 5 MiB, computed from its budgets (§11.5).
  - `mizu` runs in the root job itself and so cannot have a reserved job: it makes `system` with frames and kernel bytes capped at what the root has left less `MIZU_RESERVE_FRAMES` (2048) and `MIZU_RESERVE_KERNEL_BYTES` (4 MiB), against about 520 frames and under 1 MiB measured.
  - `fudebako` reserves 2048 frames and 4 MiB in `services.conf`; in `drivers.conf`, `i8042` 64 frames and 256 KiB and `virtio-blk` 512 frames and 1 MiB.
  - Every supervisor's own process runs in a leaf job with a reserve of 512 frames and 1 MiB (§12.2), and every child of a supervisor has its own cap, 50% of the supervisor's by default, so one app cannot take its supervisor down.
  - The host check `caps_leave_room` is replaced by `reserves_fit`: `ma`'s, `mizu`'s and every exact reserve, leaf and driver reserve together fit the root's pools under QEMU's 512 MiB, and every exact cap holds its own leaf's reserve and its children's. The services boot's `hogs` check fills a supervisor's cap in frames and in kernel bytes and shows the supervisor still gives up, stops its other child and escalates.
- **Any error stops the whole config**: unknown key or kind, duplicate name, unknown parent, a child asking for more than its parent has. `mizu` logs the line and the reason (`mizu  services.conf:14: unknown key "restrat"`), starts nothing from the config (the namespace service and `/boot` are already up), and waits. A half-started system is harder to understand than a stopped one.

### 12.4 Restarts, backoff, giving up and escalating [decided: policy, backoff, cap, escalation; numbers proposal]
- **Policy** decides whether an ended child is restarted: `always` (any end), `on-crash` (killed, or exited with a nonzero code), `never`.
- **Backoff:** the n-th restart within the current window waits `min(backoff_min_ms × 2^(n−1), backoff_max_ms)`: 100 ms, 200 ms, 400 ms … up to 5 s. One timer per supervisor, set to the earliest pending restart.
- **The cap:** if a child has been restarted more than `max_restarts` times within the last `window_s` seconds (a sliding window of restart times), the supervisor gives up on it. The defaults, 5 in 60 s, are the desktop design's Devices rule.
- **Escalation:** a supervisor that gives up on a child stops all its other children (killing their jobs in reverse start order and waiting up to 1 s for each to end), then exits with code 3. Its own supervisor sees a crash and applies *its* policy to the whole subtree, which restarts it from the start.
- **At the root**, `mizu` cannot escalate: it logs `mizu  gave up on apps`, leaves that subtree stopped and keeps the rest running. The device manager does not escalate either: giving up on one driver leaves the other drivers running (§13.1).
- **The namespace service is never restarted** (§11.7): if `ma` ends, `mizu` logs `mizu  namespace service ma ended (killed by 14); system stopped`, kills the `system` job and waits forever. The boot log stays readable.
- Every restart is logged. A supervisor process is spawned under its node's name, so its lines carry that tag: `apps  echo crashed (killed by 14); restart 2 of 5 in 200 ms`. User log lines carry no status word (klog adds one to kernel lines only).
- **Each instance gets a fresh job** (a killed job stays killed). After an instance has ended, its supervisor polls the job's usage (`job_usage`) for up to 1 s, until no process, thread or frame is left (teardown can trail the exit signal on another core). Anything still there after 1 s is logged, `apps  echo's job still holds 3 frames after exit`, and the job is closed. Kernel bytes are shown in that line but not checked on their own (records freed by other processes' closes can trail longer). The test boot fails on any `still holds` line.

### 12.5 Init's own steps [proposal]
1. Take its bootstrap handles; map the ramdisk.
2. Create the `system` job.
3. Serve `/boot` (directories and files from the ramdisk, the file protocol of §10.5) on a node connection it creates for the namespace service.
4. Start `ma` in a job below `system` (limits of §11.5) with `boot` and `admin`; keep `admin`'s client end as its own system-view connection, with scope `/`. Watch `ma`'s exit on its port.
5. Parse `etc/services.conf`. On an error, log it and go straight to the loop.
6. Start its direct children in config order (§12.2), then run its loop: `/boot` requests, children's exits, `ma`'s exit, the restart timer, all on one port.

### 12.6 Names [decided: ink-theme names, provisional]
`docs/names.md` gains a provisional section: **`mizu`** (水, water: the first thing poured onto the inkstone; nothing starts without it) for init, **`bunchin`** (文鎮, paperweight: keeps the sheet steady while you work) for the supervisor, **`ma`** (間, the space between things in a composition: the space each process sees) for the namespace service, **`fudebako`** (筆箱, brush box: holds every tool in its own slot) for the device manager. Drivers and demo or test programs keep plain descriptive names (`i8042`, `virtio-blk`, `devdemo`) [proposal: there will be many drivers, and their hardware name is what anyone looks for]. The code uses these names (crate, binary, log tag), so a different choice later is a rename.

## 13. The device manager and drivers (Milestone B)

### 13.1 `fudebako` [decided: holds the authority, hands each driver exactly its device, restarts drivers like services; mechanics proposal]
- Started by `mizu` with `hardware_authority`, `job`, an `ns` with `/boot`, `ns_bind` with scope `/dev`, and `outgoing`, published at `/svc/devices` (below).
- It supervises drivers with `sumi-supervise` like any supervisor, but **never escalates**: giving up on a driver leaves it given up (shown by `List`) and the others running. Driver nodes have no `parent`, and their `publish` paths must lie under `/dev`. If `etc/drivers.conf` has an error, `fudebako` logs it, starts no driver and keeps serving `/svc/devices`.
- A restarted `fudebako` may find the previous instance's hardware objects still closing: it retries `Busy` with backoff for up to 2 s before logging the device as given up. [as built] The retry waits inside its loop (so `/svc/devices` goes unanswered meanwhile), and a start that still fails after 2 s counts as a crash of the driver: its policy restarts it and gives up only at its cap (a follow-up makes the retry timer-driven).
- **Finding devices:**
  - **PCI:** it reads every function's vendor id on buses 0–255 through `pci_config_read` (devices 0–31, functions 0–7 when the header says multi-function). Under TCG this takes well under a second.
  - **ISA:** the PS/2 controller is assumed at its fixed ports; the driver's own self-test decides whether it is there.
- **`etc/drivers.conf`**, same grammar, kind `driver`: `match = pci:1af4:1042` or `match = isa:i8042`; `program`; `restart`, `max_restarts`, `window_s`, backoff and `limits` as for services (default `restart = always`); `publish` (one or more `node:path` pairs, for example `kbd:/dev/kbd0 mouse:/dev/mouse0`).
- **Per matched device** it builds the driver's resources:
  - PCI: sizes each BAR (with decoding off), creates an MMIO object for each memory BAR, creates a DMA object (keeping its own handle, passing a `WRITE | TRANSFER` duplicate), creates one MSI interrupt, and enables MSI-X in the capability. For a virtio device it then **resets the device** (writes 0 to `device_status` through a short-lived mapping of the common configuration and reads it back until it is 0, with a 100 ms deadline), on first start and before every restart, so the device has forgotten any queue a previous driver set up. Only then does it set memory decoding, bus mastering and INTx-disable in the command register. [as built: Task 13] Memory decoding goes on just before the reset (bus mastering still off), since the common configuration is reachable only through it; the reset goes through the BAR's own MMIO object, mapped for the moment; bus mastering and INTx-disable follow it.
  - i8042: I/O ports 0x60 and 0x64 (one object each), ISA interrupts 1 and 12.
- **Starting a driver:** a job (limits from the config), an **empty namespace** (drivers need nothing from it), `debug_log`, `outgoing`, and `device`: a channel with one queued `DeviceInfo` message carrying the resource handles and their description. [as built: Task 13] For a PCI device the description includes the first 256 bytes of the function's configuration space as `fudebako` read them (`Bus::Pci { config }`): a driver has no configuration access of its own and finds its capabilities (virtio's structures, MSI-X) there. Like the device, they are untrusted. For each `publish` pair it sends `Open { node, NODE }` on the outgoing channel (pipelined) and binds the resulting connection at the path, before the driver runs.
  [as built: hardening spec §4, 4defd7e, e9278d7, 0b16ab3] A driver's job is made inside `fudebako`'s app (`fudebako` holds no `APP`: `Ctx::new_apps` is false), with no leaf job, and with the reserve `drivers.conf` gives it, inside `fudebako`'s own. It gets no `ns` handle at all rather than an empty view: a connection to `ma` would count for `fudebako`'s app, so one driver could use up the allowances `fudebako` needs to start the others. Each driver checks that it holds none (`sumi_rt::driver::holds_no_namespace`, called first by `i8042` and `virtio-blk`) and exits if it does.
- **Restarting a driver:** when a driver exits, the device manager closes its handle to the driver's DMA object (the kernel turns bus mastering off and releases the pins, §6.7), waits for the restart delay, recreates the resources, and starts a new instance, rebinding the same paths. Clients see `PEER_CLOSED` on their old connections and open the path again.
- **`/svc/devices`** [proposal]: on its `outgoing` channel, `Open("")` gives a connection speaking a small control protocol: `List` (each driver's name, device, state — running, restarting, given up — and restart count) and `Restart { name }` (kill the driver; its policy brings it back). The test configuration uses it to kill a driver in mid-I/O; the desktop's Devices window (phase 8) will use it, with an admin check once accounts exist.
- [as built: hardening spec §5, f0f0690] **The protocol is split, and restarting a driver is a capability**, not an admin check: anyone whose view has `/svc/devices` (every app's) could otherwise kill any driver, and each restart counts toward the driver's cap, so a few calls would make `fudebako` give up on it for good.
  - A connection opened at `/svc/devices` may only `List`; `Restart` and `Grant` are `ACCESS_DENIED`.
  - **`/admin/devices`** is the control connection. `fudebako` publishes a node `admin` beside its bare path (`publish = /svc/devices admin:/admin/devices`), which `mizu` binds before `fudebako` runs; an open of `/admin/devices`, which `ma` forwards as `Open("")` on that node connection, is a control connection: `List`, `Restart { name }` and `Grant { name, action }` (`devices::GRANT`, 0x502; only `ACTION_RESTART`, 1). Any other open on `outgoing`, `/svc/devices/admin` included, is `NOT_FOUND`. The path is not under `/svc` because the app views keep `/svc` whole, live.
  - No view of the normal configuration keeps `/`, `/admin` or `/admin/devices`, so there a driver is restarted only by its own policy. The test configuration gives `/admin/devices` to `tests` and `selftest`, whose mid-I/O restart (§15.3) goes through it.
  - A **grant** is a new channel that allows exactly one successful `Restart` of its driver. Any other request, a `Restart` naming another driver, and any `Restart` once one has succeeded are `ACCESS_DENIED`; a malformed `Restart` gets its decode status (`BAD_MESSAGE`), and a `Restart` that finds no running instance gets `UNAVAILABLE`; neither spends it. It outlives the control connection it came from, and counts for the requester's app (`Server::adopt`; `NoMemory` at that app's cap, with both ends closed).
  - `fudebako` reads no uid or gid: holding the connection is the permission (`docs/invariants.md` D6, N10). The privilege service, which will hand out such grants by a policy file and its own prompt, arrives with accounts.
  - Known limit: every control connection reaches `fudebako` as an open `ma` forwarded, so all of them count for `ma`'s app, together at most 64. To be fixed before the privilege service hands the path out (follow-ups, "Phase 7: consoles").

### 13.2 The driver library [proposal]
`sumi-rt` gains a small `driver` module: decode `DeviceInfo`; `IoPorts` (read/write by width), a mapped `Mmio` region with volatile accessors, `Irq` (ack, arm on a port), `Dma` (pin a memory object, get its addresses); the loop order of §6.3. Drivers raise their own thread to their job's ceiling (24) at start.

### 13.3 The input protocol [proposal]
- A connection to `/dev/kbd0` or `/dev/mouse0` receives **`Events`** messages (events, `txid` 0), each carrying 1–64 events of 16 bytes: `time_ns: u64`, `kind: u16`, `code: u16`, `value: i32`.
  - `KEY` (1): `code` is the USB HID usage (page 7); `value` 1 down, 0 up, 2 autorepeat (a make code for a key already down).
  - `REL` (2): `code` 0 x, 1 y (down is positive), 2 wheel (positive: rolled toward the user, which scrolls down, like y; the device's own sign); `value` the delta.
  - `BUTTON` (3): `code` 1 left, 2 right, 3 middle; `value` 1 down, 0 up.
- **One reader at a time** [proposal]: a second open while a connection is live gets `OnOpen { BUSY }`. Keystrokes include passwords; only one process (phase 7's console) should read them. When the reader's channel closes, the next open succeeds.
- If the reader's queue is full the driver drops events and logs once per burst; keys are never queued without bound.

### 13.4 `i8042`: PS/2 keyboard and mouse [proposal: PS/2, not virtio-input]
- **Why PS/2:** QEMU's q35 machine always has an i8042 with a keyboard and a mouse, so the phase needs no extra device; it exercises the ISA interrupt path (virtio-blk exercises PCI, MSI-X and DMA); and phase 7 needs only a keyboard. virtio-input (an absolute tablet that avoids QEMU's mouse grab) is a better pointer for the desktop and can be added in phase 8 on the virtio code of this phase.
- **Bring-up:** disable both ports; flush; set the configuration byte (both interrupts on, scancode translation on, so the keyboard speaks set 1); controller self-test (0xAA → 0x55), rewriting the configuration byte afterwards; enable both ports; keyboard: enable scanning; mouse: defaults, then the IntelliMouse sequence (sample rates 200, 100, 80, then "get id" → 3 means a wheel), then enable reporting. Every wait for the controller has a deadline (100 ms); a controller that never answers ends the driver with exit code 2, which its policy restarts (and in time gives up on).
- **Decoding** is `crates/sumi-ps2`: set 1 make/break codes with the `E0` and `E1` prefixes to HID usages; 3- and 4-byte mouse packets to events, resynchronising on a packet whose bit 3 is clear. Host tests cover every key in the table, Pause, Print Screen, and a resync.
- It publishes `kbd` and `mouse`, and reads its `outgoing` channel only after bring-up, so an open that arrives early waits instead of meeting a half-configured controller.

### 13.5 `virtio-blk` [proposal]
- **Device:** modern virtio over PCI (`1af4:1042`; xtask starts QEMU with `disable-legacy=on`). Its common, notify, ISR and device configuration structures are found through the vendor capabilities; only `VIRTIO_F_VERSION_1` (plus `VIRTIO_BLK_F_FLUSH` and `VIRTIO_BLK_F_RO` when offered) is negotiated. Sector size 512.
- **One request queue** of 64 entries (or fewer if the device offers fewer), its three rings in one DMA-pinned page. One MSI-X vector, for the queue; the configuration-change vector is left as `NO_VECTOR`. The driver writes the MSI-X table entry from `DeviceInfo`'s `MsiInfo` and reads back `queue_msix_vector` to check it took.
- **Block protocol** (on a connection to `/dev/blk0`): `GetInfo` → `{ sectors, sector_size, read_only }`; `AttachVmo` + a memory object (the client's, with `READ | WRITE`) → an id (the driver pins it); `DetachVmo { id }`; `Read { id, offset, sector, count }` and `Write { ... }` (at most 128 sectors, 64 KiB, per request; the data moves by DMA straight into or out of the client's memory object); `Flush`. Requests are asynchronous: replies come in completion order, matched by `txid`.
- At most 8 clients at a time (`OnOpen { BUSY }` beyond); each has at most 16 requests in flight and 8 attached objects. A client's attached objects are unpinned when its connection closes, after its requests in flight complete.
- [as built: Task 13, `sumi-blk`] The answers the text leaves open: a 17th request in flight is `ShouldWait`; a 9th attached object is `NoMemory`; an attached object is at most 4 MiB (the driver pins at most that much, and a larger object's pin is the kernel's `Invalid`); a `Write` to a read-only disk is `AccessDenied`.
- Requests that do not fit in the queue wait in a software FIFO in arrival order and go to the device as descriptors free up.
- `offset` (the byte offset into the attached object) must be a multiple of 512, and `offset + count × 512` must lie inside the object (`Invalid` otherwise).
- The virtqueue bookkeeping (descriptor free list, available and used rings, wrap-around) is `crates/sumi-virtio`, host-tested against plain memory.
- It publishes `blk` (at `/dev/blk0`).

## 14. Who holds what [proposal]
Authority in the running phase 6 system, for review:

| Process | Holds | Never holds |
|---|---|---|
| kernel | everything below user space | — |
| `mizu` | root job, `system` job, identity authority, hardware authority (until passed), the ramdisk, system view with scope `/` | — |
| `ma` | `/boot` mount, every view | jobs, authorities |
| `fudebako` | hardware authority, `/dev` bind scope, its drivers' jobs, DMA objects | identity authority, other jobs |
| `bunchin` (each) | its children's jobs, its bind scope (`/svc` or below) | authorities |
| drivers | their own device's objects, an empty namespace | anything else |
| `echo`, `devdemo` | what their `ns` line gives | jobs, authorities |

Known limits, stated plainly: without an IOMMU, `fudebako` and every driver can reach all physical memory through DMA, so they are trusted system code; the per-device objects protect against bugs, not malice. A driver can also write its MSI-X table, so it can make its device raise any vector; the same trust applies.

[as built: hardening spec §4–§5] Since the hardening round: `mizu`'s root job handle and `system` carry `APP` (it starts apps), and each supervisor's `job` handle too; no other child's does unless its config grants `app`. Drivers hold no namespace handle at all and run inside `fudebako`'s app. `fudebako` also holds the control node bound at `/admin/devices`, which no view of the normal configuration keeps.

## 15. Testing [proposal]

### 15.1 Host tests (fast, the bulk)
`sumi-acpi`, `sumi-initrd` (including random bytes that must not panic, bounded), `sumi-proto` (every message round trip and every truncation), `sumi-config` (the grammar and every error), `sumi-ns` (every rule of §11), `sumi-supervise` (policies, backoff, window, give-up, escalation with a fake clock), `sumi-ps2` (decode tables, resync), `sumi-virtio` (ring bookkeeping against plain memory).

### 15.2 Kernel tests (Milestone A)
Ring 3 test programs and ktests in the phase 4/5 style, each bounded:
- ports: packets in order, many waiters, user packets and their charge, deadline, close-while-waiting;
- `wait_async`: already-asserted posts at once; one-shot; a closed handle's queued packet is removed; a dead port's observations are freed; 1000 observers on one port;
- timers: fire, re-arm, cancel, past deadline, close while armed;
- interrupts: real i8042 interrupts injected by the controller's "write keyboard/mouse output buffer" commands (0xD2, 0xD3), so the test needs no keypress; an interrupt between `irq_ack` and re-arming is not lost; MSI objects tested by a ktest-only self-IPI to the allocated vector; level-triggered masking through a ktest hook;
- refusals: every kernel-owned line, port range and memory range; `Busy`; no `HARDWARE` right;
- DMA: pin addresses match the object's frames; quarantine clears Bus Master Enable before any frame is freed (hook order);
- quotas: charge, cap, release when the object dies, job killed; messages charged to the channel's creator;
- W^X across mappings, root-job kill, duplicate spawn names;
- the ramdisk module is present and `bin/mizu` is found.

### 15.3 The services boot test (Milestone B)
`cargo xtask test` gains a third boot: the normal kernel with the **test ramdisk** (test services and `user/testconf/services.conf`, which runs `selftest` and the test services instead of `devdemo`), a virtio disk image xtask writes fresh for each run (4 MiB; every sector starts with `SUMI` and its number), and a QEMU monitor socket (the ESP becomes an IDE disk with `bootindex=0`, so the firmware keeps booting from it with a second disk present). A `selftest` service runs the checks and logs each; xtask drives input through the monitor and passes the boot when it sees `selftest  all checks passed` within its time limit. xtask strips ANSI colours, splits each serial line into its tag and message, and matches (tag, text) pairs; it fails on the kernel's `PANIC` line, on `selftest  FAILED`, and on any `still holds` line. It checks:
- `/boot` lists `bin` and `etc`; a file read through `Read` and through `GetVmo` agree; `GetVmo` with a one-page quota for a larger file is `NoMemory`.
- Narrowing: a child spawned with only `/svc/echo` gets `NOT_FOUND` for `/dev/kbd0` and `/boot`; `..` is `BAD_PATH`.
- `echo` through `/svc/echo` with `sumi_rt::call`.
- Supervision: `crashy` is a direct child of `mizu` (`restart = always`, `max_restarts = 3`, `window_s = 60`, published at `/svc/crashy` through `mizu`'s scope). It answers one `Echo` with its pid and crashes 50 ms later. `selftest` keeps calling it, reopening after each `PEER_CLOSED`, and sees 4 different pids (the first start and three restarts), each gap from `PEER_CLOSED` to the next first answer at least the backoff minus 20 ms (100, 200, 400 ms) [as built: Task 11 review ruling, a lower bound only, measured from just before the `Echo` that arms the crash: at least 150, 250 and 450 ms, the 50 ms crash delay plus the backoff; an upper bound under TCG load would measure luck, and `sumi-supervise`'s host tests pin the exact values], then `UNAVAILABLE` for 2 s; the log shows `mizu  gave up on crashy`. A supervisor `flaky` whose child always crashes escalates; `mizu` restarts it once (its `max_restarts = 1`), then gives up, and the log shows `mizu  gave up on flaky`.
- Disk: `GetInfo` gives 8192 sectors; sector 7 reads `SUMI` + 7; a write to sector 100, a flush and a read back agree.
- **Driver restart in mid-I/O:** with 16 reads in flight, `selftest` asks `/svc/devices` to restart `virtio-blk`; its connection closes, it reopens `/dev/blk0` (retrying with a deadline), and reads sector 7 correctly.
- Input: `selftest` opens `/dev/kbd0` and `/dev/mouse0`, logs `selftest  ready for input`; xtask sends `sendkey a`, `sendkey shift-b`, `mouse_move 10 -5` and `mouse_button 1` then `mouse_button 0`; `selftest` checks the HID usages, the shift (its release may come before or after `b`'s), the deltas' sums and the button. A second open of `/dev/kbd0` is `BUSY`.
- Quota: a test service keeps a client's blob against the client's quota; the client's `quota_used` rises, and falls back when the client's connection closes.
- [as built: Tasks 12 and 13] Also: `/svc/devices` `List` shows both drivers running; the disk's refusals (an unaligned offset is `Invalid`, a ninth client `BUSY`) and 16 reads of 64 KiB in flight on one connection; a `NODE` open is `ACCESS_DENIED` through `ma` and on a connection a service accepted (§10.4); and a restarted `i8042` serves again, its new interrupts delivering a key xtask sends after the restart.
- [as built: hardening spec §2, §4, §5] Also: the mid-I/O restart and the `i8042` restart go through `/admin/devices`, not `/svc/devices`; `garbage_handles` (`ma` closes 65 536 garbage handles and still opens `/svc/echo`), `app_allowance` (two processes of one app share the echo service's 64), `drivers_in_fudebako_app`, `default_cap_and_frames_cap` (a child's default cap is half its supervisor's), `devices_split` (`Restart` and `Grant` on `/svc/devices` are `ACCESS_DENIED`) and `grant_once` (a grant restarts `i8042` once, then refuses); and a `hogs` supervisor whose child fills its frames and kernel bytes, after which `hogs` still gives up on its other child, stops the filler and escalates.

### 15.4 Soak
The full `cargo xtask test` runs 5 times in a row before the final review [proposal: the services boot is long under TCG]; a failure is fixed before going on.

## 16. Follow-ups: done and deferred

From `2026-12-06-sumi-foundations-followups.md`, "Phase 6: services":

| Item | Here |
|---|---|
| W^X across mappings | done, §8.3 |
| Root-job `MANAGE` (R24) | done, §8.4 and §12.2 |
| `sumi_rt::call` | done, §10.2 |
| `Bootstrap::take` duplicate names | done, §8.5 |
| `klog` on real serial (16 ms a line) | **deferred to phase 16** (real hardware): QEMU's UART is not rate-limited, so the cost never shows in the VM; buffering it means a second log path through panics, best built with the real machine in front of us |
| Job suspend | **deferred to phase 7**: its first user is the shell's job control (Ctrl+Z) and the debugger; nothing in this phase needs it |

Items phase 5 moves to "Phase 6" are handled by the plan's pre-flight (each done in the task that touches its code, or moved on with a reason).

New, recorded for later:
- An admin check on `/svc/devices` `Restart`, once accounts exist (§13.1); in this phase anyone whose namespace holds `/svc/devices` may restart a driver. [as built: hardening spec §5, f0f0690] Done as a capability instead: `/admin/devices` and one-shot grants (§13.1); the privilege service that hands them out comes with accounts.
- A per-process handle limit larger than 4096, or per-job handle quotas, for services with many clients (§11.5).
- A charge that allocates no frames, to replace deposits (§7.2).
- ECAM, IOMMU, spreading interrupts across cores, the I/O permission bitmap (§6).
- A watch protocol on directories instead of open-and-retry (§13.1).

## 17. Left to the builder
- Syscall argument order within the table of §9 (the plan fixes numbers).
- Data structures: observer lists, the port queue, timer nodes, the vector pool, the namespace tree, the supervisor's restart table.
- The exact wire layout of each message (inside `sumi-proto`, with host tests), within §10–13's contents.
- How `sumi-rt`'s heap grows and where its regions sit, within §10.1.
- The order of work inside each milestone beyond what the plan fixes.
